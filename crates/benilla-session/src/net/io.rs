//! The wire threads' own rules: the logon and its realmd link, the realm and character parks, the
//! writer, and the ping clock. `benilla-app` runs the threads and its [`crate::login`] policy.

use crate::net::{CharRequest, ClientCommand, ParkRequest, ParkSender, RealmRequest};
use anyhow::{anyhow, Result};
use benilla_assets::LockRecover;
use benilla_protocol::{CharAction, Poll, SessionEvent, WorldReader, WorldSession, WorldWriter};
use crossbeam_channel::{Receiver, Sender};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The inbound census: every packet off the world socket, and the unix ms of the latest, which
/// tell a silent server from a dead socket for the runaway watch (`benilla-app`'s
/// `net::motion`).
pub(crate) static INBOUND_PACKETS: AtomicU64 = AtomicU64::new(0);

static LAST_INBOUND_UNIX_MS: AtomicU64 = AtomicU64::new(0);

/// The world connection's byte counters, `GetNetStats`' bandwidths: each message read counts its
/// opcode and body (`0x633354`), each send its opcode word and body (`0x632be0`); both wrap as the
/// reference's 32-bit counters and reset as the connection opens (`0x63208b`, `0x632091`).
static WORLD_BYTES_IN: AtomicU32 = AtomicU32::new(0);

static WORLD_BYTES_OUT: AtomicU32 = AtomicU32::new(0);

/// Whether the outbound opcode trace (tag `out`) is armed.
pub static TRACE_OUT: AtomicBool = AtomicBool::new(false);

/// Counts one packet, parsed or skipped: either proves the socket is alive.
/// One dungeon finder send on the wire.
fn lfg_send(w: &mut WorldWriter, request: benilla_ui::script::LfgRequest) -> anyhow::Result<()> {
    use benilla_ui::script::LfgRequest as R;
    match request {
        R::GetStatus => w.lfg_get_status(),
        R::PlayerLockInfo => w.lfg_player_lock_info_request(),
        R::PartyLockInfo => w.lfg_party_lock_info_request(),
        R::Join {
            roles,
            no_partial_clear,
            achievements,
            slots,
            needs,
            comment,
        } => w.lfg_join(&benilla_protocol::messages::LfgJoin {
            roles,
            no_partial_clear,
            achievements,
            slots: &slots,
            needs,
            comment: &comment,
        }),
        R::Leave => w.lfg_leave(),
        R::ProposalResult { id, accept } => w.lfg_proposal_result(id, accept),
        R::SetRoles(roles) => w.lfg_set_roles(roles),
        R::BootVote(vote) => w.lfg_set_boot_vote(vote),
        R::Teleport(out) => w.lfg_teleport(out),
        R::SetComment(comment) => w.lfg_set_comment(&comment),
        R::LfrJoin(key) => w.lfr_join(key),
        R::LfrLeave(key) => w.lfr_leave(key),
    }
}

fn note_inbound() {
    INBOUND_PACKETS.fetch_add(1, Ordering::Relaxed);
    LAST_INBOUND_UNIX_MS.store(unix_ms(), Ordering::Relaxed);
}

/// Wall-clock unix ms, the clock two processes' traces share (the trace header's `t0`).
fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// `(packets seen, ms since the last one)`.
pub fn inbound_census() -> (u64, Option<u64>) {
    let last = LAST_INBOUND_UNIX_MS.load(Ordering::Relaxed);
    (
        INBOUND_PACKETS.load(Ordering::Relaxed),
        (last != 0).then(|| unix_ms().saturating_sub(last)),
    )
}

/// One login attempt and the abandon generation at submit time; the thread discards the attempt
/// at its next stage boundary once a Cancel has moved the counter. A counter, since a flag cleared
/// by the next submit would un-cancel the attempt in flight.
#[derive(Clone)]
pub struct LoginRequest {
    pub user: String,
    pub pass: String,
    /// The realmlist to dial, `host[:port]`, per attempt so an edit mid-dial cannot retarget the
    /// connection in flight.
    pub host: String,
    pub generation: u64,
}

/// The park-answer receivers: credentials, and the realm and character requests on the one
/// ordered channel ([`ParkRequest`]).
pub struct Parks {
    pub login_rx: Receiver<LoginRequest>,
    pub park_rx: Receiver<ParkRequest>,
    /// The screen asks for the roster itself ([`CharRequest::Enumerate`], the stock glue's
    /// `GetCharacterListUpdate`); false, with no stock glue VM up, the IO thread enumerates on
    /// reaching the character park and after a create or delete. Read as each world park is
    /// entered; the app sets it as it installs the VM that runs ([`super::RosterPolicy`]).
    pub screen_asks_roster: Arc<AtomicBool>,
}

/// World sessions begun this process, each numbered from 1; the events a session sends carry its
/// number, so a reply is told from an older link's.
pub static WORLD_EPOCH: AtomicU64 = AtomicU64::new(0);

/// How long a realm-list query waits for realmd; the park serving it is deaf that long.
const REALM_REFRESH_TIMEOUT: Duration = Duration::from_secs(5);

/// The reference's 30 s ping timer. vmangos kicks a socket whose pings come faster than 27 s apart
/// more than twice (`WorldSocket::_HandlePing`), so this must not shrink.
const PING_INTERVAL: Duration = Duration::from_secs(30);

/// Round trips [`PingClock`] keeps: 15. The reference's ring (`conn+0x2e54`) has 16 slots, but
/// `read == write` means empty and the pong handler advances the read index, so at most 15 are
/// ever averaged.
pub const RTT_RING: usize = 15;

/// The connection's ping stats, the reference's per-connection block (`conn+0x2e54` ring,
/// `+0x2e94/+0x2e98` head and tail, `+0x2e4c` send stamp, `+0x2e50` expected sequence) under one
/// lock, as `conn+0x2ea8` guards it for the pong handler (`0x6325e5`) and `GetNetStats`
/// (`0x6320d8`).
///
/// The write thread stamps each `CMSG_PING`; the read thread times the `SMSG_PONG` the instant it
/// lands, as the reference's receive path hands it to the pong handler inline, since timing it in
/// the frame drain would add a client frame to every reading; the app reads
/// [`Self::avg_latency_ms`].
#[derive(Default)]
pub struct PingClock {
    /// Sequence of the latest ping sent, counting from 1 per connection.
    pub sequence: u32,
    /// When that ping went out; before the first, when the connect completed (`0x6320aa`).
    pub sent_at: Option<Instant>,
    /// The last round trip (ms), sent as the next ping's `lastRtt` as the reference does.
    pub last_rtt_ms: Option<u32>,
    /// The latest [`RTT_RING`] round trips (ms), oldest first.
    pub rtt_ring: std::collections::VecDeque<u32>,
    /// When the world connection's connect completed (stored at `0x632085`); `None` before the first.
    opened_at: Option<Instant>,
}

impl PingClock {
    /// The pong handler: times and files one `SMSG_PONG`; a mismatched sequence is dropped, as in
    /// the reference.
    pub fn record_pong(&mut self, sequence: u32) -> Option<u32> {
        let sent = self.sent_at.filter(|_| self.sequence == sequence)?;
        let rtt = sent.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        self.file_rtt(rtt);
        Some(rtt)
    }

    /// The filing half of [`Self::record_pong`], apart so a test can give exact milliseconds.
    pub fn file_rtt(&mut self, rtt: u32) {
        self.last_rtt_ms = Some(rtt);
        if self.rtt_ring.len() == RTT_RING {
            self.rtt_ring.pop_front();
        }
        self.rtt_ring.push_back(rtt);
    }

    /// `GetNetStats`' latency: the unsigned truncating mean of the samples present (`div`); `None`
    /// when empty, which the UI shows as the reference's 0.
    pub fn avg_latency_ms(&self) -> Option<u32> {
        if self.rtt_ring.is_empty() {
            return None;
        }
        let sum: u64 = self.rtt_ring.iter().map(|&ms| u64::from(ms)).sum();
        Some((sum / self.rtt_ring.len() as u64) as u32)
    }

    /// Forgets this connection's measurements; the connect and send stamps stay.
    pub fn clear(&mut self) {
        *self = Self {
            opened_at: self.opened_at,
            sent_at: self.sent_at,
            ..Self::default()
        };
    }

    /// The connection opens (`0x632060`): the connect stamp (`0x632085`), the byte counters
    /// (`0x63208b`, `0x632091`) and the ring (`0x632097`, `0x63209d`) reset, and the send stamp
    /// set to now (`0x6320a3`-`0x6320aa`).
    pub fn open(&mut self) {
        self.clear();
        let now = Instant::now();
        self.opened_at = Some(now);
        self.sent_at = Some(now);
        WORLD_BYTES_IN.store(0, Ordering::Relaxed);
        WORLD_BYTES_OUT.store(0, Ordering::Relaxed);
    }

    /// `GetNetStats`' counters (`0x6320d0`); `None` before any connection.
    pub fn stats(&self) -> Option<benilla_ui::script::NetStats> {
        let opened = self.opened_at?;
        Some(benilla_ui::script::NetStats {
            bytes_in: WORLD_BYTES_IN.load(Ordering::Relaxed),
            bytes_out: WORLD_BYTES_OUT.load(Ordering::Relaxed),
            age_ms: opened.elapsed().as_millis().min(u128::from(u32::MAX)) as u32,
            latency_ms: self.avg_latency_ms().unwrap_or(0),
        })
    }
}

/// A received message's bytes: its 2-byte opcode and its body (`0x633354`).
pub fn count_received(_opcode: u16, body_len: usize) {
    WORLD_BYTES_IN.fetch_add(received_bytes(body_len), Ordering::Relaxed);
}

/// What [`count_received`] adds: the message store's size, opcode included (`0x63334b`).
fn received_bytes(body_len: usize) -> u32 {
    body_len as u32 + 2
}

/// A sent message's bytes: its 4-byte opcode word and its body (`0x632be0`), and the outbound trace.
pub fn count_sent(opcode: u16, body_len: usize) {
    WORLD_BYTES_OUT.fetch_add(sent_bytes(body_len), Ordering::Relaxed);
    if TRACE_OUT.load(Ordering::Relaxed) {
        trace_out(opcode, body_len);
    }
}

/// What [`count_sent`] adds: the store's unread bytes, the opcode word included (`0x632b68`).
fn sent_bytes(body_len: usize) -> u32 {
    body_len as u32 + 4
}

/// Cap on send warnings per connection, so a movement stream during an outage cannot flood the log.
const SEND_WARN_CAP: u32 = 8;

/// What one wake-up at the character park asked for, so every jump out is made outside `select!`.
pub enum Parked {
    /// `CMSG_PLAYER_LOGIN` with this guid.
    Play(u64),
    /// A create or delete was serviced in place; its result byte still has to go out.
    Acted(CharAction, u8),
    /// `CMSG_CHAR_ENUM` was serviced in place; the roster is re-emitted, with no result.
    Listed,
    /// A Warden exchange benilla cannot answer ended the roster: the login fails for good.
    Refused(String),
    /// Stay parked: a realm-list refresh, or a Cancel over this screen.
    StayPut,
    /// Drop the parked world session and dial this realm under the abandon generation its ask
    /// carried.
    Realm(benilla_protocol::RealmInfo, u64),
    /// Drop the parked world session and return to the logon park.
    Leave,
    /// Select's Back: return to the pre-logon park.
    Repark,
    /// A new login: drop the session and the logon, and run it.
    Login(LoginRequest),
    /// The app dropped a channel end.
    Exit,
}

/// How one connection cycle ended; a stream failure is the `Err` of `Result`. A logout and a
/// refused character login end no cycle: the link goes back to character select.
pub enum Cycle {
    /// The app dropped a channel end: end the read thread.
    Exit,
    /// Back to the pre-logon park with nothing to announce: a pre-roster failure (already
    /// reported), a canceled attempt, or select's Back ([`CharRequest::Abandon`]).
    Repark,
}

/// What the read thread hands the write thread on the swap channel, in order.
pub enum WriterSwap {
    /// A world entry's writer. `fresh_link` is the connection's first entry, whose ping block
    /// starts empty; a later entry on the same link keeps it, as the reference's lives on the
    /// connection (`conn+0x2e54`).
    Install {
        writer: WorldWriter,
        fresh_link: bool,
    },
    /// The world session is over and the link kept: the writer goes back to the read thread on
    /// this reply once [`ClientCommand::LeftWorld`] says the teardown's sends are queued, and
    /// commands drop from there until the next install. `None` answers with no writer held.
    Reclaim(Sender<Option<WorldWriter>>),
}

/// Everything [`spawn_net`] hands the app.
pub struct NetHandles {
    pub events: Receiver<SessionEvent>,
    pub commands: Sender<ClientCommand>,
    pub pick: ParkSender<CharRequest>,
    pub realm: ParkSender<RealmRequest>,
    pub screen_asks_roster: Arc<AtomicBool>,
    pub login: Sender<LoginRequest>,
    pub login_abandon: Arc<AtomicU64>,
    pub ping: Arc<Mutex<PingClock>>,
}

/// What the logon park's wait ended with.
pub enum LogonAnswer {
    /// `ChangeRealm` (`0x4defb0`): dial this realm with the logon's session key, under the abandon
    /// generation the ask carried.
    Enter(benilla_protocol::RealmInfo, u64),
    /// A new login supersedes the logon, as the glue screen's login starts the next logon whatever
    /// link the last one left.
    Login(LoginRequest),
    /// The login manager's cancel: the realmd link closes and the thread parks for credentials.
    Close,
    /// The app dropped a channel end.
    Exit,
}

/// How one world attempt ended.
pub enum WorldEnd {
    /// The cycle is over.
    Cycle(Cycle),
    /// It failed before the roster, reported, or was cancelled, or Change Realm left the session at
    /// character select: the logon park resumes with the realmd link as it stands, as the
    /// reference's state-2 failure arm and the realm connect's disconnect drop only the world
    /// socket. Closed since a world entry, it is dialled again by the next query ([`query`]).
    Failed,
    /// A new login superseded the session at character select.
    Login(LoginRequest),
}

/// Publish a realm list: a fresh one, or with `failed` the last one held, after a query that got
/// no answer (`REALM_LIST_FAILED`). False once the app is gone.
pub fn publish(
    events_tx: &Sender<SessionEvent>,
    realms: &[benilla_protocol::RealmInfo],
    failed: bool,
) -> bool {
    events_tx
        .send(SessionEvent::RealmList {
            realms: realms.to_vec(),
            failed,
        })
        .is_ok()
}

/// A realm list query on the realmd link, `RequestRealmList`'s (`0x5ab840`) and the connect's own,
/// then the answer published. A request that fails for any reason (the link realmd closed, the 5 s
/// timeout, a reply that does not parse) dials realmd again and asks once more; vmangos closes
/// every link after `MaxSessionDuration`, 300 s by default, while a list may stand longer. False
/// once the app is gone.
///
/// Deviation: the reference re-dials only from `RequestRealmList`, and only when the link is down
/// (the login manager's `+5` clear), with the reconnect challenge (the logon's `+0xc`); the
/// connect's query sends only on a link in state 6 and otherwise nothing, leaving the screen on its
/// connecting dialog for good. Here both queries re-dial on any failure, with a full logon from the
/// cycle's credentials, because benilla's logon has no reconnect exchange and a connect that can
/// never complete is a dead end, not a behaviour; the new session key serves the next world dial as
/// the reconnect's would.
pub fn query(
    logon: &mut benilla_protocol::Logon,
    req: &LoginRequest,
    events_tx: &Sender<SessionEvent>,
) -> bool {
    let mut ok = logon.refresh_realms(REALM_REFRESH_TIMEOUT);
    if !ok {
        match benilla_protocol::logon_locale(
            &req.host,
            &req.user,
            &req.pass,
            benilla_formats::client_locale().code,
        ) {
            Ok(fresh) => {
                *logon = fresh;
                ok = true;
            }
            Err(e) => bevy::log::warn!("net: realm list re-dial failed: {e:#}"),
        }
    }
    publish(events_tx, &logon.realms, !ok)
}

/// The pre-logon park: waits for credentials. With no realmd link, a realm list query fails at
/// once and a dial or a close has nothing to act on. `None` once the app is gone.
pub fn login_park(parks: &Parks, events_tx: &Sender<SessionEvent>) -> Option<LoginRequest> {
    bevy::log::info!("net: parked at the login screen — waiting for credentials");
    let Parks {
        login_rx, park_rx, ..
    } = parks;
    loop {
        // No `break` or `continue` inside the `select!` arms: the macro expands into a loop of its
        // own, which they would bind to.
        let answer = crossbeam_channel::select! {
            recv(login_rx) -> req => Some(req.ok()),
            recv(park_rx) -> msg => match msg {
                Err(_) => Some(None),
                Ok(ParkRequest::Realm(RealmRequest::Refresh)) => {
                    (!publish(events_tx, &[], true)).then_some(None)
                }
                Ok(_) => None,
            },
        };
        if let Some(req) = answer {
            return req;
        }
    }
}

/// The logon park: the realmd link is up, or closed since a world entry, and the list published.
/// Waits for the app's realm, answering list queries on the link (`RequestRealmList`, `0x5ab840`);
/// a new login supersedes it and a close ends it.
pub fn logon_park(
    logon: &mut benilla_protocol::Logon,
    req: &LoginRequest,
    parks: &Parks,
    events_tx: &Sender<SessionEvent>,
) -> LogonAnswer {
    bevy::log::info!(
        "net: parked at the realm list — {} realm(s) published",
        logon.realms.len()
    );
    let Parks {
        login_rx, park_rx, ..
    } = parks;
    loop {
        let answer = crossbeam_channel::select! {
            recv(park_rx) -> msg => match msg {
                Err(_) => Some(LogonAnswer::Exit),
                Ok(ParkRequest::Realm(RealmRequest::Refresh)) => {
                    (!query(logon, req, events_tx)).then_some(LogonAnswer::Exit)
                }
                Ok(ParkRequest::Realm(RealmRequest::Enter { realm, generation })) => {
                    Some(LogonAnswer::Enter(realm, generation))
                }
                Ok(ParkRequest::Realm(RealmRequest::Close)) => Some(LogonAnswer::Close),
                // No world session here to leave, and no character screen to ask.
                Ok(ParkRequest::Realm(RealmRequest::Leave) | ParkRequest::Char(_)) => None,
            },
            recv(login_rx) -> msg => Some(msg.map_or(LogonAnswer::Exit, LogonAnswer::Login)),
        };
        if let Some(answer) = answer {
            return answer;
        }
    }
}

/// The packets a glue-time read kept ([`benilla_protocol::world::WorldSession::take_glue_events`]),
/// on to the app in arrival order; `false` once the app is gone.
pub fn forward_glue(session: &mut WorldSession, events_tx: &Sender<SessionEvent>) -> bool {
    session
        .take_glue_events()
        .into_iter()
        .all(|ev| events_tx.send(ev).is_ok())
}

/// How the world stream ended, short of a socket failure.
pub enum StreamEnd {
    /// The app dropped a channel end.
    Exit,
    /// `SMSG_LOGOUT_COMPLETE` or `SMSG_CHARACTER_LOGIN_FAILED`, already announced: the world session
    /// is over and the link goes back to character select. The reason names which.
    Back(&'static str),
}

/// The world stream: every packet off the socket into [`SessionEvent`]s until a logout or a refused
/// character login ends the world session, the socket fails or the app exits.
pub fn stream(
    reader: &mut WorldReader,
    park_rx: &Receiver<ParkRequest>,
    events_tx: &Sender<SessionEvent>,
    ping_clock: &Mutex<PingClock>,
    tails_announced: &mut std::collections::HashSet<u16>,
) -> Result<StreamEnd> {
    // `poll` skips packets it cannot parse; a long run of skips means the stream desynced.
    let (mut skip_run, mut skip_logged) = (0u32, 0u32);
    loop {
        let polled = reader.poll()?;
        note_inbound(); // parsed or not, the census counts liveness
        match polled {
            Poll::Events {
                opcode,
                events,
                tail,
            } => {
                skip_run = 0;
                // A body is length-framed, so a decoder shorter than the server's layout succeeds
                // silently; report it once per opcode, and never skip the packet.
                if tail > 0 && tails_announced.insert(opcode) {
                    bevy::log::info!(
                        "net: opcode {} ({opcode:#06x}) left {tail} trailing byte(s) after \
                         decode (first occurrence; announced once per opcode)",
                        benilla_protocol::messages::opcode_name(opcode).unwrap_or("?"),
                    );
                }
                // Every inbound opcode by name (tag `in`), including one that parsed into no
                // event.
                if benilla_assets::trace::enabled() {
                    benilla_assets::trace::line(
                        "in",
                        &format!(
                            "{opcode:#06x} {} ev={}",
                            benilla_protocol::messages::opcode_name(opcode).unwrap_or("?"),
                            events.len()
                        ),
                    );
                }
                for ev in events {
                    super::wire_audit::inbound(&ev);
                    // The pong bypass: the reference's receive path hands `SMSG_PONG` to its pong
                    // handler inline, not onto the game thread's queue, so it is timed and consumed
                    // here.
                    if let SessionEvent::Pong { sequence } = ev {
                        if let Some(rtt) = ping_clock.lock_recover().record_pong(sequence) {
                            bevy::log::debug!("net: pong seq={sequence} rtt={rtt}ms");
                        }
                        continue;
                    }
                    // A logout or a refused login ends the world session after the app hears it,
                    // so the screen has the reason before the teardown.
                    let back = match ev {
                        SessionEvent::LoggedOut => Some("logged out"),
                        SessionEvent::CharacterLoginFailed { .. } => {
                            Some("character login refused")
                        }
                        _ => None,
                    };
                    // An ask queued in the world must not answer the park this returns to: a
                    // logout must land on the list, not bounce back in off a stale pick. Dropped
                    // before the app hears of the return, so every ask it makes after is served.
                    if back.is_some() {
                        while park_rx.try_recv().is_ok() {}
                    }
                    // Receiver dropped: the app exited.
                    if events_tx.send(ev).is_err() {
                        return Ok(StreamEnd::Exit);
                    }
                    if let Some(reason) = back {
                        return Ok(StreamEnd::Back(reason));
                    }
                }
            }
            Poll::Skipped { opcode, reason } => {
                skip_run += 1;
                // Every skip, uncapped, into the trace (tag `skip`): otherwise a packet that
                // failed to parse looks like one that never arrived.
                if benilla_assets::trace::enabled() {
                    benilla_assets::trace::line("skip", &format!("opcode={opcode:#06x} {reason}"));
                }
                // Capped, but enough for a post-teleport burst of unparseable object updates.
                if skip_logged < 40 {
                    bevy::log::warn!("net: skipping unparseable packet — {reason}");
                    skip_logged += 1;
                }
                // A parse error feeds the dropped-packet tally like an unknown opcode.
                if events_tx
                    .send(SessionEvent::PacketDropped {
                        opcode,
                        unparseable: true,
                    })
                    .is_err()
                {
                    return Ok(StreamEnd::Exit);
                }
                if skip_run > 1024 {
                    return Err(anyhow!("world stream desynced after 1024 skipped packets"));
                }
            }
        }
    }
}

/// Takes the world writer back from the write thread, the world session over and the link kept.
/// `None` once the write thread is gone (app exit).
pub fn reclaim(writer_tx: &Sender<WriterSwap>) -> Result<Option<WorldWriter>> {
    let (reply, returned) = crossbeam_channel::bounded(1);
    if writer_tx.send(WriterSwap::Reclaim(reply)).is_err() {
        return Ok(None);
    }
    match returned.recv() {
        // The install went ahead of this on the same channel, so the writer is there to return.
        Ok(None) => Err(anyhow!("the write thread held no world writer to return")),
        Ok(writer) => Ok(writer),
        // Gone before the app's leave, as at an Exit Game.
        Err(_) => Ok(None),
    }
}

/// `WOW_REFUSE_LOGIN=1` makes the server refuse the run's first character login, which cannot be
/// staged by hand. Only the wire guid changes, to one vmangos's `!packet.guid.IsPlayer()` guard
/// refuses; the app still sees the real character. Once only, so the run reaches the recovery
/// instead of looping on the `WOW_CHAR` fast path.
pub fn refuse_once(guid: u64) -> u64 {
    /// `HIGHGUID_UNIT | 1`: no player's guid. Shared with `benilla-protocol`'s
    /// `login_refusal_probe`.
    const NOT_A_PLAYER: u64 = 0xF130_0000_0000_0001;
    static ARMED: std::sync::OnceLock<AtomicU64> = std::sync::OnceLock::new();
    let armed = ARMED
        .get_or_init(|| AtomicU64::new(u64::from(std::env::var_os("WOW_REFUSE_LOGIN").is_some())));
    if armed.swap(0, Ordering::SeqCst) == 1 {
        bevy::log::warn!("net: WOW_REFUSE_LOGIN — sending this pick with a non-player guid");
        NOT_A_PLAYER
    } else {
        guid
    }
}

/// The two halves of a writer's return: the read thread's ask and the app's leave.
#[derive(Default)]
struct HandBack {
    asked: Option<Sender<Option<WorldWriter>>>,
    left: bool,
}

impl HandBack {
    /// Sends the writer back once both are in.
    fn settle(&mut self, writer: &mut Option<WorldWriter>) {
        if !self.left {
            return;
        }
        if let Some(reply) = self.asked.take() {
            self.left = false;
            let _ = reply.send(writer.take());
        }
    }
}

/// One [`WriterSwap`] applied to the write thread's writer, its warning count and its keepalive.
fn apply_swap(
    swap: WriterSwap,
    writer: &mut Option<WorldWriter>,
    hand_back: &mut HandBack,
    warned: &mut u32,
    ping_tick: &mut Receiver<Instant>,
    ping_clock: &Mutex<PingClock>,
) {
    match swap {
        WriterSwap::Install {
            writer: w,
            fresh_link,
        } => {
            *writer = Some(w);
            *hand_back = HandBack::default();
            *warned = 0;
            // Sequence 1 is the new socket's first ping, so an old socket's pong cannot match.
            if fresh_link {
                ping_clock.lock_recover().clear();
            }
            // The first keepalive is a full interval after connect.
            *ping_tick = crossbeam_channel::after(PING_INTERVAL);
        }
        WriterSwap::Reclaim(reply) => {
            *ping_tick = crossbeam_channel::never();
            hand_back.asked = Some(reply);
            hand_back.settle(writer);
        }
    }
}

/// The write thread: app commands, writer swaps and the [`PING_INTERVAL`] keepalive. With no live
/// writer, commands drop with a capped warning. Ends when the app drops every command sender.
pub fn writer_loop(
    cmd_rx: &Receiver<ClientCommand>,
    mut writer_rx: Receiver<WriterSwap>,
    ping_clock: &Mutex<PingClock>,
    park: Option<&Sender<ParkRequest>>,
) {
    let mut writer: Option<WorldWriter> = None;
    let mut hand_back = HandBack::default();
    let mut warned = 0u32;
    // Armed at connect and re-armed by each send, never free-running: the reference pings when
    // `now - lastSent - 30000 >= 0`, with `lastSent` stamped at connect.
    let mut ping_tick = crossbeam_channel::never();
    loop {
        crossbeam_channel::select! {
            recv(writer_rx) -> w => match w {
                Ok(swap) => apply_swap(
                    swap,
                    &mut writer,
                    &mut hand_back,
                    &mut warned,
                    &mut ping_tick,
                    ping_clock,
                ),
                // The read thread ended (app exit). A disconnected receiver is always ready and
                // would spin the select, so stop selecting it.
                Err(_) => writer_rx = crossbeam_channel::never(),
            },
            recv(ping_tick) -> _ => {
                // Sent only with a live writer; the parked character-select socket goes without.
                // Disarmed unless a send is attempted, so a dead connection stops pinging.
                ping_tick = crossbeam_channel::never();
                if let Some(w) = writer.as_mut() {
                    // Re-armed from the send, as the reference measures it; a failed write counts.
                    ping_tick = crossbeam_channel::after(PING_INTERVAL);
                    let (sequence, last_rtt) = {
                        let mut c = ping_clock.lock_recover();
                        c.sequence += 1;
                        c.sent_at = Some(Instant::now());
                        // `lastRtt` is the latest sample, not the mean (`ring[write-1]`).
                        // Deviation: the reference's guard sends 0 whenever the write index is 0,
                        // one ping in sixteen; we send 0 only before the first pong, because the
                        // rest is an artefact of its index arithmetic that only the server stores.
                        (c.sequence, c.last_rtt_ms.unwrap_or(0))
                    };
                    if let Err(e) = w.ping(sequence, last_rtt) {
                        if warned < SEND_WARN_CAP {
                            bevy::log::warn!("net: ping send failed: {e:#}");
                            warned += 1;
                        }
                    }
                }
            },
            recv(cmd_rx) -> cmd => {
                let Ok(cmd) = cmd else { return }; // all app senders dropped → app exit
                // The read thread installs a writer before it announces the entry, so a command
                // the app sends on that announcement finds it here even when this wake-up took
                // the command first, whether no writer is held or a lost link's dead one is.
                while let Ok(swap) = writer_rx.try_recv() {
                    apply_swap(
                        swap,
                        &mut writer,
                        &mut hand_back,
                        &mut warned,
                        &mut ping_tick,
                        ping_clock,
                    );
                }
                if matches!(cmd, ClientCommand::LeftWorld) {
                    hand_back.left = true;
                    hand_back.settle(&mut writer);
                    continue;
                }
                let Some(w) = writer.as_mut() else {
                    // No world writer: account data and the barrier go to the parked session,
                    // which reads them once the read thread reaches its park.
                    let cmd = match (cmd, park) {
                        (ClientCommand::AccountData(wire), Some(park)) => {
                            let _ = park.send(ParkRequest::Char(CharRequest::AccountData(wire)));
                            continue;
                        }
                        (ClientCommand::Flush(done), Some(park)) => {
                            let _ = park.send(ParkRequest::Char(CharRequest::Flush(done)));
                            continue;
                        }
                        (cmd, _) => cmd,
                    };
                    // Any other command is dropped, and both lines name it.
                    if benilla_assets::trace::enabled() {
                        benilla_assets::trace::line(
                            "wire",
                            &format!("DROPPED — no live session: {cmd:?}"),
                        );
                    }
                    if warned < SEND_WARN_CAP {
                        bevy::log::warn!("net: dropping command — not connected: {cmd:?}");
                        warned += 1;
                    }
                    continue;
                };
                super::wire_audit::outbound(&cmd, w.mover());
                let result = match cmd {
                    ClientCommand::Move {
                        kind,
                        flags,
                        flags2,
                        pos,
                        orientation,
                        pitch,
                        fall_time,
                        jump,
                        transport,
                        time,
                    } => w.send_movement(
                        kind.opcode(),
                        match kind {
                            super::MoveKind::ChangeSeats { vehicle, seat } => Some((vehicle, seat)),
                            _ => None,
                        },
                        flags,
                        flags2,
                        pos,
                        orientation,
                        pitch,
                        fall_time,
                        jump,
                        transport,
                        time,
                    ),
                    ClientCommand::MoveSplineDone {
                        flags,
                        flags2,
                        pos,
                        orientation,
                        pitch,
                        fall_time,
                        jump,
                        transport,
                        spline_id,
                    } => w.move_spline_done(
                        flags,
                        flags2,
                        pos,
                        orientation,
                        pitch,
                        fall_time,
                        jump,
                        transport,
                        spline_id,
                    ),
                    ClientCommand::MoveTimeSkipped { guid, lag_ms } => {
                        w.move_time_skipped(guid, lag_ms)
                    }
                    ClientCommand::TimeSyncResp { counter, client_ms } => {
                        w.time_sync_resp(counter, client_ms)
                    }
                    ClientCommand::WardenReplies => w.warden_replies(),
                    ClientCommand::ForceSpeedAck {
                        kind,
                        guid,
                        counter,
                        speed,
                        flags,
                        flags2,
                        pos,
                        orientation,
                        pitch,
                        fall_time,
                        jump,
                        transport,
                    } => w.force_speed_change_ack(
                        kind,
                        guid,
                        counter,
                        speed,
                        flags,
                        flags2,
                        pos,
                        orientation,
                        pitch,
                        fall_time,
                        jump,
                        transport,
                    ),
                    ClientCommand::Vehicle(v) => match v {
                        super::VehicleCommand::Empty(opcode) => w.request_vehicle(opcode),
                        super::VehicleCommand::Pitch {
                            opcode,
                            mover,
                            flags,
                            flags2,
                            pos,
                            orientation,
                            pitch,
                        } => w.move_pitch(opcode, mover, flags, flags2, pos, orientation, pitch),
                        super::VehicleCommand::SwitchSeat { vehicle, seat } => {
                            w.request_vehicle_switch_seat(vehicle, seat)
                        }
                        super::VehicleCommand::ByGuid { opcode, guid } => {
                            w.vehicle_guid(opcode, guid)
                        }
                        super::VehicleCommand::ProjectileHit {
                            caster,
                            spell,
                            cast_id,
                            at,
                        } => w.update_projectile_position(caster, spell, cast_id, at),
                    },
                    ClientCommand::SetActiveMover { guid } => w.set_active_mover(guid),
                    ClientCommand::NotActiveMover {
                        guid,
                        flags,
                        flags2,
                        pos,
                        orientation,
                        pitch,
                        fall_time,
                        jump,
                        transport,
                    } => w.move_not_active_mover(
                        guid,
                        flags,
                        flags2,
                        pos,
                        orientation,
                        pitch,
                        fall_time,
                        jump,
                        transport,
                    ),
                    ClientCommand::FarSight { engage } => w.far_sight(engage),
                    ClientCommand::ZoneReport { zone_id } => w.zone_update(zone_id),
                    ClientCommand::TeleportAck { guid, counter } => w.teleport_ack(guid, counter),
                    ClientCommand::WorldportAck => w.worldport_ack(),
                    ClientCommand::SetSelection { guid } => w.set_selection(guid),
                    ClientCommand::GetMirrorImageData { guid } => w.get_mirror_image_data(guid),
                    ClientCommand::CancelAutoRepeat => w.cancel_auto_repeat(),
                    ClientCommand::CancelCast { spell_id, count } => w.cancel_cast(count, spell_id),
                    ClientCommand::CancelChannelling { spell_id } => w.cancel_channelling(spell_id),
                    ClientCommand::Chat {
                        kind,
                        target,
                        text,
                        language,
                    } => match kind.chat_type() {
                        Some(chat_type) => {
                            w.send_message_chat(chat_type, language, target.as_deref(), &text)
                        }
                        None => {
                            bevy::log::warn!(
                                "net: {kind:?} chat has no wire type on this client; not sent"
                            );
                            Ok(())
                        }
                    },
                    // The distribution is an enum, so its map to a chat type is total.
                    ClientCommand::AddonMessage {
                        distribution,
                        target,
                        text,
                    } => w.send_addon_message(
                        super::addon_wire_chat_type(distribution),
                        target.as_deref(),
                        &text,
                    ),
                    ClientCommand::JoinChannel {
                        name,
                        password,
                        channel_id,
                        auto_joined,
                        voice,
                    } => w.join_channel(&name, &password, channel_id, auto_joined, voice),
                    ClientCommand::LeaveChannel { name, channel_id } => {
                        w.leave_channel(&name, channel_id)
                    }
                    ClientCommand::ChannelList { name } => w.channel_list(&name),
                    ClientCommand::SetChannelWatch { name } => w.set_channel_watch(&name),
                    ClientCommand::ClearChannelWatch => w.clear_channel_watch(),
                    ClientCommand::ChannelDisplayList { name } => w.channel_display_list(&name),
                    ClientCommand::RandomRoll { min, max } => w.random_roll(min, max),
                    ClientCommand::ChannelOwner { name } => w.channel_owner(&name),
                    ClientCommand::ChannelSetOwner { name, player } => {
                        w.channel_set_owner(&name, &player)
                    }
                    ClientCommand::ChannelPassword { name, password } => {
                        w.channel_password(&name, &password)
                    }
                    ClientCommand::ChannelModerator { name, player } => {
                        w.channel_moderator(&name, &player)
                    }
                    ClientCommand::ChannelUnmoderator { name, player } => {
                        w.channel_unmoderator(&name, &player)
                    }
                    ClientCommand::ChannelMute { name, player } => w.channel_mute(&name, &player),
                    ClientCommand::ChannelUnmute { name, player } => {
                        w.channel_unmute(&name, &player)
                    }
                    ClientCommand::ChannelInvite { name, player } => {
                        w.channel_invite(&name, &player)
                    }
                    ClientCommand::ChannelKick { name, player } => w.channel_kick(&name, &player),
                    ClientCommand::ChannelBan { name, player } => w.channel_ban(&name, &player),
                    ClientCommand::ChannelUnban { name, player } => {
                        w.channel_unban(&name, &player)
                    }
                    ClientCommand::ChannelAnnouncements { name } => w.channel_announcements(&name),
                    ClientCommand::ChannelModerate { name } => w.channel_moderate(&name),
                    ClientCommand::PlayedTime { show } => w.played_time(show),
                    ClientCommand::SocketGems { item, gems } => w.socket_gems(item, gems),
                    ClientCommand::ItemRefundInfo { item } => w.item_refund_info(item),
                    ClientCommand::ItemRefund { item } => w.item_refund(item),
                    ClientCommand::ReadItem { bag, slot } => w.read_item(bag, slot),
                    ClientCommand::ItemNameQuery { entry } => w.item_name_query(entry),
                    // Taken above: it is for this thread, not the wire.
                    ClientCommand::LeftWorld => Ok(()),
                    // Commands are written in order, so everything before it is out.
                    ClientCommand::Flush(done) => {
                        let _ = done.send(());
                        Ok(())
                    }
                    ClientCommand::AccountData(crate::account_data::store::Wire::Request { slot }) => {
                        w.request_account_data(slot)
                    }
                    ClientCommand::AccountData(crate::account_data::store::Wire::Upload {
                        slot,
                        time,
                        bytes,
                    }) => {
                        bevy::log::info!(
                            "net: account data slot {slot} up ({} bytes, time {time})",
                            bytes.len()
                        );
                        w.update_account_data(slot, time, &bytes)
                    }
                    ClientCommand::NameQuery { guid } => w.name_query(guid),
                    ClientCommand::CreatureQuery { entry, guid } => w.creature_query(entry, guid),
                    ClientCommand::PetNameQuery { pet_number, guid } => {
                        w.pet_name_query(pet_number, guid)
                    }
                    ClientCommand::ItemQuery { entry, guid } => w.item_query(entry, guid),
                    ClientCommand::UseItem {
                        count,
                        bag_index,
                        slot,
                        spell_id,
                        item_guid,
                        target,
                    } => w.use_item(count, bag_index, slot, spell_id, item_guid, target),
                    ClientCommand::OpenItem { bag_index, slot } => w.open_item(bag_index, slot),
                    ClientCommand::WrapItem {
                        gift_bag,
                        gift_slot,
                        item_bag,
                        item_slot,
                    } => w.wrap_item(gift_bag, gift_slot, item_bag, item_slot),
                    ClientCommand::AutoEquipItem { bag_index, slot } => {
                        w.auto_equip_item(bag_index, slot)
                    }
                    ClientCommand::SetAmmo { entry } => w.set_ammo(entry),
                    ClientCommand::SwapInvItem { src_slot, dst_slot } => {
                        w.swap_inv_item(src_slot, dst_slot)
                    }
                    ClientCommand::SwapItem {
                        dst_bag,
                        dst_slot,
                        src_bag,
                        src_slot,
                    } => w.swap_item(dst_bag, dst_slot, src_bag, src_slot),
                    ClientCommand::AutoStoreBagItem {
                        src_bag,
                        src_slot,
                        dst_bag,
                    } => w.auto_store_bag_item(src_bag, src_slot, dst_bag),
                    ClientCommand::SplitItem {
                        src_bag,
                        src_slot,
                        dst_bag,
                        dst_slot,
                        count,
                    } => w.split_item(src_bag, src_slot, dst_bag, dst_slot, count),
                    ClientCommand::DestroyItem {
                        bag_index,
                        slot,
                        count,
                    } => w.destroy_item(bag_index, slot, count),
                    ClientCommand::CastSpell {
                        count,
                        spell_id,
                        target,
                    } => w.cast_spell(count, spell_id, target),
                    ClientCommand::CastSpellCorpse {
                        count,
                        spell_id,
                        target,
                        corpse_guid,
                    } => w.cast_spell_corpse(count, spell_id, target, corpse_guid),
                    ClientCommand::CastSpellAtDest {
                        count,
                        spell_id,
                        dest,
                    } => w.cast_spell_at_dest(count, spell_id, dest),
                    ClientCommand::CastSpellAtSource {
                        count,
                        spell_id,
                        src,
                    } => w.cast_spell_at_source(count, spell_id, src),
                    ClientCommand::CancelAura { spell_id } => w.cancel_aura(spell_id),
                    ClientCommand::CancelMountAura => w.cancel_mount_aura(),
                    ClientCommand::DismissCritter { guid } => w.dismiss_critter(guid),
                    ClientCommand::SetActionButton { button, packed } => {
                        w.set_action_button(button, packed)
                    }
                    ClientCommand::TotemDestroyed { slot } => w.totem_destroyed(slot),
                    ClientCommand::SetActionBarToggles { toggles } => {
                        w.set_actionbar_toggles(toggles)
                    }
                    ClientCommand::PetAction {
                        pet_guid,
                        packed,
                        target_guid,
                    } => w.pet_action(pet_guid, packed, target_guid),
                    ClientCommand::PetCastSpell {
                        count,
                        pet_guid,
                        spell_id,
                        target,
                    } => w.pet_cast_spell(count, pet_guid, spell_id, target),
                    ClientCommand::PetCastTrajectory {
                        count,
                        pet_guid,
                        spell_id,
                        shot,
                        flags,
                        flags2,
                        pos,
                        orientation,
                    } => w.pet_cast_trajectory(
                        count,
                        pet_guid,
                        spell_id,
                        &shot,
                        flags,
                        flags2,
                        pos,
                        orientation,
                    ),
                    ClientCommand::UpdateMissileTrajectory {
                        caster,
                        spell_id,
                        shot,
                        flags,
                        flags2,
                        pos,
                        orientation,
                    } => w.update_missile_trajectory(
                        caster,
                        spell_id,
                        &shot,
                        flags,
                        flags2,
                        pos,
                        orientation,
                    ),
                    ClientCommand::PetSetAction { pet_guid, entries } => {
                        w.pet_set_action(pet_guid, &entries)
                    }
                    ClientCommand::PetStopAttack { pet_guid } => w.pet_stop_attack(pet_guid),
                    ClientCommand::PetCancelAura { pet_guid, spell_id } => {
                        w.pet_cancel_aura(pet_guid, spell_id)
                    }
                    ClientCommand::PetSpellAutocast {
                        pet_guid,
                        spell_id,
                        enabled,
                    } => w.pet_spell_autocast(pet_guid, spell_id, enabled),
                    ClientCommand::PetAbandon { pet_guid } => w.pet_abandon(pet_guid),
                    ClientCommand::PetRename { pet_guid, name } => w.pet_rename(pet_guid, &name),
                    ClientCommand::RequestPetInfo => w.request_pet_info(),
                    ClientCommand::AttackSwing { guid } => w.attack_swing(guid),
                    ClientCommand::AttackStop => w.attack_stop(),
                    ClientCommand::SetSheathed { state } => w.set_sheathed(state),
                    ClientCommand::StandStateChange { state } => w.stand_state_change(state),
                    ClientCommand::MountSpecial => w.mount_special(),
                    ClientCommand::Emote { emote_id } => w.emote(emote_id),
                    ClientCommand::TextEmote {
                        text_id,
                        file_index,
                        target,
                    } => w.text_emote(text_id, file_index, target),
                    ClientCommand::GossipHello { guid } => w.gossip_hello(guid),
                    ClientCommand::GossipSelectOption {
                        guid,
                        menu_id,
                        option,
                        code,
                    } => w.gossip_select_option(guid, menu_id, option, code.as_deref()),
                    ClientCommand::NpcTextQuery { text_id, guid } => w.npc_text_query(text_id, guid),
                    ClientCommand::ListInventory { guid } => w.list_inventory(guid),
                    ClientCommand::BuyItem {
                        vendor,
                        entry,
                        slot,
                        count,
                    } => w.buy_item(vendor, entry, slot, count),
                    ClientCommand::BuyItemInSlot {
                        vendor,
                        entry,
                        slot,
                        bag_guid,
                        bag_slot,
                        count,
                    } => w.buy_item_in_slot(vendor, entry, slot, bag_guid, bag_slot, count),
                    ClientCommand::SellItem {
                        vendor,
                        item_guid,
                        count,
                    } => w.sell_item(vendor, item_guid, count),
                    ClientCommand::BuybackItem { vendor, slot } => w.buyback_item(vendor, slot),
                    ClientCommand::RepairItem {
                        vendor,
                        item_guid,
                        guild_bank,
                    } => w.repair_item(vendor, item_guid, guild_bank),
                    ClientCommand::GmTicketCreate {
                        map,
                        pos,
                        text,
                        need_response,
                        more_help,
                    } => w.gm_ticket_create(map, pos, &text, need_response, more_help),
                    ClientCommand::GmTicketUpdate { text } => w.gm_ticket_updatetext(&text),
                    ClientCommand::GmResponseResolve => w.gm_response_resolve(),
                    ClientCommand::GmTicketGet => w.gm_ticket_get(),
                    ClientCommand::GmTicketDelete => w.gm_ticket_delete(),
                    ClientCommand::GmTicketSystemStatus => w.gm_ticket_system_status(),
                    ClientCommand::GmReportLag { kind, map, pos } => {
                        w.gm_report_lag(kind, map, pos)
                    }
                    ClientCommand::GmSurveySubmit {
                        survey,
                        answers,
                        comment,
                    } => w.gm_survey_submit(survey, &answers, &comment),
                    ClientCommand::BinderActivate { binder } => w.binder_activate(binder),
                    ClientCommand::SummonResponse { summoner, agree } => {
                        w.summon_response(summoner, agree)
                    }
                    ClientCommand::TalentWipeConfirm { trainer } => w.talent_wipe_confirm(trainer),
                    ClientCommand::ForceLogout => w.player_logout(),
                    ClientCommand::AreaSpiritHealerQueue { healer } => {
                        w.area_spirit_healer_queue(healer)
                    }
                    ClientCommand::AreaSpiritHealerQuery { healer } => {
                        w.area_spirit_healer_query(healer)
                    }
                    ClientCommand::BattlefieldPort { queue, accept } => {
                        w.battlefield_port(queue, accept)
                    }
                    ClientCommand::RequestBattlefieldScoreData => {
                        w.request_battlefield_score_data()
                    }
                    ClientCommand::LeaveBattlefield { queue } => w.leave_battlefield(queue),
                    ClientCommand::HearthAndResurrect => w.hearth_and_resurrect(),
                    ClientCommand::BattlefieldMgr(r) => {
                        use benilla_ui::script::BattlefieldMgrRequest as R;
                        match r {
                            R::EntryInviteResponse { queue_id, accept } => {
                                w.bf_mgr_entry_invite_response(queue_id as u32, accept)
                            }
                            R::QueueInviteResponse { queue_id, accept } => {
                                w.bf_mgr_queue_invite_response(queue_id as u32, accept)
                            }
                            R::QueueRequest { queue_id } => w.bf_mgr_queue_request(queue_id as u32),
                            R::ExitRequest { queue_id } => w.bf_mgr_exit_request(queue_id as u32),
                        }
                    }
                    ClientCommand::ArenaTeam(c) => {
                        use crate::net::ArenaTeamCommand as A;
                        match c {
                            A::Query { team_id } => w.arena_team_query(team_id),
                            A::Roster { team_id } => w.arena_team_roster(team_id),
                            A::Invite { team_id, name } => w.arena_team_invite(team_id, &name),
                            A::Remove { team_id, name } => w.arena_team_remove(team_id, &name),
                            A::Leader { team_id, name } => w.arena_team_leader(team_id, &name),
                            A::Leave { team_id } => w.arena_team_leave(team_id),
                            A::Disband { team_id } => w.arena_team_disband(team_id),
                            A::Accept => w.arena_team_accept(),
                            A::Decline => w.arena_team_decline(),
                        }
                    }
                    ClientCommand::Lfg(request) => lfg_send(w, request),
                    ClientCommand::Calendar(command) => w.calendar(&command),
                    ClientCommand::TutorialFlag { id } => w.tutorial_flag(id),
                    ClientCommand::TutorialClear => w.tutorial_clear(),
                    ClientCommand::TutorialReset => w.tutorial_reset(),
                    ClientCommand::BattlefieldList {
                        bg_type,
                        xp_disabled,
                    } => w.battlefield_list(bg_type, xp_disabled),
                    ClientCommand::RequestBattlefieldPositions => {
                        w.request_battlefield_positions()
                    }
                    ClientCommand::TabardVendorActivate { npc } => w.tabard_vendor_activate(npc),
                    ClientCommand::SaveGuildEmblem { vendor, design } => {
                        w.save_guild_emblem(vendor, design)
                    }
                    ClientCommand::AlterAppearance { styles } => w.alter_appearance(styles),
                    ClientCommand::BattlemasterHello { npc } => w.battlemaster_hello(npc),
                    ClientCommand::BattlemasterJoin {
                        battlemaster,
                        bg_type,
                        instance_id,
                        as_group,
                    } => w.battlemaster_join(battlemaster, bg_type, instance_id, as_group),
                    ClientCommand::BattlemasterJoinArena {
                        battlemaster,
                        slot,
                        as_group,
                        rated,
                    } => w.battlemaster_join_arena(battlemaster, slot, as_group, rated),
                    ClientCommand::BattlefieldStatusRequest => w.battlefield_status(),
                    ClientCommand::BankerActivate { guid } => w.banker_activate(guid),
                    ClientCommand::SpellClick { guid } => w.spell_click(guid),
                    ClientCommand::BuyBankSlot { guid } => w.buy_bank_slot(guid),
                    ClientCommand::AutoBankItem { bag, slot } => w.autobank_item(bag, slot),
                    ClientCommand::AutoStoreBankItem { bag, slot } => {
                        w.autostore_bank_item(bag, slot)
                    }
                    ClientCommand::TrainerList { trainer } => w.trainer_list(trainer),
                    ClientCommand::TrainerBuySpell { trainer, spell_id } => {
                        w.trainer_buy_spell(trainer, spell_id)
                    }
                    ClientCommand::ListStabledPets { npc } => w.list_stabled_pets(npc),
                    ClientCommand::StablePet { npc } => w.stable_pet(npc),
                    ClientCommand::UnstablePet { npc, pet_number } => {
                        w.unstable_pet(npc, pet_number)
                    }
                    ClientCommand::StableSwapPet { npc, pet_number } => {
                        w.stable_swap_pet(npc, pet_number)
                    }
                    ClientCommand::BuyStableSlot { npc } => w.buy_stable_slot(npc),
                    ClientCommand::LearnTalent { talent_id, rank } => {
                        w.learn_talent(talent_id, rank)
                    }
                    ClientCommand::RemoveGlyph { socket } => w.remove_glyph(socket),
                    ClientCommand::SetTitle { mask_id } => w.set_title(mask_id),
                    ClientCommand::EquipmentSetSave(set) => {
                        w.equipment_set_save(set.guid, set.id, &set.name, &set.icon, &set.items)
                    }
                    ClientCommand::EquipmentSetDelete { guid } => w.equipment_set_delete(guid),
                    ClientCommand::EquipmentSetUse { slots } => w.equipment_set_use(&slots),
                    ClientCommand::LearnPreviewTalents { talents } => {
                        w.learn_preview_talents(&talents)
                    }
                    ClientCommand::PetLearnTalent {
                        pet_guid,
                        talent_id,
                        rank,
                    } => w.pet_learn_talent(pet_guid, talent_id, rank),
                    ClientCommand::LearnPreviewTalentsPet { pet_guid, talents } => {
                        w.learn_preview_talents_pet(pet_guid, &talents)
                    }
                    ClientCommand::UnlearnSkill { skill_id } => w.unlearn_skill(skill_id),
                    ClientCommand::SetFactionAtWar {
                        rep_list_id,
                        at_war,
                    } => w.set_faction_at_war(rep_list_id, at_war),
                    ClientCommand::SetFactionInactive {
                        rep_list_id,
                        inactive,
                    } => w.set_faction_inactive(rep_list_id, inactive),
                    ClientCommand::SetWatchedFaction { rep_list_id } => {
                        w.set_watched_faction(rep_list_id)
                    }
                    ClientCommand::GameObjUse { guid } => w.gameobj_use(guid),
                    ClientCommand::AreaTrigger { trigger_id } => w.area_trigger(trigger_id),
                    ClientCommand::GameObjectQuery { entry, guid } => w.gameobject_query(entry, guid),
                    ClientCommand::PageTextQuery { page_id, guid } => {
                        w.page_text_query(page_id, guid)
                    }
                    ClientCommand::CastSpellGameObject {
                        count,
                        spell_id,
                        go_guid,
                    } => w.cast_spell_gameobject(count, spell_id, go_guid),
                    ClientCommand::CastSpellItem {
                        count,
                        spell_id,
                        item_guid,
                    } => w.cast_spell_item(count, spell_id, item_guid),
                    ClientCommand::CastSpellTradeItem { count, spell_id } => {
                        w.cast_spell_trade_item(count, spell_id)
                    }
                    ClientCommand::CastSpellGlyph { count, spell_id } => {
                        w.cast_spell_glyph(count, spell_id)
                    }
                    ClientCommand::LootMasterGive { guid, slot, target } => {
                        w.loot_master_give(guid, slot, target)
                    }
                    ClientCommand::Loot { guid } => w.loot(guid),
                    ClientCommand::AutostoreLootItem { slot } => w.autostore_loot_item(slot),
                    ClientCommand::LootMoney => w.loot_money(),
                    ClientCommand::LootRelease { guid } => w.loot_release(guid),
                    ClientCommand::LootRoll {
                        looted_target,
                        item_slot,
                        roll_type,
                    } => w.loot_roll(looted_target, item_slot, roll_type),
                    ClientCommand::QuestgiverQuery { npc, quest } => {
                        w.questgiver_query_quest(npc, quest)
                    }
                    ClientCommand::QuestgiverAccept {
                        npc,
                        quest,
                        start_cheat,
                    } => w.questgiver_accept_quest(npc, quest, start_cheat),
                    ClientCommand::QuestgiverComplete { npc, quest } => {
                        w.questgiver_complete_quest(npc, quest)
                    }
                    ClientCommand::QuestgiverRequestReward { npc, quest } => {
                        w.questgiver_request_reward(npc, quest)
                    }
                    ClientCommand::QuestgiverChooseReward { npc, quest, choice } => {
                        w.questgiver_choose_reward(npc, quest, choice)
                    }
                    ClientCommand::QuestQuery { quest } => w.quest_query(quest),
                    ClientCommand::QueryQuestsCompleted => w.query_quests_completed(),
                    ClientCommand::QuestgiverStatusMultipleQuery => {
                        w.questgiver_status_multiple_query()
                    }
                    ClientCommand::QuestPoiQuery { quests } => w.quest_poi_query(&quests),
                    ClientCommand::QuestgiverStatusQuery { npc } => w.questgiver_status_query(npc),
                    ClientCommand::QuestgiverHello { npc } => w.questgiver_hello(npc),
                    ClientCommand::QuestlogRemove { slot } => w.questlog_remove_quest(slot),
                    ClientCommand::PushQuestToParty { quest } => w.push_quest_to_party(quest),
                    ClientCommand::QuestConfirmAccept { quest } => w.quest_confirm_accept(quest),
                    ClientCommand::QuestPushResult { sharer, quest, msg } => {
                        w.quest_push_result(sharer, quest, msg)
                    }
                    ClientCommand::GetMailList { mailbox } => w.get_mail_list(mailbox),
                    ClientCommand::SendMail {
                        mailbox,
                        receiver,
                        subject,
                        body,
                        stationery,
                        package,
                        items,
                        money,
                        cod,
                    } => w.send_mail(
                        mailbox, &receiver, &subject, &body, stationery, package, &items, money,
                        cod,
                    ),
                    ClientCommand::MailTakeMoney { mailbox, mail_id } => {
                        w.mail_take_money(mailbox, mail_id)
                    }
                    ClientCommand::MailTakeItem {
                        mailbox,
                        mail_id,
                        item_guid_low,
                    } => w.mail_take_item(mailbox, mail_id, item_guid_low),
                    ClientCommand::MailMarkAsRead { mailbox, mail_id } => {
                        w.mail_mark_as_read(mailbox, mail_id)
                    }
                    ClientCommand::MailReturnToSender {
                        mailbox,
                        mail_id,
                        sender,
                    } => w.mail_return_to_sender(mailbox, mail_id, sender),
                    ClientCommand::SetTaxiBenchmarkMode { on } => w.set_taxi_benchmark_mode(on),
                    ClientCommand::SkillBuyRank { lines } => w.skill_buy_rank(&lines),
                    ClientCommand::SkillBuyStep { line } => w.skill_buy_step(line),
                    ClientCommand::CancelTempEnchantment { slot } => {
                        w.cancel_temp_enchantment(slot)
                    }
                    ClientCommand::AutoEquipItemSlot { item, slot } => {
                        w.auto_equip_item_slot(item, slot)
                    }
                    ClientCommand::GrantLevel { friend } => w.grant_level(friend),
                    ClientCommand::DeclineChannelInvite { name } => {
                        w.decline_channel_invite(&name)
                    }
                    ClientCommand::OptOutOfLoot { on } => w.opt_out_of_loot(on),
                    ClientCommand::ReportPvpAfk { guid } => w.report_pvp_afk(guid),
                    ClientCommand::ComplainChat {
                        sender,
                        sender_word,
                        chat_type,
                        zone_channel,
                        age_secs,
                        description,
                    } => w.complaint_chat(
                        sender,
                        sender_word,
                        chat_type,
                        zone_channel,
                        age_secs,
                        &description,
                    ),
                    ClientCommand::ComplainMail { sender, mail_id } => {
                        w.complaint_mail(sender, mail_id)
                    }
                    ClientCommand::MailDelete {
                        mailbox,
                        mail_id,
                        reason,
                    } => w.mail_delete(mailbox, mail_id, reason),
                    ClientCommand::MailCreateTextItem { mailbox, mail_id } => {
                        w.mail_create_text_item(mailbox, mail_id)
                    }
                    ClientCommand::ItemTextQuery { item_guid } => w.item_text_query(item_guid),
                    ClientCommand::QueryNextMailTime => w.query_next_mail_time(),
                    // The auction house: the auctioneer guid rides on every verb.
                    ClientCommand::AuctionHello { auctioneer } => w.auction_hello(auctioneer),
                    ClientCommand::AuctionListItems { auctioneer, query } => {
                        w.auction_list_items(auctioneer, &query)
                    }
                    ClientCommand::AuctionListOwnerItems {
                        auctioneer,
                        list_from,
                    } => w.auction_list_owner_items(auctioneer, list_from),
                    ClientCommand::AuctionListPendingSales { auctioneer } => {
                        w.auction_list_pending_sales(auctioneer)
                    }
                    ClientCommand::AuctionListBidderItems {
                        auctioneer,
                        list_from,
                        auction_ids,
                    } => w.auction_list_bidder_items(auctioneer, list_from, &auction_ids),
                    ClientCommand::AuctionSellItem {
                        auctioneer,
                        items,
                        bid,
                        buyout,
                        etime_minutes,
                    } => w.auction_sell_item(auctioneer, &items, bid, buyout, etime_minutes),
                    ClientCommand::AuctionPlaceBid {
                        auctioneer,
                        auction_id,
                        price,
                    } => w.auction_place_bid(auctioneer, auction_id, price),
                    ClientCommand::AuctionRemoveItem {
                        auctioneer,
                        auction_id,
                    } => w.auction_remove_item(auctioneer, auction_id),
                    ClientCommand::QueryTime => w.query_time(),
                    // No reply is awaited.
                    ClientCommand::Inspect { target } => w.inspect(target),
                    // Answered on the same opcode.
                    ClientCommand::InspectHonorStats { target } => w
                        .inspect_honor_stats(target)
                        .and_then(|()| w.inspect_arena_teams(target)),
                    ClientCommand::QueryInspectAchievements { target } => {
                        w.query_inspect_achievements(target)
                    }
                    ClientCommand::InitiateTrade { target } => w.initiate_trade(target),
                    ClientCommand::BeginTrade => w.begin_trade(),
                    ClientCommand::BusyTrade => w.busy_trade(),
                    ClientCommand::IgnoreTrade => w.ignore_trade(),
                    ClientCommand::AcceptTrade { their_state } => w.accept_trade(their_state),
                    ClientCommand::UnacceptTrade => w.unaccept_trade(),
                    ClientCommand::CancelTrade => w.cancel_trade(),
                    ClientCommand::SetTradeGold { copper } => w.set_trade_gold(copper),
                    ClientCommand::SetTradeItem {
                        trade_slot,
                        bag,
                        slot,
                    } => w.set_trade_item(trade_slot, bag, slot),
                    ClientCommand::ClearTradeItem { trade_slot } => w.clear_trade_item(trade_slot),
                    ClientCommand::Logout => w.logout_request(),
                    ClientCommand::LogoutCancel => w.logout_cancel(),
                    ClientCommand::OpeningCinematic => w.opening_cinematic(),
                    ClientCommand::CompleteMovie => w.complete_movie(),
                    ClientCommand::CompleteCinematic => w.complete_cinematic(),
                    ClientCommand::NextCinematicCamera => w.next_cinematic_camera(),
                    ClientCommand::MoveModeAck {
                        guid,
                        counter,
                        mode,
                        apply,
                        flags,
                        flags2,
                        pos,
                        orientation,
                        pitch,
                        fall_time,
                        jump,
                        transport,
                    } => w.move_mode_ack(
                        guid,
                        counter,
                        mode,
                        apply,
                        flags,
                        flags2,
                        (pos, orientation),
                        pitch,
                        fall_time,
                        jump,
                        transport,
                    ),
                    ClientCommand::CollisionHeightAck {
                        guid,
                        counter,
                        height,
                        flags,
                        flags2,
                        pos,
                        orientation,
                        pitch,
                        fall_time,
                        jump,
                        transport,
                    } => w.collision_height_ack(
                        guid,
                        counter,
                        height,
                        flags,
                        flags2,
                        (pos, orientation),
                        pitch,
                        fall_time,
                        jump,
                        transport,
                    ),
                    ClientCommand::KnockBackAck {
                        guid,
                        counter,
                        launch,
                        flags,
                        flags2,
                        pos,
                        orientation,
                        pitch,
                        transport,
                    } => w.knock_back_ack(
                        guid,
                        counter,
                        launch,
                        flags,
                        flags2,
                        (pos, orientation),
                        pitch,
                        transport,
                    ),
                    ClientCommand::RepopRequest { automatic } => w.repop_request(automatic),
                    ClientCommand::CorpseQuery => w.corpse_query(),
                    ClientCommand::UiTimeRequest => w.ui_time_request(),
                    ClientCommand::AcceptLevelGrant { granter } => w.accept_level_grant(granter),
                    ClientCommand::CorpseMapPositionQuery { transport } => {
                        w.corpse_map_position_query(transport)
                    }
                    ClientCommand::ReclaimCorpse { corpse } => w.reclaim_corpse(corpse),
                    ClientCommand::SelfRes => w.self_res(),
                    ClientCommand::SpiritHealerActivate { npc } => w.spirit_healer_activate(npc),
                    ClientCommand::ResurrectResponse { caster, accept } => {
                        w.resurrect_response(caster, accept)
                    }
                    ClientCommand::GroupInvite { name, flags } => w.group_invite(&name, flags),
                    ClientCommand::GroupAccept { roles } => w.group_accept(roles),
                    ClientCommand::GroupDecline => w.group_decline(),
                    ClientCommand::GroupUninvite { name } => w.group_uninvite(&name),
                    ClientCommand::GroupUninviteGuid { guid, reason } => {
                        w.group_uninvite_guid(guid, &reason)
                    }
                    ClientCommand::GroupSetLeader { guid } => w.group_set_leader(guid),
                    ClientCommand::GroupLeave => w.group_disband(),
                    ClientCommand::GroupRaidConvert => w.group_raid_convert(),
                    ClientCommand::RequestPartyMemberStats { guid } => {
                        w.request_party_member_stats(guid)
                    }
                    ClientCommand::LootMethod {
                        method,
                        master,
                        threshold,
                    } => w.loot_method(method, master, threshold),
                    ClientCommand::SetRaidTarget { icon, guid } => w.raid_target_set(icon, guid),
                    ClientCommand::RequestRaidTargets => w.raid_target_request(),
                    ClientCommand::MinimapPing { x, y } => w.minimap_ping(x, y),
                    ClientCommand::GroupChangeSubGroup { name, group } => {
                        w.group_change_sub_group(&name, group)
                    }
                    ClientCommand::GroupSwapSubGroup { name, other } => {
                        w.group_swap_sub_group(&name, &other)
                    }
                    ClientCommand::PartyAssignment {
                        assignment,
                        set,
                        guid,
                    } => w.party_assignment(assignment, set, guid),
                    ClientCommand::SavedInstanceExtend {
                        map,
                        difficulty,
                        extend,
                    } => w.set_saved_instance_extend(map, difficulty, extend),
                    ClientCommand::GroupAssistantLeader { guid, grant } => {
                        w.group_assistant_leader(guid, grant)
                    }
                    ClientCommand::ReadyCheckStart => w.ready_check_start(),
                    ClientCommand::ReadyCheckFinish => w.ready_check_finish(),
                    ClientCommand::ReadyCheckAnswer { ready } => w.ready_check_answer(ready),
                    ClientCommand::RequestRaidInfo => w.request_raid_info(),
                    ClientCommand::ResetInstances => w.reset_instances(),
                    ClientCommand::InstanceLockResponse { accept } => {
                        w.instance_lock_response(accept)
                    }
                    ClientCommand::SetDungeonDifficulty { difficulty } => {
                        w.set_dungeon_difficulty(difficulty)
                    }
                    ClientCommand::SetRaidDifficulty { difficulty } => {
                        w.set_raid_difficulty(difficulty)
                    }
                    ClientCommand::ChangePlayerDifficulty { difficulty } => {
                        w.change_player_difficulty(difficulty)
                    }
                    ClientCommand::ReportBug {
                        suggestion,
                        content,
                        description,
                    } => w.report_bug(suggestion, &content, &description),
                    ClientCommand::DuelAccepted { arbiter } => w.duel_accepted(arbiter),
                    ClientCommand::DuelCancelled { arbiter } => w.duel_cancelled(arbiter),
                    ClientCommand::TogglePvp => w.toggle_pvp(),
                    ClientCommand::SetPvp { state } => w.set_pvp(state),
                    ClientCommand::ShowingHelm { show } => w.showing_helm(show),
                    ClientCommand::ShowingCloak { show } => w.showing_cloak(show),
                    ClientCommand::SetAllowLowLevelRaid { allow } => {
                        w.set_allow_low_level_raid(allow)
                    }
                    ClientCommand::ContactList { mask } => w.contact_list(mask),
                    ClientCommand::AddFriend { name, note } => w.add_friend(&name, &note),
                    ClientCommand::DelFriend { guid } => w.del_friend(guid),
                    ClientCommand::SetContactNotes { guid, note } => {
                        w.set_contact_notes(guid, &note)
                    }
                    ClientCommand::AddIgnore { name } => w.add_ignore(&name),
                    ClientCommand::DelIgnore { guid } => w.del_ignore(guid),
                    ClientCommand::AddMute { name } => w.add_mute(&name),
                    ClientCommand::DelMute { guid } => w.del_mute(guid),
                    ClientCommand::Who { request } => w.who(&request),
                    ClientCommand::ChatIgnored { guid, reason } => w.chat_ignored(guid, reason),
                    ClientCommand::ChatFiltered { guid } => w.chat_filtered(guid),
                    ClientCommand::GuildQuery { guild_id } => w.guild_query(guild_id),
                    ClientCommand::GuildCreate { name } => w.guild_create(&name),
                    ClientCommand::GuildInvite { name } => w.guild_invite(&name),
                    ClientCommand::GuildAccept => w.guild_accept(),
                    ClientCommand::GuildDecline => w.guild_decline(),
                    ClientCommand::GuildInfoRequest => w.guild_info(),
                    ClientCommand::GuildEventLogQuery => w.guild_event_log_query(),
                    ClientCommand::GuildBankMoneyWithdrawnRequest => w.guild_bank_money_withdrawn(),
                    ClientCommand::GuildBank(send) => w.guild_bank(&send),
                    ClientCommand::GuildPermissionsRequest => w.guild_permissions(),
                    ClientCommand::GuildRosterRequest => w.guild_roster(),
                    ClientCommand::GuildPromote { name } => w.guild_promote(&name),
                    ClientCommand::GuildDemote { name } => w.guild_demote(&name),
                    ClientCommand::GuildLeave => w.guild_leave(),
                    ClientCommand::GuildRemove { name } => w.guild_remove(&name),
                    ClientCommand::GuildDisband => w.guild_disband(),
                    ClientCommand::GuildLeader { name } => w.guild_leader(&name),
                    ClientCommand::GuildMotd { motd } => w.guild_motd(&motd),
                    ClientCommand::GuildRank {
                        rank_id,
                        rights,
                        name,
                        gold_per_day,
                        tabs,
                    } => w.guild_rank(rank_id, rights, &name, gold_per_day, &tabs),
                    ClientCommand::GuildAddRank { name } => w.guild_add_rank(&name),
                    ClientCommand::GuildDelRank => w.guild_del_rank(),
                    ClientCommand::GuildSetPublicNote { name, note } => {
                        w.guild_set_public_note(&name, &note)
                    }
                    ClientCommand::GuildSetOfficerNote { name, note } => {
                        w.guild_set_officer_note(&name, &note)
                    }
                    ClientCommand::GuildInfoText { text } => w.guild_info_text(&text),
                    // Petitions: founding a guild.
                    ClientCommand::PetitionShowList { npc } => w.petition_show_list(npc),
                    ClientCommand::PetitionBuy { npc, name, index } => {
                        w.petition_buy(npc, &name, index)
                    }
                    ClientCommand::PetitionShowSignatures { item } => {
                        w.petition_show_signatures(item)
                    }
                    ClientCommand::PetitionSign { item, byte } => w.petition_sign(item, byte),
                    ClientCommand::OfferPetition {
                        team_size,
                        item,
                        player,
                    } => w.offer_petition(team_size, item, player),
                    ClientCommand::TurnInPetition { item } => w.turn_in_petition(item),
                    ClientCommand::TurnInArenaPetition { item, banner } => {
                        w.turn_in_arena_petition(item, banner)
                    }
                    ClientCommand::PetitionQuery { petition_id, item } => {
                        w.petition_query(petition_id, item)
                    }
                    ClientCommand::PetitionRename { item, name } => w.petition_rename(item, &name),
                    ClientCommand::PetitionDecline { item } => w.petition_decline(item),
                    ClientCommand::TaxiNodeStatusQuery { guid } => w.taxi_node_status_query(guid),
                    ClientCommand::EnableTaxi { guid } => w.enable_taxi(guid),
                    ClientCommand::TaxiQueryNodes { guid } => w.taxi_query_available_nodes(guid),
                    ClientCommand::ActivateTaxi {
                        guid,
                        source_node,
                        dest_node,
                    } => w.activate_taxi(guid, source_node, dest_node),
                    ClientCommand::ActivateTaxiExpress { guid, nodes } => {
                        w.activate_taxi_express(guid, &nodes)
                    }
                };
                // Send failures (tag `wire`): the controller's `snd` line records a decision, not a
                // transmission, so a silent `wire` log beside a busy `snd` log means all went out.
                if let Err(e) = result {
                    if benilla_assets::trace::enabled() {
                        benilla_assets::trace::line("wire", &format!("SEND FAILED: {e:#}"));
                    }
                    if warned < SEND_WARN_CAP {
                        bevy::log::warn!("net: send failed: {e:#}");
                        warned += 1;
                    }
                }
            },
        }
    }
}

/// One `out` trace line per client packet written to the world socket, whichever session or writer
/// sent it: the hook [`spawn_net`] installs when the `out` tag is on.
fn trace_out(opcode: u16, len: usize) {
    benilla_assets::trace::line(
        "out",
        &format!(
            "{opcode:#06x} {} len={len}",
            benilla_protocol::messages::opcode_name(opcode).unwrap_or("?")
        ),
    );
}

#[cfg(test)]
mod rtt_tests {
    use crate::net::io::{PingClock, RTT_RING};

    /// At a 30 s cadence one spike moves the meter by a fifteenth, not the whole way.
    #[test]
    fn the_reported_latency_is_the_mean_of_a_bounded_ring() {
        let mut clock = PingClock::default();
        assert_eq!(clock.avg_latency_ms(), None, "no pong yet");

        clock.file_rtt(40);
        assert_eq!(clock.avg_latency_ms(), Some(40));
        clock.file_rtt(60);
        assert_eq!(clock.avg_latency_ms(), Some(50), "the mean, not the last");
        assert_eq!(
            clock.last_rtt_ms,
            Some(60),
            "the last sample stays separate"
        );

        // Fill past the ring: only the newest RTT_RING samples count, so the two above age out.
        for _ in 0..RTT_RING {
            clock.file_rtt(100);
        }
        assert_eq!(clock.rtt_ring.len(), RTT_RING);
        assert_eq!(clock.avg_latency_ms(), Some(100));

        clock.clear();
        assert_eq!(clock.avg_latency_ms(), None, "a disconnect forgets it all");
        assert_eq!(clock.last_rtt_ms, None);
    }

    /// The connect's callback stamps the send clock (`0x6320a3`-`0x6320aa`): before any ping, a
    /// pong for sequence 0 times from the connect; the ring stays empty until one lands.
    #[test]
    fn the_open_stamps_the_send_clock() {
        let mut clock = PingClock::default();
        clock.file_rtt(80);
        clock.open();
        assert!(clock.sent_at.is_some(), "stamped at the connect");
        assert_eq!(clock.avg_latency_ms(), None, "the ring reset (`0x632097`)");
        clock.clear();
        assert!(
            clock.sent_at.is_some(),
            "a fresh link's clear keeps the stamp"
        );
        assert!(
            clock.record_pong(0).is_some(),
            "sequence 0 against the stamp"
        );
        assert!(clock.record_pong(1).is_none());
    }

    /// `GetNetStats`' counters: a receipt adds its opcode and body (`0x633354`), a send its 4-byte
    /// opcode word and body (`0x632be0`).
    #[test]
    fn the_byte_counters_count_opcode_and_body() {
        assert_eq!(super::received_bytes(0), 2);
        assert_eq!(super::received_bytes(37), 39);
        assert_eq!(super::sent_bytes(0), 4);
        assert_eq!(super::sent_bytes(37), 41);
    }

    /// The connect zeroes both counters (`0x63208b`, `0x632091`). Other tests' sessions may count
    /// concurrently, so the check is that the large value is gone.
    #[test]
    fn the_open_resets_the_byte_counters() {
        use std::sync::atomic::Ordering;
        super::WORLD_BYTES_IN.store(u32::MAX / 2, Ordering::Relaxed);
        super::WORLD_BYTES_OUT.store(u32::MAX / 2, Ordering::Relaxed);
        let mut clock = PingClock::default();
        assert!(clock.stats().is_none(), "no connection yet");
        clock.open();
        let stats = clock.stats().expect("open");
        assert!(stats.bytes_in < u32::MAX / 4, "{}", stats.bytes_in);
        assert!(stats.bytes_out < u32::MAX / 4, "{}", stats.bytes_out);
        assert_eq!(stats.latency_ms, 0);
    }
}
