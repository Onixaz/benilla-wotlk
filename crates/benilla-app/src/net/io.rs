//! The background networking threads, the socket half of the net bridge.
//!
//! [`spawn_net`]'s read thread parks pre-logon for a [`LoginRequest`], logs on to realmd, then
//! holds the realmd link at the logon park, serving realm list queries, until the app names a realm
//! or closes the logon; a world attempt that fails returns there. Past the world handshake it parks
//! at character select until the app picks a guid; a new login supersedes either park. The pick
//! closes the realmd link, sends `CMSG_PLAYER_LOGIN` and announces the connection without waiting
//! for the verdict, as the reference's world is already loading when it sends the login, so the
//! destination's tiles stream a round trip early. A logout or a later `SMSG_CHARACTER_LOGIN_FAILED`
//! ends the world session, announced as a [`SessionEvent::Disconnected`] with
//! [`SessionEnd::LoggedOut`], and parks at character select again on the same link. A stream
//! failure emits it with [`SessionEnd::Lost`] and re-parks for credentials. All policy lives in
//! [`crate::glue::login`] and [`crate::glue::char_select`]; this thread only sequences and never
//! sleeps.
//!
//! One long-lived write thread drains [`ClientCommand`](super::ClientCommand)s; each world entry
//! hands it the [`WorldWriter`] over a swap channel, and a logout takes it back, so there is only
//! ever one writer.

use benilla_session::net::io::{
    count_received, count_sent, forward_glue, login_park, logon_park, publish, query, reclaim,
    refuse_once, stream, writer_loop, Cycle, LoginRequest, LogonAnswer, NetHandles, Parked, Parks,
    PingClock, StreamEnd, WorldEnd, WriterSwap, TRACE_OUT, WORLD_EPOCH,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::Result;
use benilla_assets::LockRecover;
use benilla_protocol::{
    messages, AuthReject, CharAction, LoginStage, RosterCause, SessionEnd, SessionEvent,
    WardenRefused, WorldSession,
};
use crossbeam_channel::Sender;

use benilla_session::net::{CharRequest, ParkRequest, ParkSender, RealmRequest};

/// Spawns the read thread with its park and cycle loop, and the one long-lived write thread.
pub(super) fn spawn_net(connect: bool) -> NetHandles {
    // The byte counters and the outbound opcode trace (tag `out`), armed before any thread can send.
    TRACE_OUT.store(benilla_assets::trace::enabled_for("out"), Ordering::Relaxed);
    benilla_protocol::observe_sends(count_sent);
    benilla_protocol::observe_receives(count_received);
    let (events_tx, events_rx) = crossbeam_channel::unbounded();
    let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
    let (park_tx, park_rx) = crossbeam_channel::unbounded::<ParkRequest>();
    let screen_asks_roster = Arc::new(AtomicBool::new(false));
    let policy = Arc::clone(&screen_asks_roster);
    let (login_tx, login_rx) = crossbeam_channel::unbounded::<LoginRequest>();
    let login_abandon = Arc::new(AtomicU64::new(0));
    let ping_clock = Arc::new(Mutex::new(PingClock::default()));
    if connect {
        // Warden's checks read the install through the app's host from the first connect on.
        benilla_session::warden::install_host();
        // The writer thread outlives connections; the read thread hands it each world entry's
        // WorldWriter and takes it back after a logout.
        let (writer_tx, writer_rx) = crossbeam_channel::unbounded::<WriterSwap>();
        let clock = Arc::clone(&ping_clock);
        // `SMSG_PONG` is timed on the read thread, where it lands ([`PingClock`]).
        let read_clock = Arc::clone(&ping_clock);
        let abandon = Arc::clone(&login_abandon);
        let writer_park = park_tx.clone();
        thread::Builder::new()
            .name("wow-net-write".into())
            .spawn(move || {
                // Latency-sensitive: movement packets queue here (thread QoS).
                benilla_world::thread_qos::promote_current_thread(
                    benilla_world::thread_qos::QosClass::UserInitiated,
                );
                writer_loop(&cmd_rx, writer_rx, &clock, Some(&writer_park))
            })
            .expect("spawn wow-net-write thread");
        thread::Builder::new()
            .name("wow-net".into())
            .spawn(move || {
                benilla_world::thread_qos::promote_current_thread(
                    benilla_world::thread_qos::QosClass::UserInitiated,
                );
                let parks = Parks {
                    login_rx,
                    park_rx,
                    screen_asks_roster: policy,
                };
                // Opcodes already reported for trailing bytes, once per process.
                let mut tails_announced = std::collections::HashSet::new();
                loop {
                    // A cycle starts with no measurements. `writer_loop` clears again on the new
                    // writer, since the keepalive can still fire on the stale one until then.
                    read_clock.lock_recover().clear();
                    match run(
                        &events_tx,
                        &writer_tx,
                        &parks,
                        &abandon,
                        &read_clock,
                        &mut tails_announced,
                    ) {
                        Ok(Cycle::Exit) => return,
                        Ok(Cycle::Repark) => {}
                        Err(e) => {
                            // A stream failure; a displacement kick arrives as a bare EOF. No
                            // sleep: what follows is the app's policy.
                            bevy::log::error!("net: {e:#}");
                            if events_tx
                                .send(SessionEvent::Disconnected {
                                    reason: format!("disconnected: {e:#}"),
                                    end: SessionEnd::Lost,
                                })
                                .is_err()
                            {
                                return; // app exited mid-failure
                            }
                        }
                    }
                }
            })
            .expect("spawn wow-net thread");
    }
    // Not connecting (capture mode): the channel ends drop here, sends become ignored `Err`s and
    // the event stream stays empty.
    NetHandles {
        events: events_rx,
        commands: cmd_tx,
        pick: ParkSender::park(park_tx.clone()),
        realm: ParkSender::park(park_tx),
        screen_asks_roster,
        login: login_tx,
        login_abandon,
        ping: ping_clock,
    }
}

/// One connection cycle: park for credentials, logon, the logon park over the realm list, world
/// handshake, roster, park at character select, enter the world and stream [`SessionEvent`]s
/// until the socket dies, the character logs out or the app exits. A logon failure emits
/// [`SessionEvent::LoginFailed`] and re-parks for credentials; a world attempt's failure emits it
/// and returns to the logon park; any retry is the app's.
fn run(
    events_tx: &Sender<SessionEvent>,
    writer_tx: &Sender<WriterSwap>,
    parks: &Parks,
    abandon: &AtomicU64,
    ping_clock: &Mutex<PingClock>,
    tails_announced: &mut std::collections::HashSet<u16>,
) -> Result<Cycle> {
    let Some(mut req) = login_park(parks, events_tx) else {
        return Ok(Cycle::Exit);
    };
    'logon: loop {
        // Checked at every stage boundary; a blocking dial's result is discarded.
        let generation = req.generation;
        let canceled = || abandon.load(Ordering::SeqCst) != generation;
        let stage = |s: LoginStage| {
            let _ = events_tx.send(SessionEvent::LoginStage { stage: s });
        };

        // Logon: the dial and the SRP6 exchange against realmd.
        stage(LoginStage::Connecting);
        let mut logon = match benilla_protocol::logon_locale(
            &req.host,
            &req.user,
            &req.pass,
            benilla_formats::client_locale().code,
        ) {
            Ok(l) => l,
            Err(e) => {
                if canceled() {
                    return Ok(Cycle::Repark);
                }
                // A dial that never opened a socket, the one failure the screen can advise on.
                let dial = e.downcast_ref::<benilla_protocol::DialFailure>().cloned();
                // A server refusal carries its auth result byte for the `AUTH_*` string; a
                // transport failure carries none.
                let refusal = e.downcast_ref::<AuthReject>().map(|r| match r.reply {
                    benilla_protocol::LogonReply::Challenge => {
                        benilla_protocol::LoginRefusal::Logon(r.code)
                    }
                    benilla_protocol::LogonReply::Proof => {
                        benilla_protocol::LoginRefusal::LogonProof(r.code)
                    }
                });
                let _ = events_tx.send(SessionEvent::LoginFailed {
                    refusal: if dial.is_some() { None } else { refusal },
                    reason: format!("{e:#}"),
                    terminal: false,
                    dial,
                });
                return Ok(Cycle::Repark);
            }
        };
        if canceled() {
            return Ok(Cycle::Repark);
        }

        // ── The logon park ─────────────────────────────────────────────────────────────────────
        //
        // The login-side list, an empty one included: `RealmList` is a `frameStrata="DIALOG"`
        // frame over the current glue screen. Change Realm is served at the character park.
        //
        // An answer queued during a dead cycle must not answer this list.
        while parks.park_rx.try_recv().is_ok() {}
        if !publish(events_tx, &logon.realms, false) {
            return Ok(Cycle::Exit);
        }
        let mut pick = match logon_park(&mut logon, &req, parks, events_tx) {
            LogonAnswer::Enter(realm, generation) => (realm, generation),
            LogonAnswer::Login(next) => {
                req = next;
                continue 'logon;
            }
            LogonAnswer::Close => return Ok(Cycle::Repark),
            LogonAnswer::Exit => return Ok(Cycle::Exit),
        };
        loop {
            let ended = world(
                &req,
                &mut logon,
                pick.clone(),
                events_tx,
                writer_tx,
                parks,
                abandon,
                ping_clock,
                tails_announced,
            )?;
            match ended {
                WorldEnd::Cycle(cycle) => return Ok(cycle),
                WorldEnd::Login(next) => {
                    req = next;
                    continue 'logon;
                }
                WorldEnd::Failed => match logon_park(&mut logon, &req, parks, events_tx) {
                    LogonAnswer::Enter(realm, generation) => pick = (realm, generation),
                    LogonAnswer::Login(next) => {
                        req = next;
                        continue 'logon;
                    }
                    LogonAnswer::Close => return Ok(Cycle::Repark),
                    LogonAnswer::Exit => return Ok(Cycle::Exit),
                },
            }
        }
    }
}

/// One world attempt and, past the roster, its session: the dial to `pick`'s realm, the roster,
/// the character park, then the world stream. Change Realm at the character park dials again from here with the same
/// session key. A cancel is an abandon generation past the one the pick carried.
#[allow(clippy::too_many_arguments)]
fn world(
    req: &LoginRequest,
    logon: &mut benilla_protocol::Logon,
    pick: (benilla_protocol::RealmInfo, u64),
    events_tx: &Sender<SessionEvent>,
    writer_tx: &Sender<WriterSwap>,
    parks: &Parks,
    abandon: &AtomicU64,
    ping_clock: &Mutex<PingClock>,
    tails_announced: &mut std::collections::HashSet<u16>,
) -> Result<WorldEnd> {
    let Parks {
        login_rx,
        park_rx,
        screen_asks_roster,
    } = parks;
    let stage = |s: LoginStage| {
        let _ = events_tx.send(SessionEvent::LoginStage { stage: s });
    };
    let fail = |refusal: Option<benilla_protocol::LoginRefusal>, reason: String| {
        let _ = events_tx.send(SessionEvent::LoginFailed {
            refusal,
            reason,
            terminal: false,
            dial: None,
        });
        Ok(WorldEnd::Failed)
    };
    // A failure resubmitting cannot fix: the app shows it and does not retry.
    let fail_terminal = |reason: String| {
        let _ = events_tx.send(SessionEvent::LoginFailed {
            refusal: None,
            reason,
            terminal: true,
            dial: None,
        });
        Ok(WorldEnd::Failed)
    };

    // ── The world half, once per realm ─────────────────────────────────────────────────────────
    //
    // Change Realm re-enters this loop: the SRP6 session key authenticates against any world
    // server on the account's list, so a switch costs one world dial and no re-authentication.
    let (mut realm, mut generation) = pick;
    'realm: loop {
        // The generation the app held when it asked for this dial: a Cancel after the ask ends
        // the attempt, however early it lands, and an earlier attempt's cannot.
        let canceled = || abandon.load(Ordering::SeqCst) != generation;
        if canceled() {
            return Ok(WorldEnd::Failed);
        }
        bevy::log::info!(
            "net: realm {:?} ({} of {})",
            realm.name,
            realm.address,
            logon.realms.len()
        );
        let world_addr = realm.address.clone();

        stage(LoginStage::Handshaking);
        // For the queue dialog to name; the roster that carries it comes after the queue.
        let realm_name = Some(realm.name.clone());
        // A queue can last minutes, so it tests the abandon generation itself; otherwise a Cancel
        // would close the dialog while this thread held its place and entered the world anyway.
        let mut on_queue = |event: benilla_protocol::WorldConnectEvent| {
            match event {
                benilla_protocol::WorldConnectEvent::Connected => {
                    // The connect completes: stamped at `0x46851e`, the connected callback
                    // (`0x632060`, called at `0x468530`) takes that stamp and resets the counters.
                    ping_clock.lock_recover().open();
                    stage(LoginStage::WorldConnected);
                }
                benilla_protocol::WorldConnectEvent::Queued(position) => {
                    let _ = events_tx.send(SessionEvent::LoginQueued {
                        position,
                        realm: realm_name.clone(),
                    });
                }
            }
            !canceled()
        };
        let mut bans = crate::ui_host::banned_addons::BanList::load();
        let mut session = match WorldSession::connect_queued(
            &world_addr,
            &req.user,
            logon.session_key,
            // The realm list's id, which `CMSG_AUTH_SESSION` names; the server refuses another.
            realm.id,
            bans.newest(),
            &mut on_queue,
        ) {
            Ok(s) => s,
            Err(e) => {
                if canceled() {
                    return Ok(WorldEnd::Failed);
                }
                // A Warden exchange benilla cannot answer is final, not a transport fault.
                if let Some(w) = e.downcast_ref::<WardenRefused>() {
                    return fail_terminal(w.to_string());
                }
                // The world server's refusal code, for the screen's `AUTH_*` string.
                if let Some(r) = e.downcast_ref::<benilla_protocol::WorldAuthReject>() {
                    return fail(
                        Some(benilla_protocol::LoginRefusal::World(r.code)),
                        format!("{e:#}"),
                    );
                }
                return fail(None, format!("world handshake with {world_addr}: {e:#}"));
            }
        };
        // A cancel during the queue must not be overtaken by the roster.
        if canceled() {
            return Ok(WorldEnd::Failed);
        }

        // The roster as the account holds it, an empty one included: the reference builds
        // `CMSG_CHAR_CREATE` in one place, reached only from the create screen. Failures here are
        // still pre-roster.
        //
        // Only a run with no stock glue VM enumerates here and after a create or delete. The stock
        // screen asks for its roster when it shows and after each action it makes
        // (`GetCharacterListUpdate`, [`CharRequest::Enumerate`]), as the reference does: the world
        // connect completes with the authentication response, and the `CMSG_CHAR_ENUM` is the
        // screen's.
        let mut asks = screen_asks_roster.load(Ordering::SeqCst);
        let mut characters = if asks {
            Vec::new()
        } else {
            match session.char_enum() {
                Ok(c) => c,
                Err(e) => {
                    if canceled() {
                        return Ok(WorldEnd::Failed);
                    }
                    if let Some(w) = e.downcast_ref::<WardenRefused>() {
                        return fail_terminal(w.to_string());
                    }
                    return fail(None, format!("character roster: {e:#}"));
                }
            }
        };
        if canceled() {
            return Ok(WorldEnd::Failed);
        }
        // A request or realm answer queued during a dead cycle must not answer this roster: a
        // reconnect must land on the list, not bounce back in off a stale pick. The app re-sends
        // its wants.
        while park_rx.try_recv().is_ok() {}
        let epoch = WORLD_EPOCH.fetch_add(1, Ordering::SeqCst) + 1;
        if events_tx
            .send(SessionEvent::WorldAuthenticated {
                realm: realm.clone(),
                epoch,
                generation,
                expansion: session.expansion(),
            })
            .is_err()
        {
            return Ok(WorldEnd::Cycle(Cycle::Exit));
        }
        if !asks
            && events_tx
                .send(SessionEvent::CharacterList {
                    characters: characters.clone(),
                    realm: Some(realm.clone()),
                    cause: RosterCause::Park,
                    epoch,
                    generation,
                })
                .is_err()
        {
            return Ok(WorldEnd::Cycle(Cycle::Exit));
        }

        if !forward_glue(&mut session, events_tx) {
            return Ok(WorldEnd::Cycle(Cycle::Exit));
        }

        // The link: the character park, the world, and back to the park on the same link after a
        // logout or a refused character login (the reference tears the world down and closes
        // nothing). Its first world entry starts the connection's ping block.
        let mut fresh_link = true;
        // The character screens read the AddOn index space before any world entry: the reply is
        // announced once the park has read it.
        let mut reply_announced = false;
        loop {
            // Park at character select until the app answers. Create and delete are serviced in place.
            // If the server kicked the parked socket meanwhile, the login below fails, the cycle
            // restarts and the app re-sends its pick, so the park needs no keepalive.
            bevy::log::info!("net: parked at character select");
            let guid = loop {
                // The realm list's requests and the character screen's share one channel, in the
                // order they were made: `RealmList.xml` is a `frameStrata="DIALOG"` frame, so
                // Change Realm raises it over character select and both must be served while it is
                // open, and a roster ask made before a realm change goes out on this link before
                // the change drops it (the reference sends at the verb, and the realm connect only
                // then closes the link).
                //
                // No `break` or `continue` inside the `select!` arms: the macro expands into a loop of
                // its own, which they would bind to. The arms answer with a [`Parked`].
                let answer = crossbeam_channel::select! {
                    recv(park_rx) -> msg => match msg {
                        Err(_) => Parked::Exit,
                        // `RequestRealmList`: a query on the realmd link, dialled again once Enter
                        // World has closed it, then the list; also Change Realm's first list.
                        Ok(ParkRequest::Realm(RealmRequest::Refresh)) => {
                            if query(logon, req, events_tx) {
                                Parked::StayPut
                            } else {
                                Parked::Exit
                            }
                        }
                        // `RealmListDialogCancelled` over character select is a no-op.
                        Ok(ParkRequest::Realm(RealmRequest::Close)) => Parked::StayPut,
                        // `ChangeRealm(category, index)`: dial the chosen realm with the session key
                        // we hold.
                        Ok(ParkRequest::Realm(RealmRequest::Enter { realm, generation })) => {
                            Parked::Realm(realm, generation)
                        }
                        // The realm connect with the world up drops it first.
                        Ok(ParkRequest::Realm(RealmRequest::Leave)) => Parked::Leave,
                        Ok(ParkRequest::Char(CharRequest::Enter(guid))) => Parked::Play(guid),
                        // Select's Back: drop the parked session, return to the login park.
                        Ok(ParkRequest::Char(CharRequest::Abandon)) => Parked::Repark,
                        Ok(ParkRequest::Char(CharRequest::Create(create))) => {
                            Parked::Acted(CharAction::Create, session.create_character(&create)?)
                        }
                        Ok(ParkRequest::Char(CharRequest::Delete(target))) => {
                            Parked::Acted(CharAction::Delete, session.delete_character(target)?)
                        }
                        // `GetCharacterListUpdate`: the reference asks the world server again
                        // whenever the glue screen wants the list. A Warden refusal is the server's
                        // answer, as at the park entry. The account's account-data times, and a
                        // slot's request or upload: the answers are kept by the next read and
                        // handed on below.
                        Ok(ParkRequest::Char(CharRequest::AccountDataReady)) => {
                            session.ready_for_account_data_times()?;
                            Parked::StayPut
                        }
                        // A success renames the roster row the world entry logs in under.
                        Ok(ParkRequest::Char(CharRequest::Service { opcode, body })) => {
                            if let Some((guid, name)) = session.char_service(opcode, &body)? {
                                if let Some(c) = characters.iter_mut().find(|c| c.guid == guid) {
                                    c.name = name;
                                }
                            }
                            Parked::StayPut
                        }
                        Ok(ParkRequest::Char(CharRequest::RealmSplit(state))) => {
                            session.realm_split(state)?;
                            Parked::StayPut
                        }
                        Ok(ParkRequest::Char(CharRequest::AccountData(wire))) => {
                            match wire {
                                benilla_session::account_data::store::Wire::Request { slot } => {
                                    session.request_account_data(slot)?
                                }
                                benilla_session::account_data::store::Wire::Upload { slot, time, bytes } => {
                                    bevy::log::info!(
                                        "net: account data slot {slot} up from the park ({} \
                                         bytes, time {time})",
                                        bytes.len()
                                    );
                                    session.update_account_data(slot, time, &bytes)?
                                }
                            }
                            Parked::StayPut
                        }
                        Ok(ParkRequest::Char(CharRequest::Flush(done))) => {
                            let _ = done.send(());
                            Parked::StayPut
                        }
                        Ok(ParkRequest::Char(CharRequest::Enumerate)) => match session.char_enum() {
                            Ok(c) => {
                                characters = c;
                                Parked::Listed
                            }
                            Err(e) => match e.downcast_ref::<WardenRefused>() {
                                Some(w) => Parked::Refused(w.to_string()),
                                // The stream failed under the ask: the screen's query fails, and
                                // the session ends as a dropped socket does.
                                None => {
                                    let _ = events_tx.send(SessionEvent::RosterFailed { epoch });
                                    return Err(e);
                                }
                            },
                        },
                    },
                    recv(login_rx) -> msg => msg.map_or(Parked::Exit, Parked::Login),
                };
                if !forward_glue(&mut session, events_tx) {
                    return Ok(WorldEnd::Cycle(Cycle::Exit));
                }
                let (action, code) = match answer {
                    Parked::Exit => return Ok(WorldEnd::Cycle(Cycle::Exit)),
                    Parked::Repark => return Ok(WorldEnd::Cycle(Cycle::Repark)),
                    Parked::Login(next) => return Ok(WorldEnd::Login(next)),
                    Parked::StayPut => continue,
                    Parked::Play(guid) => break guid,
                    Parked::Realm(chosen, asked) => {
                        (realm, generation) = (chosen, asked);
                        continue 'realm;
                    }
                    Parked::Leave => return Ok(WorldEnd::Failed),
                    Parked::Refused(reason) => return fail_terminal(reason),
                    Parked::Acted(action, code) => (action, code),
                    Parked::Listed => {
                        if !reply_announced {
                            if let Some(reply) = bans.reply(&session) {
                                reply_announced = true;
                                persist_addon_info_files(session.addon_records());
                                bans.save();
                                bevy::log::info!(
                                    "net: SMSG_ADDON_INFO at the park — {} hidden from the AddOn index space, {} in the ban list",
                                    reply.hidden.len(),
                                    reply.ban_list.len()
                                );
                                let _ = events_tx.send(SessionEvent::AddonReply(reply));
                            }
                        }
                        if events_tx
                            .send(SessionEvent::CharacterList {
                                characters: characters.clone(),
                                realm: Some(realm.clone()),
                                cause: RosterCause::Asked,
                                epoch,
                                generation,
                            })
                            .is_err()
                        {
                            return Ok(WorldEnd::Cycle(Cycle::Exit));
                        }
                        continue;
                    }
                };
                // A success changed the roster: under the native policy re-emit it before the
                // result, so the screen has the fresh list when it reacts. The stock screen asks
                // again itself.
                let changed = match action {
                    CharAction::Create => code == messages::CHAR_CREATE_SUCCESS,
                    CharAction::Delete => code == messages::CHAR_DELETE_SUCCESS,
                };
                if changed && !asks {
                    characters = session.char_enum()?;
                    if events_tx
                        .send(SessionEvent::CharacterList {
                            characters: characters.clone(),
                            realm: Some(realm.clone()),
                            cause: RosterCause::Changed,
                            epoch,
                            generation,
                        })
                        .is_err()
                    {
                        return Ok(WorldEnd::Cycle(Cycle::Exit));
                    }
                }
                if events_tx
                    .send(SessionEvent::CharActionResult { action, code })
                    .is_err()
                {
                    return Ok(WorldEnd::Cycle(Cycle::Exit));
                }
            };
            let name = characters
                .iter()
                .find(|c| c.guid == guid)
                .map(|c| c.name.clone())
                .unwrap_or_default();
            // `EnterWorld` closes the realmd link (the login manager's cancel) and nothing in the
            // world reopens it; back at the park, a realm list query dials it again ([`query`]).
            logon.close();
            // No `CMSG_SET_ACTIVE_MOVER` here: it waits for our own player's create, as the
            // reference's does (`super::enter_world_at_create`); a server may drop it before then.
            session.player_login(refuse_once(guid))?;

            let billing_time_rested = session.billing_time_rested();
            let expansion = session.expansion();
            let tutorial_flags = session.take_tutorial_flags();
            // `SMSG_ADDON_INFO` carries no names, so it is paired back against the block we sent. No
            // reply means no AddOn index space at all, carried as `None`. The link's one reply
            // answers every login on it.
            let statuses = session.addon_info().map(<[u8]>::to_vec);
            let addon_info = bans.reply(&session);
            if !reply_announced {
                persist_addon_info_files(session.addon_records());
                if addon_info.is_some() {
                    bans.save();
                }
            }
            match (&statuses, &addon_info) {
                (Some(statuses), Some(reply)) => bevy::log::info!(
                    "net: SMSG_ADDON_INFO — {} record(s), {} hidden from the AddOn index space, {} in the ban list",
                    statuses.len(),
                    reply.hidden.len(),
                    reply.ban_list.len()
                ),
                _ => bevy::log::warn!(
                    "net: no SMSG_ADDON_INFO — GetNumAddOns() stays 0, as the reference's would"
                ),
            }
            if !forward_glue(&mut session, events_tx) {
                return Ok(WorldEnd::Cycle(Cycle::Exit));
            }
            let (mut reader, writer) = session.into_split()?;
            // The audit starts over here, on the read thread before its first packet, so an ask
            // read before the write thread takes the writer stays owed.
            benilla_session::net::wire_audit::reset(writer.mover());
            // Installed before the entry is announced, so the app's first command finds it.
            let install = WriterSwap::Install {
                writer,
                fresh_link: std::mem::take(&mut fresh_link),
            };
            if writer_tx.send(install).is_err() {
                // The writer thread ends only on app exit.
                return Ok(WorldEnd::Cycle(Cycle::Exit));
            }
            if events_tx
                .send(SessionEvent::Connected {
                    self_guid: guid,
                    name,
                    billing_time_rested,
                    expansion,
                    tutorial_flags,
                    addon_info,
                })
                .is_err()
            {
                return Ok(WorldEnd::Cycle(Cycle::Exit));
            }
            bevy::log::info!("net: connected to {world_addr}");

            let reason = match stream(&mut reader, park_rx, events_tx, ping_clock, tails_announced)?
            {
                StreamEnd::Exit => return Ok(WorldEnd::Cycle(Cycle::Exit)),
                StreamEnd::Back(reason) => reason,
            };
            // The world is torn down and the link kept: the app's teardown edge, then the session
            // joined again at the character park.
            if events_tx
                .send(SessionEvent::Disconnected {
                    reason: reason.into(),
                    end: SessionEnd::LoggedOut,
                })
                .is_err()
            {
                return Ok(WorldEnd::Cycle(Cycle::Exit));
            }
            let Some(writer) = reclaim(writer_tx)? else {
                return Ok(WorldEnd::Cycle(Cycle::Exit));
            };
            session = WorldSession::rejoin(reader, writer)?;
            bevy::log::info!("net: {reason} — back at character select on the same link");
            // With no stock glue VM the park enumerates itself, as on the dial; the stock screen's
            // `CharacterSelect_OnShow` asks for its roster itself.
            asks = screen_asks_roster.load(Ordering::SeqCst);
            if !asks {
                characters = match session.char_enum() {
                    Ok(c) => c,
                    Err(e) => match e.downcast_ref::<WardenRefused>() {
                        Some(w) => return fail_terminal(w.to_string()),
                        None => return Err(e),
                    },
                };
                if events_tx
                    .send(SessionEvent::CharacterList {
                        characters: characters.clone(),
                        realm: Some(realm.clone()),
                        cause: RosterCause::Park,
                        epoch,
                        generation,
                    })
                    .is_err()
                {
                    return Ok(WorldEnd::Cycle(Cycle::Exit));
                }
            }
        }
    } // 'realm
}

/// Persist `.pub` (`0x5f4aa0`, `0x5f4f10`) and `.url` (`0x5f4b80`, `0x5f7a9c`) files under
/// `Interface\AddOns\<n>\` from the server's `SMSG_ADDON_INFO` reply.
fn persist_addon_info_files(records: Option<&[benilla_protocol::messages::AddonInfoRecord]>) {
    let (Some(records), Some(root)) = (records, crate::runtime::local_state::addons_dir()) else {
        return;
    };
    persist_addon_info_under(
        &root,
        records,
        &benilla_protocol::messages::STOCK_SECURE_ADDONS_WOTLK,
    );
}

fn persist_addon_info_under(
    addons_root: &std::path::Path,
    records: &[benilla_protocol::messages::AddonInfoRecord],
    sent: &[benilla_protocol::messages::SecureAddon<'_>],
) {
    for (rec, addon) in records.iter().zip(sent) {
        let dir = addons_root.join(addon.name);
        if let Some(key) = &rec.public_key {
            let mut bytes = Vec::with_capacity(257);
            // `0x5f4f10` writes the info byte, not the key flag that gated this key.
            bytes.push(rec.info_provided);
            bytes.extend_from_slice(key);
            let path = dir.join(format!("{}.pub", addon.name));
            if let Err(e) = crate::runtime::local_state::write_atomic_bytes(&path, &bytes) {
                bevy::log::warn!("addon info: cannot write {}: {e}", path.display());
            }
        }
        if let Some(url) = &rec.url {
            let path = dir.join(format!("{}.url", addon.name));
            if url.is_empty() {
                let _ = std::fs::remove_file(&path);
            } else {
                let body = format!("[InternetShortcut]\r\nURL={url}\r\n");
                if let Err(e) = crate::runtime::local_state::write_atomic(&path, &body) {
                    bevy::log::warn!("addon info: cannot write {}: {e}", path.display());
                }
            }
        }
    }
}

#[cfg(test)]
mod cycle_tests;

#[cfg(test)]
pub(crate) mod fake;

#[cfg(test)]
mod rtt_tests {
    use benilla_session::net::io::PingClock;
    use std::time::Instant;

    /// Arms the clock as the write thread does.
    fn sent(clock: &mut PingClock, sequence: u32) {
        clock.sequence = sequence;
        clock.sent_at = Some(Instant::now());
    }

    /// A pong from a dead socket (straddling a reconnect, after `clear`) must not enter the ring.
    #[test]
    fn only_the_pong_we_are_waiting_for_is_recorded() {
        let mut clock = PingClock::default();
        assert_eq!(clock.record_pong(1), None, "no ping is in flight");

        sent(&mut clock, 7);
        assert_eq!(
            clock.record_pong(6),
            None,
            "a stale sequence is not our ping"
        );
        assert_eq!(clock.record_pong(8), None, "nor is one we never sent");
        assert!(clock.rtt_ring.is_empty(), "neither entered the ring");

        assert!(clock.record_pong(7).is_some(), "the one we are timing");
        assert_eq!(clock.rtt_ring.len(), 1);
        assert!(clock.avg_latency_ms().is_some());

        // The reconnect edge: cleared, so the old socket's echo has nothing to match.
        clock.clear();
        assert_eq!(
            clock.record_pong(7),
            None,
            "the dead socket's echo is dropped"
        );
        assert_eq!(clock.avg_latency_ms(), None);
    }

    #[test]
    fn addon_info_writes_pub_and_url_and_deletes_empty_url() {
        let tmp = std::env::temp_dir().join(format!("benilla-addon-pub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let sent = &benilla_protocol::messages::STOCK_SECURE_ADDONS_WOTLK[..2];
        let records = vec![
            benilla_protocol::messages::AddonInfoRecord {
                status: 1,
                info_provided: 1,
                public_key: Some([0xAB; 256]),
                revision: Some(0),
                url: Some("https://example.invalid/addon".to_owned()),
            },
            benilla_protocol::messages::AddonInfoRecord {
                status: 2,
                info_provided: 0,
                public_key: None,
                revision: None,
                url: Some(String::new()),
            },
        ];
        // Pre-seed a stale .url on the second addon to verify empty URL deletes it (`0x5f4b80`).
        let second_dir = tmp.join(sent[1].name);
        std::fs::create_dir_all(&second_dir).unwrap();
        let second_url = second_dir.join(format!("{}.url", sent[1].name));
        std::fs::write(&second_url, "[InternetShortcut]\r\nURL=old\r\n").unwrap();

        super::persist_addon_info_under(&tmp, &records, sent);

        let pub_bytes =
            std::fs::read(tmp.join(sent[0].name).join(format!("{}.pub", sent[0].name))).unwrap();
        assert_eq!(pub_bytes.len(), 257);
        assert_eq!(pub_bytes[0], 1);
        assert_eq!(&pub_bytes[1..], &[0xAB; 256]);
        let url_text =
            std::fs::read_to_string(tmp.join(sent[0].name).join(format!("{}.url", sent[0].name)))
                .unwrap();
        assert_eq!(
            url_text,
            "[InternetShortcut]\r\nURL=https://example.invalid/addon\r\n"
        );
        assert!(!second_url.exists(), "empty URL removes existing .url file");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
