use crate::messages::move_flags as mf;
use std::net::{TcpStream, ToSocketAddrs};

use anyhow::{anyhow, bail, Context, Result};
use benilla_srp::vanilla_header::ProofSeed;
use benilla_srp::wotlk_header::WotlkHeaderCrypto;
use benilla_srp::{NormalizedString, SESSION_KEY_LENGTH};

use crate::messages::{self, opcode, Character, MoveMode, ServerPacket};
use crate::warden::{SharedWarden, WardenLink};
use crate::SessionEvent;

use super::cipher::Crypto;
use super::movement::{client_uptime_ms, movement_info};
use super::reader::WorldReader;
use super::writer::WorldWriter;
use super::{recv_raw, send_packet};

/// Read timeout through `player_login`, where each step awaits one reply.
const HANDSHAKE_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Read timeout in the login queue, where updates can be minutes apart. Deviation: the reference
/// waits forever; a bound tells a server that died mid-queue from a long wait.
const QUEUE_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// The world server refused the session. Its code is from `messages`' `AUTH_*` block, not
/// [`crate::AuthReject`]'s, whose numbers overlap with unrelated meanings.
#[derive(Debug, Clone, Copy)]
pub struct WorldAuthReject {
    pub code: u8,
}

impl std::fmt::Display for WorldAuthReject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "world server refused the session: result {:#04x}",
            self.code
        )
    }
}

impl std::error::Error for WorldAuthReject {}

/// The packets the glue acts on that can arrive on the link before the world stream starts: the
/// server's cache version (sent after the authentication), which the `.wdb` files are checked
/// against, the account's tutorial flags, whose handler the reference registers at client start
/// (`0x404192`), and the account's account-data times and bytes, the realm split state and the paid
/// character services' results, which the character screen asks for.
const GLUE_KEPT: [u16; 9] = [
    opcode::SMSG_CLIENTCACHE_VERSION,
    opcode::SMSG_TUTORIAL_FLAGS,
    opcode::SMSG_ACCOUNT_DATA_TIMES,
    opcode::SMSG_UPDATE_ACCOUNT_DATA,
    opcode::SMSG_REALM_SPLIT,
    opcode::SMSG_CHAR_RENAME,
    opcode::SMSG_CHAR_CUSTOMIZE,
    opcode::SMSG_CHAR_FACTION_CHANGE,
    opcode::SMSG_SET_PLAYER_DECLINED_NAMES_RESULT,
];

/// An authenticated world-server session with header encryption active.
pub struct WorldSession {
    stream: TcpStream,
    crypto: Crypto,
    link: LinkFacts,
    /// The language chat sends speak, the character's faction tongue: vmangos drops chat, even
    /// dot-commands, in a language the character does not know.
    chat_language: u32,
    /// `SMSG_TUTORIAL_FLAGS` when it lands before the world stream, for the world entry.
    tutorial_flags: Option<Vec<u8>>,
    /// What the glue acts on that arrived on the link outside the world stream ([`GLUE_KEPT`]),
    /// decoded, for [`Self::take_glue_events`].
    glue_events: Vec<SessionEvent>,
    /// The `castCount` each `CMSG_CAST_SPELL` carries, handed on to the split writer.
    cast_counter: messages::CastCounter,
    /// The unit our movement packets name: the last `CMSG_SET_ACTIVE_MOVER`, handed on to the
    /// split writer. AzerothCore drops a move whose packed guid is not its mover.
    mover: u64,
    /// The connection's Warden, shared with both halves of a split.
    warden: SharedWarden,
}

/// What the connection learned that outlives one character's world session, carried by the read
/// half across a split so [`WorldSession::rejoin`] has it back.
#[derive(Default)]
pub(super) struct LinkFacts {
    /// Roster guid to race, so [`WorldSession::player_login`] can pick the chat language.
    roster_races: std::collections::HashMap<u64, u8>,
    /// The rested billing minutes the admitting `SMSG_AUTH_RESPONSE` carried. Deviation: `0` when
    /// the body is too short, where the reference leaves its global as it was; this field lives
    /// per connection, with nothing earlier to keep.
    billing_time_rested: u32,
    /// The account's expansion byte from the last `SMSG_AUTH_RESPONSE` that carried the group, the
    /// session's `+0x2f2d`; 0 before one, as the reference's constructor zeroes it (`0x465136`).
    expansion: u8,
    /// `SMSG_ADDON_INFO`'s per-record status bytes in order; `None` until the server answers.
    /// The server sends it once per connection, after the authentication, and the reference
    /// applies it to add-on records that outlive the world session, so every login on the link
    /// reads it.
    addon_info: Option<Vec<u8>>,
    /// Full `SMSG_ADDON_INFO` records (keys + URLs) for `.pub` / `.url` persistence (`0x5f79a0`).
    addon_records: Option<Vec<messages::AddonInfoRecord>>,
    /// The same reply's banned-addon entries.
    banned_addons: Vec<messages::BannedAddon>,
}

/// The server seed of `SMSG_AUTH_CHALLENGE`, whose body is `u32 1`, the seed, then 32 bytes of
/// further seeds.
fn server_seed(opcode: u16, body: &[u8]) -> Result<u32> {
    if opcode != opcode::SMSG_AUTH_CHALLENGE {
        bail!("expected SMSG_AUTH_CHALLENGE, got opcode {opcode:#06x}");
    }
    let seed = body
        .get(4..8)
        .ok_or_else(|| anyhow!("SMSG_AUTH_CHALLENGE of {} bytes", body.len()))?;
    Ok(u32::from_le_bytes(seed.try_into().expect("four bytes")))
}

/// What a world connect reports on its way to `SMSG_AUTH_RESPONSE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldConnectEvent {
    /// The socket connected: the reference's connect operation completes `RESPONSE_CONNECTED` here
    /// and its authentication begins.
    Connected,
    /// A queue position (`AUTH_WAIT_QUEUE`), or `None` when the body carried none.
    Queued(Option<u32>),
}

impl WorldSession {
    /// Connect and complete the auth handshake with the logon's account and session key, for the
    /// realm list's `realm_id`, which `CMSG_AUTH_SESSION` names to the world server.
    pub fn connect(
        addr: impl ToSocketAddrs,
        username: &str,
        session_key: [u8; SESSION_KEY_LENGTH],
        realm_id: u8,
    ) -> Result<Self> {
        Self::connect_queued(addr, username, session_key, realm_id, 0, &mut |_| true)
    }

    /// [`Self::connect`], telling the server `last_banned_addon_time`, the newest time in the
    /// client's addon ban list, and calling `on_event` once the socket connects and with each queue
    /// position; `false` abandons the connect. Deviation: checked per queue packet where the
    /// reference checks each tick, so a cancel can lag one server update.
    pub fn connect_queued(
        addr: impl ToSocketAddrs,
        username: &str,
        session_key: [u8; SESSION_KEY_LENGTH],
        realm_id: u8,
        last_banned_addon_time: u32,
        on_event: &mut dyn FnMut(WorldConnectEvent) -> bool,
    ) -> Result<Self> {
        let mut queued = false;
        let mut stream = TcpStream::connect(addr).context("connecting to world server")?;
        if !on_event(WorldConnectEvent::Connected) {
            bail!("world connect abandoned");
        }
        // Nagle off: the reference sets `TCP_NODELAY` on its game socket.
        stream
            .set_nodelay(true)
            .context("disabling Nagle (TCP_NODELAY) on the world socket")?;
        // `into_split` clears this for the streaming phase, where a quiet world is legal.
        stream
            .set_read_timeout(Some(HANDSHAKE_READ_TIMEOUT))
            .context("setting handshake read timeout")?;

        let (challenge_opcode, challenge) = recv_raw(&mut stream, None)?;
        let server_seed = server_seed(challenge_opcode, &challenge)?;

        let username_n =
            NormalizedString::new(username).map_err(|e| anyhow!("invalid username: {e}"))?;
        let seed = ProofSeed::new();
        let client_seed = seed.seed();
        // The proof is the 1.x one; the header cipher after it is 3.3.5a's own.
        let (client_proof, _) =
            seed.into_client_header_crypto(&username_n, session_key, server_seed);
        let build = u32::from(crate::CLIENT_BUILD);
        let account = username.to_uppercase();

        // Sent plain; header encryption starts right after. The addon block is required (cmangos
        // kicks a zero-size one); the stock list is what a stock install reports.
        let body = messages::auth_session_wotlk(
            build,
            &account,
            client_seed,
            u32::from(realm_id),
            &client_proof,
            &messages::STOCK_SECURE_ADDONS_WOTLK,
            last_banned_addon_time,
        );
        let crypto = Crypto::from(WotlkHeaderCrypto::client(&session_key));
        send_packet(&mut stream, None, opcode::CMSG_AUTH_SESSION, &body)
            .context("sending CMSG_AUTH_SESSION")?;

        let mut session = WorldSession {
            stream,
            crypto,
            link: LinkFacts::default(),
            chat_language: messages::LANGUAGE_COMMON,
            tutorial_flags: None,
            glue_events: Vec::new(),
            cast_counter: Default::default(),
            mover: 0,
            warden: WardenLink::shared(&session_key),
        };

        // AUTH_RESPONSE is not always first, so others are skipped; Warden data is answered in
        // place by the read.
        loop {
            let packet = session.recv_glue()?;
            match packet {
                ServerPacket::AuthResponse {
                    result,
                    billing_time_rested,
                    expansion,
                    ..
                } if result == messages::AUTH_OK => {
                    // The reference keeps the last AUTH_RESPONSE's billing group.
                    session.link.billing_time_rested = billing_time_rested.unwrap_or(0);
                    if let Some(expansion) = expansion {
                        session.link.expansion = expansion;
                    }
                    break;
                }
                // Queued, not refused: the server re-sends as we move up and ends with `AUTH_OK`.
                ServerPacket::AuthResponse {
                    result,
                    queue_position,
                    expansion,
                    ..
                } if result == messages::AUTH_WAIT_QUEUE => {
                    if let Some(expansion) = expansion {
                        session.link.expansion = expansion;
                    }
                    if !queued {
                        queued = true;
                        session
                            .set_read_timeout(Some(QUEUE_READ_TIMEOUT))
                            .context("relaxing the read timeout for the login queue")?;
                    }
                    if !on_event(WorldConnectEvent::Queued(queue_position)) {
                        bail!("login queue abandoned");
                    }
                }
                ServerPacket::AuthResponse { result, .. } => {
                    return Err(WorldAuthReject { code: result }.into())
                }
                _ => continue,
            }
        }
        // Admitted: the rest of the handshake is prompt again.
        if queued {
            session
                .set_read_timeout(Some(HANDSHAKE_READ_TIMEOUT))
                .context("restoring the handshake read timeout after the queue")?;
        }

        Ok(session)
    }

    /// Rested billing minutes (`GetBillingTimeRested`); always 0 from vmangos (`World.cpp:331`).
    pub fn billing_time_rested(&self) -> u32 {
        self.link.billing_time_rested
    }

    /// The account's expansion (`GetAccountExpansionLevel`): 2 for a Wrath account.
    pub fn expansion(&self) -> u8 {
        self.link.expansion
    }

    /// The tutorial flags read before the world stream since the last take, if any.
    pub fn take_tutorial_flags(&mut self) -> Option<Vec<u8>> {
        self.tutorial_flags.take()
    }

    /// The [`GLUE_KEPT`] packets read since the last take, in arrival order, but the tutorial flags
    /// ([`Self::take_tutorial_flags`]).
    pub fn take_glue_events(&mut self) -> Vec<SessionEvent> {
        std::mem::take(&mut self.glue_events)
    }

    /// Keep a [`GLUE_KEPT`] packet a glue-time read loop would otherwise skip.
    fn keep_glue(&mut self, packet: &ServerPacket) {
        match packet {
            ServerPacket::ClientCacheVersion { version } => {
                self.glue_events
                    .push(SessionEvent::ClientCacheVersion { version: *version });
            }
            ServerPacket::TutorialFlags(flags) => {
                self.tutorial_flags = Some(flags.bytes.clone());
            }
            ServerPacket::AccountDataTimes(t) => {
                self.glue_events
                    .push(SessionEvent::AccountDataTimes(t.clone()));
            }
            ServerPacket::AccountDataUpdate(u) => {
                self.glue_events
                    .push(SessionEvent::AccountDataUpdate(u.clone()));
            }
            ServerPacket::RealmSplit(s) => {
                self.glue_events.push(SessionEvent::RealmSplit(s.clone()));
            }
            ServerPacket::CharRename(r) => {
                self.glue_events.push(SessionEvent::CharRename(r.clone()))
            }
            ServerPacket::CharCustomize(r) => {
                self.glue_events
                    .push(SessionEvent::CharCustomize(r.clone()));
            }
            ServerPacket::CharFactionChange(r) => {
                self.glue_events
                    .push(SessionEvent::CharFactionChange(r.clone()));
            }
            ServerPacket::DeclinedNamesResult(r) => {
                self.glue_events.push(SessionEvent::DeclinedNamesResult(*r));
            }
            _ => {}
        }
    }

    /// `CMSG_READY_FOR_ACCOUNT_DATA_TIMES`; the times it answers are kept by whichever read meets
    /// them next ([`Self::take_glue_events`]), as nothing here waits on a reply.
    pub fn ready_for_account_data_times(&mut self) -> Result<()> {
        self.send(opcode::CMSG_READY_FOR_ACCOUNT_DATA_TIMES, &[])
    }

    /// `CMSG_REALM_SPLIT` with `state`, then its answer read off the link, kept for
    /// [`Self::take_glue_events`]: the character screen asks as it shows, with nothing after it to
    /// read the answer in.
    pub fn realm_split(&mut self, state: u32) -> Result<()> {
        self.send(opcode::CMSG_REALM_SPLIT, &messages::realm_split(state))?;
        loop {
            if let Some(ServerPacket::RealmSplit(_)) = self.recv_parsed()? {
                return Ok(());
            }
        }
    }

    /// A paid character service at character select: the request, then its answer read off the
    /// link and kept for [`Self::take_glue_events`], as a create waits for its result. A
    /// declension waits for nothing: AzerothCore drops it unanswered while declined names are off,
    /// and a later read keeps an answer that does come. Returns a success's guid and name, which
    /// the world entry that may follow logs in under.
    pub fn char_service(&mut self, opcode: u16, body: &[u8]) -> Result<Option<(u64, String)>> {
        if opcode == opcode::CMSG_SET_PLAYER_DECLINED_NAMES {
            self.send(opcode, body)?;
            return Ok(None);
        }
        let answer = match opcode {
            opcode::CMSG_CHAR_RENAME => opcode::SMSG_CHAR_RENAME,
            opcode::CMSG_CHAR_CUSTOMIZE => opcode::SMSG_CHAR_CUSTOMIZE,
            opcode::CMSG_CHAR_FACTION_CHANGE | opcode::CMSG_CHAR_RACE_CHANGE => {
                opcode::SMSG_CHAR_FACTION_CHANGE
            }
            _ => return Err(anyhow!("{opcode:#x} is no character service")),
        };
        self.send(opcode, body)?;
        loop {
            let renamed = |r: &messages::CharChangeResult| {
                r.applied
                    .as_ref()
                    .filter(|_| r.result == 0)
                    .map(|a| (a.guid, a.name.clone()))
            };
            match self.recv_parsed()? {
                Some(ServerPacket::CharRename(r)) if answer == opcode::SMSG_CHAR_RENAME => {
                    return Ok(r.renamed.filter(|_| r.result == 0));
                }
                Some(ServerPacket::CharCustomize(r)) if answer == opcode::SMSG_CHAR_CUSTOMIZE => {
                    return Ok(renamed(&r));
                }
                Some(ServerPacket::CharFactionChange(r))
                    if answer == opcode::SMSG_CHAR_FACTION_CHANGE =>
                {
                    return Ok(renamed(&r));
                }
                _ => {}
            }
        }
    }

    /// `CMSG_REQUEST_ACCOUNT_DATA`; the slot's bytes are kept as the times are.
    pub fn request_account_data(&mut self, slot: u32) -> Result<()> {
        self.send(
            opcode::CMSG_REQUEST_ACCOUNT_DATA,
            &messages::request_account_data(slot),
        )
    }

    /// `CMSG_UPDATE_ACCOUNT_DATA`; the server's receipt is read past later.
    pub fn update_account_data(&mut self, slot: u32, time: u32, bytes: &[u8]) -> Result<()> {
        self.send(
            opcode::CMSG_UPDATE_ACCOUNT_DATA,
            &messages::update_account_data(slot, time, bytes),
        )
    }

    /// Set the socket's read timeout; `None` makes reads block.
    pub fn set_read_timeout(&self, timeout: Option<std::time::Duration>) -> Result<()> {
        self.stream
            .set_read_timeout(timeout)
            .context("setting world socket read timeout")
    }

    /// One packet of the handshake or the roster: the auth response and the character list parsed,
    /// every other packet left as [`ServerPacket::Other`]. Warden data is answered here.
    fn recv_glue(&mut self) -> Result<ServerPacket> {
        let (opcode, body) = recv_raw(&mut self.stream, Some(&mut self.crypto.decrypter))?;
        match opcode {
            opcode::SMSG_WARDEN_DATA => {
                self.on_warden(&body)?;
                Ok(ServerPacket::Other { opcode })
            }
            opcode::SMSG_AUTH_RESPONSE => messages::parse_auth_response_wotlk(&body)
                .map_err(|e| anyhow!("parsing SMSG_AUTH_RESPONSE: {e}")),
            opcode::SMSG_CHAR_ENUM => messages::parse_server(opcode, &body)
                .map_err(|e| anyhow!("parsing SMSG_CHAR_ENUM: {e}")),
            // Kept for every login on the link; a body that does not parse is skipped.
            opcode::SMSG_ADDON_INFO => {
                if let Ok(ServerPacket::AddonInfo {
                    statuses,
                    records,
                    banned,
                }) = messages::parse_server(opcode, &body)
                {
                    self.link.addon_info = Some(statuses);
                    self.link.addon_records = Some(records);
                    self.link.banned_addons = banned;
                }
                Ok(ServerPacket::Other { opcode })
            }
            opcode if GLUE_KEPT.contains(&opcode) => {
                if let Ok(packet) = messages::parse_server(opcode, &body) {
                    self.keep_glue(&packet);
                }
                Ok(ServerPacket::Other { opcode })
            }
            _ => Ok(ServerPacket::Other { opcode }),
        }
    }

    /// Read + decrypt + parse one server packet, answering any Warden data on the way.
    pub fn recv(&mut self) -> Result<ServerPacket> {
        let packet = loop {
            let (opcode, body) = recv_raw(&mut self.stream, Some(&mut self.crypto.decrypter))?;
            if opcode == opcode::SMSG_WARDEN_DATA {
                self.on_warden(&body)?;
                continue;
            }
            break messages::parse_server(opcode, &body).map_err(|e| super::Unparsed {
                opcode,
                reason: e.to_string(),
            })?;
        };
        self.keep_glue(&packet);
        // `SMSG_ADDON_INFO` can reach any of the handshake's read loops, so it is caught here.
        if let ServerPacket::AddonInfo {
            statuses,
            records,
            banned,
        } = &packet
        {
            self.link.addon_info = Some(statuses.clone());
            self.link.addon_records = Some(records.clone());
            self.link.banned_addons.clone_from(banned);
        }
        Ok(packet)
    }

    /// The next packet a request at character select reads past, or `None` for one whose body did
    /// not parse: skipped, as the world stream skips it ([`WorldReader::poll`]), since back from
    /// the world the link still carries what the world session left in flight (a pong, a reply
    /// vmangos serves to an authenticated session).
    fn recv_parsed(&mut self) -> Result<Option<ServerPacket>> {
        match self.recv() {
            Ok(packet) => Ok(Some(packet)),
            Err(e) if e.downcast_ref::<super::Unparsed>().is_some() => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The `SMSG_ADDON_INFO` statuses this connection received, for every login on it; `None` is
    /// real, as vmangos stays silent when it rejects the addon block (`WorldSocket.cpp:447`).
    pub fn addon_info(&self) -> Option<&[u8]> {
        self.link.addon_info.as_deref()
    }

    /// The banned-addon entries of the `SMSG_ADDON_INFO` this connection received.
    pub fn banned_addons(&self) -> &[messages::BannedAddon] {
        &self.link.banned_addons
    }

    /// Full `SMSG_ADDON_INFO` records received on this connection, for `.pub` / `.url` persistence.
    pub fn addon_records(&self) -> Option<&[messages::AddonInfoRecord]> {
        self.link.addon_records.as_deref()
    }

    /// One `SMSG_WARDEN_DATA` read in place: its scripts kept for the glue, its replies sent now. A
    /// module or seed benilla cannot answer ends the session ([`crate::WardenRefused`]).
    fn on_warden(&mut self, body: &[u8]) -> Result<()> {
        let received = self
            .warden
            .lock()
            .map_err(|_| anyhow!("Warden lock"))?
            .receive(body)?;
        self.glue_events.extend(
            received
                .scripts
                .into_iter()
                .map(|chunk| SessionEvent::WardenScript { chunk }),
        );
        self.flush_warden()
    }

    /// Every Warden reply waiting, sealed and sent in order.
    fn flush_warden(&mut self) -> Result<()> {
        let sealed = self
            .warden
            .lock()
            .map_err(|_| anyhow!("Warden lock"))?
            .seal_outgoing();
        for body in sealed {
            self.send(opcode::CMSG_WARDEN_DATA, &body)?;
        }
        Ok(())
    }

    /// Send a client packet (encrypted header + plaintext body).
    fn send(&mut self, opcode: u16, body: &[u8]) -> Result<()> {
        send_packet(
            &mut self.stream,
            Some(&mut self.crypto.encrypter),
            opcode,
            body,
        )
    }

    /// Request and return the character list, remembering each race for the chat language.
    pub fn char_enum(&mut self) -> Result<Vec<Character>> {
        self.send(opcode::CMSG_CHAR_ENUM, &[])?;
        loop {
            let packet = self.recv_glue()?;
            match packet {
                ServerPacket::CharEnum { characters } => {
                    self.link.roster_races = characters.iter().map(|c| (c.guid, c.race)).collect();
                    return Ok(characters);
                }
                // The server interleaves account-data / cache packets here; skip them.
                _ => continue,
            }
        }
    }

    /// Create a character; returns the `SMSG_CHAR_CREATE` result byte.
    pub fn create_character(&mut self, req: &messages::CharCreateReq) -> Result<u8> {
        self.send(opcode::CMSG_CHAR_CREATE, &messages::char_create(req))?;
        loop {
            if let Some(ServerPacket::CharCreate { result }) = self.recv_parsed()? {
                return Ok(result);
            }
        }
    }

    /// Delete a character at character select; returns the `SMSG_CHAR_DELETE` result byte.
    pub fn delete_character(&mut self, guid: u64) -> Result<u8> {
        self.send(opcode::CMSG_CHAR_DELETE, &messages::full_guid(guid))?;
        loop {
            if let Some(ServerPacket::CharDelete { result }) = self.recv_parsed()? {
                return Ok(result);
            }
        }
    }

    /// Enter the world as `guid`, adopting its faction tongue for chat (Common if not enumerated).
    pub fn player_login(&mut self, guid: u64) -> Result<()> {
        self.chat_language = self
            .link
            .roster_races
            .get(&guid)
            .map_or(messages::LANGUAGE_COMMON, |&race| {
                messages::faction_language(race)
            });
        self.send(opcode::CMSG_PLAYER_LOGIN, &messages::full_guid(guid))
    }

    /// Declare the unit we move, as the 1.12 client does at its own create; vmangos drops moves
    /// until then.
    pub fn set_active_mover(&mut self, guid: u64) -> Result<()> {
        self.mover = guid;
        self.send(opcode::CMSG_SET_ACTIVE_MOVER, &messages::full_guid(guid))
    }

    /// Acknowledge a triggered cinematic as finished (`CMSG_COMPLETE_CINEMATIC`, empty body).
    pub fn complete_cinematic(&mut self) -> Result<()> {
        self.send(opcode::CMSG_COMPLETE_CINEMATIC, &[])
    }

    /// Start walking forward (`MSG_MOVE_START_FORWARD`).
    pub fn start_forward(&mut self, pos: [f32; 3], orientation: f32) -> Result<()> {
        self.send(
            opcode::MSG_MOVE_START_FORWARD,
            &messages::movement(self.mover, &movement_info(pos, orientation, mf::FORWARD)),
        )
    }

    /// Continue moving (`MSG_MOVE_HEARTBEAT`).
    pub fn heartbeat(&mut self, pos: [f32; 3], orientation: f32) -> Result<()> {
        self.send(
            opcode::MSG_MOVE_HEARTBEAT,
            &messages::movement(self.mover, &movement_info(pos, orientation, mf::FORWARD)),
        )
    }

    /// Stop (`MSG_MOVE_STOP`, no movement flags).
    pub fn stop(&mut self, pos: [f32; 3], orientation: f32) -> Result<()> {
        self.send(
            opcode::MSG_MOVE_STOP,
            &messages::movement(self.mover, &movement_info(pos, orientation, mf::NONE)),
        )
    }

    /// Ack a `SMSG_FORCE_*_SPEED_CHANGE` at rest with the guid, counter and exact speed.
    pub fn force_speed_ack(
        &mut self,
        kind: messages::SpeedKind,
        guid: u64,
        counter: u32,
        speed: f32,
        pos: [f32; 3],
        orientation: f32,
    ) -> Result<()> {
        self.send(
            kind.ack_opcode(),
            &messages::force_speed_ack(
                guid,
                counter,
                &movement_info(pos, orientation, mf::NONE),
                speed,
            ),
        )
    }

    /// Ack a finished self `SMSG_MONSTER_MOVE` at its endpoint (`CMSG_MOVE_SPLINE_DONE`).
    pub fn move_spline_done(
        &mut self,
        pos: [f32; 3],
        orientation: f32,
        spline_id: u32,
    ) -> Result<()> {
        self.send(
            opcode::CMSG_MOVE_SPLINE_DONE,
            &messages::move_spline_done(
                self.mover,
                &movement_info(pos, orientation, mf::NONE),
                spline_id,
            ),
        )
    }

    /// Ask a player's name (`CMSG_NAME_QUERY`), answered by `SMSG_NAME_QUERY_RESPONSE`.
    pub fn name_query(&mut self, guid: u64) -> Result<()> {
        self.send(opcode::CMSG_NAME_QUERY, &messages::full_guid(guid))
    }

    /// Ask a creature template's name (`CMSG_CREATURE_QUERY`).
    pub fn creature_query(&mut self, entry: u32, guid: u64) -> Result<()> {
        self.send(
            opcode::CMSG_CREATURE_QUERY,
            &messages::creature_query(entry, guid),
        )
    }

    /// Cast a spell (`CMSG_CAST_SPELL`), `None` targeting self; a refusal is `SMSG_CAST_RESULT`.
    pub fn cast_spell(&mut self, spell_id: u32, target: Option<u64>) -> Result<()> {
        let count = self.cast_counter.take();
        self.send(
            opcode::CMSG_CAST_SPELL,
            &messages::cast_spell(count, spell_id, target),
        )
    }

    /// Cast a spell at a ground point in world coords (`TARGET_FLAG_DEST_LOCATION`).
    pub fn cast_spell_at_dest(&mut self, spell_id: u32, dest: [f32; 3]) -> Result<()> {
        let count = self.cast_counter.take();
        self.send(
            opcode::CMSG_CAST_SPELL,
            &messages::cast_spell_at_dest(count, spell_id, dest.into()),
        )
    }

    /// Cast an OPEN_LOCK spell (e.g. 3365 Opening, 2575 Mining) at a GameObject.
    pub fn cast_spell_gameobject(&mut self, spell_id: u32, go_guid: u64) -> Result<()> {
        let count = self.cast_counter.take();
        self.send(
            opcode::CMSG_CAST_SPELL,
            &messages::cast_spell_gameobject(count, spell_id, go_guid),
        )
    }

    /// Ask an item template (`CMSG_ITEM_QUERY_SINGLE`).
    pub fn item_query(&mut self, entry: u32, guid: u64) -> Result<()> {
        self.send(
            opcode::CMSG_ITEM_QUERY_SINGLE,
            &messages::item_query(entry, guid),
        )
    }

    /// Use an item by bag position (`CMSG_USE_ITEM`), casting `spell_id`; the server matches
    /// `item_guid` against the slot.
    pub fn use_item(
        &mut self,
        bag_index: u8,
        slot: u8,
        spell_id: u32,
        item_guid: u64,
    ) -> Result<()> {
        let count = self.cast_counter.take();
        self.send(
            opcode::CMSG_USE_ITEM,
            &messages::use_item(
                count,
                bag_index,
                slot,
                spell_id,
                item_guid,
                messages::UseItemTarget::default(),
            ),
        )
    }

    /// Open an item by bag position (`CMSG_OPEN_ITEM`).
    pub fn open_item(&mut self, bag_index: u8, slot: u8) -> Result<()> {
        self.send(
            opcode::CMSG_OPEN_ITEM,
            &messages::open_item(bag_index, slot),
        )
    }

    /// Equip a bag item (`CMSG_AUTOEQUIP_ITEM`).
    pub fn auto_equip_item(&mut self, bag_index: u8, slot: u8) -> Result<()> {
        self.send(
            opcode::CMSG_AUTOEQUIP_ITEM,
            &messages::auto_equip_item(bag_index, slot),
        )
    }

    /// Swap two player-array slots (`CMSG_SWAP_INV_ITEM`).
    pub fn swap_inv_item(&mut self, src_slot: u8, dst_slot: u8) -> Result<()> {
        self.send(
            opcode::CMSG_SWAP_INV_ITEM,
            &messages::swap_inv_item(src_slot, dst_slot),
        )
    }

    /// Ask a vendor's stock (`CMSG_LIST_INVENTORY`), answered by `SMSG_LIST_INVENTORY`.
    pub fn list_inventory(&mut self, vendor_guid: u64) -> Result<()> {
        self.send(
            opcode::CMSG_LIST_INVENTORY,
            &messages::list_inventory(vendor_guid),
        )
    }

    /// Buy from a vendor (`CMSG_BUY_ITEM`): the item `entry` at 1-based row `slot`.
    pub fn buy_item(&mut self, vendor_guid: u64, entry: u32, slot: u32, count: u32) -> Result<()> {
        self.send(
            opcode::CMSG_BUY_ITEM,
            &messages::buy_item(vendor_guid, entry, slot, count),
        )
    }

    /// Buy into a named container slot (`CMSG_BUY_ITEM_IN_SLOT`), the merchant cursor's drop.
    pub fn buy_item_in_slot(
        &mut self,
        vendor_guid: u64,
        entry: u32,
        slot: u32,
        bag_guid: u64,
        bag_slot: u8,
        count: u32,
    ) -> Result<()> {
        self.send(
            opcode::CMSG_BUY_ITEM_IN_SLOT,
            &messages::buy_item_in_slot(vendor_guid, entry, slot, bag_guid, bag_slot, count),
        )
    }

    /// Sell an item to a vendor (`CMSG_SELL_ITEM`); `count` 0 sells the whole stack.
    pub fn sell_item(&mut self, vendor_guid: u64, item_guid: u64, count: u32) -> Result<()> {
        self.send(
            opcode::CMSG_SELL_ITEM,
            &messages::sell_item(vendor_guid, item_guid, count),
        )
    }

    /// Buy a sold item back (`CMSG_BUYBACK_ITEM`); `slot` is the absolute buyback slot 74-85.
    pub fn buyback_item(&mut self, vendor_guid: u64, slot: u32) -> Result<()> {
        self.send(
            opcode::CMSG_BUYBACK_ITEM,
            &messages::buyback_item(vendor_guid, slot),
        )
    }

    /// Repair at a vendor (`CMSG_REPAIR_ITEM`); `item_guid` 0 repairs everything.
    pub fn repair_item(
        &mut self,
        vendor_guid: u64,
        item_guid: u64,
        guild_bank: bool,
    ) -> Result<()> {
        self.send(
            opcode::CMSG_REPAIR_ITEM,
            &messages::repair_item(vendor_guid, item_guid, guild_bank),
        )
    }

    /// Open the bank at a banker (`CMSG_BANKER_ACTIVATE`), answered by `SMSG_SHOW_BANK`.
    pub fn banker_activate(&mut self, banker_guid: u64) -> Result<()> {
        self.send(
            opcode::CMSG_BANKER_ACTIVATE,
            &messages::banker_activate(banker_guid),
        )
    }

    /// Buy the next bank bag slot; success is silent, failure answers `SMSG_BUY_BANK_SLOT_RESULT`.
    pub fn buy_bank_slot(&mut self, banker_guid: u64) -> Result<()> {
        self.send(
            opcode::CMSG_BUY_BANK_SLOT,
            &messages::buy_bank_slot(banker_guid),
        )
    }

    /// Deposit the item at `(bag, slot)` into the first free bank slot (`CMSG_AUTOBANK_ITEM`).
    pub fn autobank_item(&mut self, bag: u8, slot: u8) -> Result<()> {
        self.send(
            opcode::CMSG_AUTOBANK_ITEM,
            &messages::autobank_item(bag, slot),
        )
    }

    /// Withdraw a bank position, or deposit any other (`CMSG_AUTOSTORE_BANK_ITEM`).
    pub fn autostore_bank_item(&mut self, bag: u8, slot: u8) -> Result<()> {
        self.send(
            opcode::CMSG_AUTOSTORE_BANK_ITEM,
            &messages::autostore_bank_item(bag, slot),
        )
    }

    /// Ask an NPC's overhead `!`/`?` status (`CMSG_QUESTGIVER_STATUS_QUERY`).
    pub fn questgiver_status_query(&mut self, npc: u64) -> Result<()> {
        self.send(
            opcode::CMSG_QUESTGIVER_STATUS_QUERY,
            &messages::questgiver_status_query(npc),
        )
    }

    /// Open a questgiver dialog (`CMSG_QUESTGIVER_HELLO`), the server's gossip-hello path.
    pub fn questgiver_hello(&mut self, npc: u64) -> Result<()> {
        self.send(
            opcode::CMSG_QUESTGIVER_HELLO,
            &messages::questgiver_hello(npc),
        )
    }

    /// Ask a quest's detail panel (`CMSG_QUESTGIVER_QUERY_QUEST`).
    pub fn questgiver_query_quest(&mut self, npc: u64, quest: u32) -> Result<()> {
        self.send(
            opcode::CMSG_QUESTGIVER_QUERY_QUEST,
            &messages::questgiver_query_quest(npc, quest),
        )
    }

    /// Accept a quest (`CMSG_QUESTGIVER_ACCEPT_QUEST`); the server closes the gossip window.
    pub fn questgiver_accept_quest(
        &mut self,
        npc: u64,
        quest: u32,
        start_cheat: u32,
    ) -> Result<()> {
        self.send(
            opcode::CMSG_QUESTGIVER_ACCEPT_QUEST,
            &messages::questgiver_accept_quest(npc, quest, start_cheat),
        )
    }

    /// Ask a quest's turn-in panel: `REQUEST_ITEMS`, or `OFFER_REWARD` when nothing is required.
    pub fn questgiver_complete_quest(&mut self, npc: u64, quest: u32) -> Result<()> {
        self.send(
            opcode::CMSG_QUESTGIVER_COMPLETE_QUEST,
            &messages::questgiver_complete_quest(npc, quest),
        )
    }

    /// Advance to the reward panel (`CMSG_QUESTGIVER_REQUEST_REWARD`).
    pub fn questgiver_request_reward(&mut self, npc: u64, quest: u32) -> Result<()> {
        self.send(
            opcode::CMSG_QUESTGIVER_REQUEST_REWARD,
            &messages::questgiver_request_reward(npc, quest),
        )
    }

    /// Choose reward index `reward` and finish the quest (`CMSG_QUESTGIVER_CHOOSE_REWARD`).
    pub fn questgiver_choose_reward(&mut self, npc: u64, quest: u32, reward: u32) -> Result<()> {
        self.send(
            opcode::CMSG_QUESTGIVER_CHOOSE_REWARD,
            &messages::questgiver_choose_reward(npc, quest, reward),
        )
    }

    /// Ask a quest's full template by id alone (`CMSG_QUEST_QUERY`).
    pub fn quest_query(&mut self, quest_id: u32) -> Result<()> {
        self.send(opcode::CMSG_QUEST_QUERY, &messages::quest_query(quest_id))
    }

    /// Ask the server's unix-seconds clock, the epoch of timed-quest deadlines (`CMSG_QUERY_TIME`).
    pub fn query_time(&mut self) -> Result<()> {
        self.send(opcode::CMSG_QUERY_TIME, &messages::query_time())
    }

    /// Abandon a quest-log slot; no reply, the server clears the `PLAYER_QUEST_LOG` fields.
    pub fn questlog_remove_quest(&mut self, slot: u8) -> Result<()> {
        self.send(
            opcode::CMSG_QUESTLOG_REMOVE_QUEST,
            &messages::questlog_remove_quest(slot),
        )
    }

    /// Send a `/say` line, GM dot-commands included, in the character's own tongue.
    pub fn send_chat(&mut self, message: &str) -> Result<()> {
        self.send(
            opcode::CMSG_MESSAGECHAT,
            &messages::messagechat(messages::CHAT_TYPE_SAY, self.chat_language, message),
        )
    }

    /// Send a chat line on any lane; `target` is the whisper target or channel name.
    pub fn send_chat_kind(
        &mut self,
        chat_type: u32,
        target: Option<&str>,
        message: &str,
    ) -> Result<()> {
        self.send(
            opcode::CMSG_MESSAGECHAT,
            &messages::messagechat_kind(chat_type, self.chat_language, target, message),
        )
    }

    /// Join a channel; `password` is empty for a channel that has none.
    pub fn join_channel(&mut self, name: &str, password: &str) -> Result<()> {
        self.send(
            opcode::CMSG_JOIN_CHANNEL,
            &messages::join_channel(name, password),
        )
    }

    /// Leave a channel.
    pub fn leave_channel(&mut self, name: &str) -> Result<()> {
        self.send(opcode::CMSG_LEAVE_CHANNEL, &messages::leave_channel(name))
    }

    /// Invite a player to our group by name (`CMSG_GROUP_INVITE`).
    pub fn group_invite(&mut self, member_name: &str, flags: u32) -> Result<()> {
        self.send(
            opcode::CMSG_GROUP_INVITE,
            &messages::group_invite(member_name, flags),
        )
    }

    /// Accept the group invite we were just offered (`CMSG_GROUP_ACCEPT`, empty body).
    pub fn group_accept(&mut self, roles: u32) -> Result<()> {
        self.send(opcode::CMSG_GROUP_ACCEPT, &messages::group_accept(roles))
    }

    /// Leave or disband our group (`CMSG_GROUP_DISBAND`, empty body).
    pub fn group_disband(&mut self) -> Result<()> {
        self.send(opcode::CMSG_GROUP_DISBAND, &messages::group_disband())
    }

    /// Send an addon message: [`messages::LANGUAGE_ADDON`] as the language, `target` the channel
    /// name on [`messages::CHAT_TYPE_CHANNEL`]. vmangos drops it unless `AddonChannel` is on and
    /// the lane allows it. Probe-only: benilla runs no third-party addons.
    pub fn send_addon_message(
        &mut self,
        chat_type: u32,
        target: Option<&str>,
        text: &str,
    ) -> Result<()> {
        self.send(
            opcode::CMSG_MESSAGECHAT,
            &messages::messagechat_kind(chat_type, messages::LANGUAGE_ADDON, target, text),
        )
    }

    /// Echo a same-map teleport ack; without it the server freezes our movement.
    pub fn teleport_ack(&mut self, guid: u64, counter: u32) -> Result<()> {
        self.send(
            opcode::MSG_MOVE_TELEPORT_ACK,
            &messages::teleport_ack(guid, counter, client_uptime_ms()),
        )
    }

    /// Ack a cross-map worldport (empty body); without it nothing on the new map is streamed.
    pub fn worldport_ack(&mut self) -> Result<()> {
        self.send(opcode::MSG_MOVE_WORLDPORT_ACK, &[])
    }

    /// Ack a granted mover mode with the counter and current `pose`; nothing applies until then.
    pub fn move_mode_ack(
        &mut self,
        guid: u64,
        counter: u32,
        mode: MoveMode,
        apply: bool,
        flags: crate::messages::MoveFlags,
        pose: ([f32; 3], f32),
    ) -> Result<()> {
        let info = movement_info(pose.0, pose.1, flags);
        let trailing = mode.ack_carries_apply().then_some(apply);
        self.send(
            mode.ack_opcode(apply),
            &messages::move_flag_ack(guid, counter, &info, trailing),
        )
    }

    /// Release the spirit (`CMSG_REPOP_REQUEST`).
    pub fn repop_request(&mut self) -> Result<()> {
        self.send(opcode::CMSG_REPOP_REQUEST, &messages::repop_request(false))
    }

    /// Ask where our corpse is (`MSG_CORPSE_QUERY`, empty body), answered on the same opcode.
    pub fn corpse_query(&mut self) -> Result<()> {
        self.send(opcode::MSG_CORPSE_QUERY, &[])
    }

    /// Self-resurrect; the server casts `PLAYER_SELF_RES_SPELL` and zeroes it.
    pub fn self_res(&mut self) -> Result<()> {
        self.send(opcode::CMSG_SELF_RES, &[])
    }

    /// Take the Spirit Healer's resurrection: 50% health and a 25% durability loss.
    pub fn spirit_healer_activate(&mut self, npc: u64) -> Result<()> {
        self.send(
            opcode::CMSG_SPIRIT_HEALER_ACTIVATE,
            &messages::spirit_healer_activate(npc),
        )
    }

    /// Start melee auto-attack (`CMSG_ATTACKSWING`), echoed as `SMSG_ATTACKSTART`.
    pub fn attack_swing(&mut self, guid: u64) -> Result<()> {
        self.send(opcode::CMSG_ATTACKSWING, &messages::attack_swing(guid))
    }

    /// Set our target (`CMSG_SET_SELECTION`, full guid); the client selects before it casts.
    pub fn set_selection(&mut self, guid: u64) -> Result<()> {
        self.send(opcode::CMSG_SET_SELECTION, &messages::full_guid(guid))
    }

    /// Open a loot window (`CMSG_LOOT`), answered by `SMSG_LOOT_RESPONSE`.
    pub fn loot(&mut self, guid: u64) -> Result<()> {
        self.send(opcode::CMSG_LOOT, &messages::loot(guid))
    }

    /// Use a world GameObject; the server answers by type, or not at all.
    pub fn gameobj_use(&mut self, guid: u64) -> Result<()> {
        self.send(opcode::CMSG_GAMEOBJ_USE, &messages::gameobj_use(guid))
    }

    /// Ask a GameObject template (`CMSG_GAMEOBJECT_QUERY`).
    pub fn gameobject_query(&mut self, entry: u32, guid: u64) -> Result<()> {
        self.send(
            opcode::CMSG_GAMEOBJECT_QUERY,
            &messages::gameobject_query(entry, guid),
        )
    }

    /// Take one loot row; `loot_slot` is the 0-based row of the `SMSG_LOOT_RESPONSE`.
    pub fn autostore_loot_item(&mut self, loot_slot: u8) -> Result<()> {
        self.send(
            opcode::CMSG_AUTOSTORE_LOOT_ITEM,
            &messages::autostore_loot_item(loot_slot),
        )
    }

    /// Take the loot's coin (`CMSG_LOOT_MONEY`, empty body).
    pub fn loot_money(&mut self) -> Result<()> {
        self.send(opcode::CMSG_LOOT_MONEY, &messages::loot_money())
    }

    /// Close the loot window; the server ignores `guid` and releases its own loot target.
    pub fn loot_release(&mut self, guid: u64) -> Result<()> {
        self.send(opcode::CMSG_LOOT_RELEASE, &messages::loot_release(guid))
    }

    /// Split into a reader and a writer on cloned sockets, after [`Self::player_login`].
    pub fn into_split(self) -> Result<(WorldReader, WorldWriter)> {
        // A quiet world is legal, so streaming reads block without a timeout.
        self.stream
            .set_read_timeout(None)
            .context("clearing handshake read timeout")?;
        let read_stream = self
            .stream
            .try_clone()
            .context("cloning world socket for split")?;
        let Crypto {
            encrypter,
            decrypter,
        } = self.crypto;
        Ok((
            WorldReader {
                stream: read_stream,
                decrypter,
                link: self.link,
                warden: self.warden.clone(),
            },
            WorldWriter {
                stream: self.stream,
                encrypter,
                chat_language: self.chat_language,
                mover: self.mover,
                warden: self.warden,
            },
        ))
    }

    /// The halves [`Self::into_split`] made, one session again on the same connection: a logout or
    /// a refused character login returns to character select on the link it entered by, where the
    /// reference re-enumerates, with no new authentication. The cipher keeps the state each
    /// direction reached, and the reads wait with the handshake's bound again, as every park step
    /// awaits one reply.
    pub fn rejoin(reader: WorldReader, writer: WorldWriter) -> Result<Self> {
        // The read half is a clone of the write half's socket; dropping it closes nothing.
        let WorldReader {
            decrypter, link, ..
        } = reader;
        let mut session = WorldSession {
            stream: writer.stream,
            crypto: Crypto {
                encrypter: writer.encrypter,
                decrypter,
            },
            link,
            chat_language: writer.chat_language,
            tutorial_flags: None,
            glue_events: Vec::new(),
            cast_counter: Default::default(),
            mover: writer.mover,
            warden: writer.warden,
        };
        session
            .set_read_timeout(Some(HANDSHAKE_READ_TIMEOUT))
            .context("restoring the park's read timeout")?;
        // A reply the world read queued after the writer was taken back still leaves, in order.
        session.flush_warden()?;
        Ok(session)
    }

    /// Log out to character select, waiting up to `timeout`; needs a socket read timeout.
    pub fn logout(&mut self, timeout: std::time::Duration) -> Result<()> {
        self.send(opcode::CMSG_LOGOUT_REQUEST, &[])?;
        let deadline = std::time::Instant::now() + timeout;
        let mut denied = false;
        while std::time::Instant::now() < deadline {
            match self.recv() {
                Ok(ServerPacket::LogoutComplete) => return Ok(()),
                Ok(ServerPacket::LogoutResponse { reason, .. }) => {
                    // A non-zero reason means the server refused (combat, falling, GM-frozen).
                    denied = reason != messages::LOGOUT_SUCCESS;
                }
                Ok(_) => {}
                Err(_) => {} // a read-timeout tick; poll until the deadline
            }
        }
        if denied {
            bail!("logout refused by server (in combat / not allowed)")
        }
        bail!("timed out waiting for SMSG_LOGOUT_COMPLETE")
    }
}
