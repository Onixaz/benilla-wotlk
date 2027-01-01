//! The bridge's session handlers: the connection edges, our own teleport and worldport, the
//! server clocks, reputations and the player's login-scoped stores. Registered ahead of every
//! window plugin, so the teardown runs before the windows' own `Disconnected` listeners.

use benilla_protocol::messages::{Character, GameClock};
use benilla_protocol::JumpInfo;
use bevy::prelude::*;

use crate::items::Items;
use crate::units::names::NameCache;

use benilla_protocol::{SessionEvent, SessionEventKind};
use bevy::ecs::system::SystemParam;

use super::{DisconnectedMessage, NetHandlerApp};
use benilla_session::net::{
    CharActionResultMessage, CharListMessage, CharacterLoginFailedMessage, ControlFlag,
    DroppedOpcodes, EnteredWorldMessage, GameTime, GuidIndex, HomeBind, KnockBackMessage,
    LoggedOutMessage, LoginFailedMessage, LoginQueuedMessage, LoginStageMessage, NetCommands,
    NetStatus, ObjectStore, PendingTransfer, Proficiencies, RealmListMessage, Reputations,
    RosterFailedMessage, SelfGuid, ServerTime, ServerWallClock, TeleportMessage, WorldAuthMessage,
    WorldportMessage,
};

/// Registers the session handlers.
pub(super) fn register(app: &mut App) {
    use SessionEventKind as K;
    app.net_handler(K::LoginStage, on_login_edge)
        .net_handler(K::WorldAuthenticated, on_login_edge)
        .net_handler(K::RosterFailed, on_login_edge)
        .net_handler(K::AddonReply, on_login_edge)
        .net_handler(K::LoginQueued, on_login_edge)
        .net_handler(K::LoginFailed, on_login_edge)
        .net_handler(K::RealmList, on_login_edge)
        .net_handler(K::CharacterList, on_character_list)
        .net_handler(K::CharActionResult, on_login_edge)
        .net_handler(K::CharacterLoginFailed, on_login_failed_head)
        .net_handler(K::CharacterLoginFailed, on_login_edge)
        .net_handler(K::Connected, on_connected)
        .net_handler(K::LoggedOut, on_logout_head)
        .net_handler(K::LoggedOut, on_logged_out)
        .net_handler(K::LoggedOut, on_logout_tail)
        .net_handler(K::Disconnected, on_disconnected)
        .net_handler(K::KickReason, on_kick_reason)
        .net_handler(K::Teleport, on_mover_edge)
        .net_handler(K::KnockBack, on_mover_edge)
        .net_handler(K::ClientControl, on_control_update)
        .net_handler(K::Worldport, on_worldport)
        .net_handler(K::TransferPending, on_transfer)
        .net_handler(K::TransferAborted, on_transfer)
        .net_handler(K::TimeSpeed, on_clock)
        .net_handler(K::GameTimeSet, on_clock)
        .net_handler(K::GameTimeSync, on_clock)
        .net_handler(K::GameSpeed, on_clock)
        .net_handler(K::ServerUnixTime, on_clock)
        .net_handler(K::ForcedReactions, on_reputations)
        .add_systems(Last, leave_link)
        .add_systems(
            OnExit(benilla_session::char_select::ClientState::InWorld),
            (clear_forced_reactions, forget_loaded_map),
        )
        .net_handler(K::BindPoint, on_player_store)
        .net_handler(K::Proficiency, on_player_store)
        .net_handler(K::PacketDropped, on_packet_dropped)
        .net_handler(K::Pong, on_pong);
}

/// The edges the bridge publishes as messages, and the two resources they park in.
#[derive(SystemParam)]
pub(crate) struct Edges<'w> {
    teleports: MessageWriter<'w, TeleportMessage>,
    worldports: MessageWriter<'w, WorldportMessage>,
    char_lists: MessageWriter<'w, CharListMessage>,
    realm_lists: MessageWriter<'w, RealmListMessage>,
    char_actions: MessageWriter<'w, CharActionResultMessage>,
    char_login_failures: MessageWriter<'w, CharacterLoginFailedMessage>,
    entered_world: MessageWriter<'w, EnteredWorldMessage>,
    addon_reply: ResMut<'w, benilla_session::net::AddonInfoReply>,
    account_expansion: ResMut<'w, benilla_session::net::AccountExpansion>,
    billing_time_rested: Option<ResMut<'w, benilla_session::net::BillingTimeRested>>,
    logged_out: MessageWriter<'w, LoggedOutMessage>,
    knockbacks: MessageWriter<'w, KnockBackMessage>,
    login_stages: MessageWriter<'w, LoginStageMessage>,
    login_queued: MessageWriter<'w, LoginQueuedMessage>,
    world_auth: MessageWriter<'w, WorldAuthMessage>,
    roster_failed: MessageWriter<'w, RosterFailedMessage>,
    login_failures: MessageWriter<'w, LoginFailedMessage>,
    disconnects: MessageWriter<'w, DisconnectedMessage>,
    transfer: ResMut<'w, PendingTransfer>,
    transfers_pending: MessageWriter<'w, benilla_session::net::TransferPendingMessage>,
}

/// The bridge state the session edges write.
#[derive(SystemParam)]
pub(crate) struct Bridge<'w, 's> {
    commands: Commands<'w, 's>,
    index: ResMut<'w, GuidIndex>,
    self_guid: ResMut<'w, SelfGuid>,
    status: ResMut<'w, NetStatus>,
    names: ResMut<'w, NameCache>,
    items: ResMut<'w, Items>,
    cooldowns: ResMut<'w, crate::spell::Cooldowns>,
    reputations: ResMut<'w, Reputations>,
    server_time: ResMut<'w, ServerTime>,
    wall_clock: ResMut<'w, ServerWallClock>,
    home_bind: ResMut<'w, HomeBind>,
    proficiencies: ResMut<'w, Proficiencies>,
    dropped: ResMut<'w, DroppedOpcodes>,
    net: Res<'w, NetCommands>,
    stores: Query<'w, 's, &'static mut ObjectStore>,
    transports: Query<'w, 's, &'static crate::game_world::transport::Transport>,
    auras: Query<'w, 's, &'static crate::units::unit_auras::UnitAuras>,
}

fn on_login_edge(In(ev): In<SessionEvent>, mut e: Edges) {
    match ev {
        SessionEvent::LoginStage { stage } => login_stage(stage, &mut e.login_stages),
        SessionEvent::WorldAuthenticated {
            realm,
            epoch,
            generation,
            expansion,
        } => {
            // The character screens read the account's expansion before any world entry.
            e.account_expansion.0 = expansion;
            e.world_auth.write(WorldAuthMessage {
                realm,
                epoch,
                generation,
            });
        }
        SessionEvent::AddonReply(reply) => e.addon_reply.0 = Some(reply),
        SessionEvent::RosterFailed { epoch } => {
            e.roster_failed.write(RosterFailedMessage { epoch });
        }
        SessionEvent::LoginQueued { position, realm } => {
            e.login_queued.write(LoginQueuedMessage { position, realm });
        }
        SessionEvent::LoginFailed {
            refusal,
            reason,
            terminal,
            dial: _,
        } => login_failed(refusal, reason, terminal, &mut e.login_failures),
        SessionEvent::RealmList { realms, failed } => {
            e.realm_lists.write(RealmListMessage { realms, failed });
        }
        SessionEvent::CharActionResult { action, code } => {
            char_action_result(action, code, &mut e.char_actions)
        }
        SessionEvent::CharacterLoginFailed { result } => {
            character_login_failed(result, &mut e.char_login_failures)
        }
        _ => {}
    }
}

fn on_character_list(In(ev): In<SessionEvent>, mut e: Edges, mut b: Bridge) {
    if let SessionEvent::CharacterList {
        characters,
        realm,
        cause,
        epoch,
        generation: _,
    } = ev
    {
        character_list(
            characters,
            realm,
            cause,
            epoch,
            &mut b.status,
            &mut e.char_lists,
        );
    }
}

fn on_connected(
    In(ev): In<SessionEvent>,
    mut e: Edges,
    mut b: Bridge,
    mut name_waits: Option<ResMut<crate::units::names::NameWaits>>,
) {
    if let SessionEvent::Connected {
        self_guid: guid,
        name,
        billing_time_rested,
        expansion,
        tutorial_flags,
        addon_info,
    } = ev
    {
        e.account_expansion.0 = expansion;
        if let Some(billing) = e.billing_time_rested.as_mut() {
            billing.0 = billing_time_rested;
        }
        if let Some(waits) = name_waits.as_deref_mut() {
            waits.clear_world_session();
        }
        connected(
            guid,
            name,
            tutorial_flags,
            addon_info,
            &mut e.addon_reply,
            &mut b.self_guid,
            &mut b.status,
            &mut b.names,
            &mut e.entered_world,
        );
    }
}

/// `SMSG_LOGOUT_COMPLETE` (`0x6b21b0` -> `0x406510`): the game's destroy runs its head with every object still held, then the bridge drops our player.
fn on_logged_out(In(ev): In<SessionEvent>, world: &mut World) {
    if !matches!(ev, SessionEvent::LoggedOut) {
        return;
    }
    crate::ui_host::script::destroy_game_head(world);
    if let Err(e) = world.run_system_cached(logged_out_edge) {
        error!("net: the logout's teardown did not run: {e}");
    }
}

fn logged_out_edge(mut e: Edges, mut b: Bridge) {
    logged_out(
        &mut b.commands,
        &mut b.index,
        &mut b.self_guid,
        &mut e.logged_out,
    );
}

/// The bridge's half of the session end; each window's own listener runs after it.
/// `SMSG_KICK_REASON` in the world: stored for the disconnect to report (`0x4d9572`). The glue's
/// authenticator-seed arm (`0x4d9543`) never reaches the world stream.
fn on_kick_reason(In(ev): In<SessionEvent>, mut kick: ResMut<benilla_session::net::KickReason>) {
    if let SessionEvent::KickReason { reason } = ev {
        info!("net: kick reason {reason}");
        kick.0 = reason;
    }
}

/// The connection's end (`0x4daa8e` -> `0x406510`): a character's end runs the game's destroy head with every object still held, then the bridge tears the world down.
fn on_disconnected(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::Disconnected { end, .. } = &ev else {
        return;
    };
    if character_ends(*end) {
        crate::ui_host::script::destroy_game_head(world);
    }
    // The streamed objects go with the session, their vehicles and capture points unlisted unwritten.
    crate::units::vehicle::clear_list(world);
    crate::game_world::outdoor_pvp::leave_world(world);
    if let Err(e) = world.run_system_cached_with(disconnected_edge, ev) {
        error!("net: the disconnect's teardown did not run: {e}");
    }
}

/// Whether a session end ends the character: a logout, a refused login, or a lost link nothing reconnects.
fn character_ends(end: benilla_protocol::SessionEnd) -> bool {
    end == benilla_protocol::SessionEnd::LoggedOut
        || DisconnectedMessage::new(String::new(), end).session_over
}

fn disconnected_edge(
    In(ev): In<SessionEvent>,
    mut e: Edges,
    mut b: Bridge,
    kick: Res<benilla_session::net::KickReason>,
) {
    if let SessionEvent::Disconnected { reason, end } = ev {
        disconnected(
            reason,
            end,
            kick.0,
            &mut b.commands,
            &mut b.index,
            &mut b.self_guid,
            &mut b.status,
            &mut b.names,
            &mut b.items,
            &mut b.cooldowns,
            &mut e.transfer,
            &mut e.disconnects,
        );
    }
}

/// Teleport and knockback, forwarded unjudged to the controller, which applies and answers them.
fn on_mover_edge(
    In(ev): In<SessionEvent>,
    mut e: Edges,
    mut b: Bridge,
    movers: Query<&benilla_session::net::Guid, With<benilla_session::net::ActiveMover>>,
    mut arrivals: ResMut<benilla_session::net::ForcedMoveArrivals>,
) {
    match ev {
        SessionEvent::Teleport {
            guid,
            counter,
            position,
            orientation,
            transport,
        } => teleport(
            guid,
            counter,
            position,
            transport,
            orientation,
            &b.self_guid,
            &mut arrivals,
            &mut e.teleports,
            &mut b.commands,
        ),
        SessionEvent::KnockBack {
            guid,
            counter,
            launch,
        } => knock_back(
            guid,
            counter,
            launch,
            &b.self_guid,
            movers.single().ok().map(|g| g.0),
            &mut arrivals,
            &mut e.knockbacks,
            &mut b.commands,
        ),
        _ => {}
    }
}

/// The control update's UI half (`0x520fe0`): only for our own unit (`0x71c98b`) it writes the
/// control flag and, on a change, fires `PLAYER_CONTROL_GAINED` or — after clearing the cursor
/// (`0x521010`) and cancelling the player's casts (`0x521015`) — `PLAYER_CONTROL_LOST`, then runs
/// the usable update (`0x521007`, `0x52102a`).
pub(crate) fn control_flag_half(
    In(ev): In<SessionEvent>,
    self_guid: Res<SelfGuid>,
    mut flag: ResMut<ControlFlag>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    let SessionEvent::ClientControl { mover, allow_move } = ev else {
        return;
    };
    if self_guid.0 != Some(mover) || flag.0 == allow_move {
        return;
    }
    flag.0 = allow_move;
    if allow_move {
        ui.fire("PLAYER_CONTROL_GAINED", Vec::new());
    } else {
        ui.clear_cursor();
        ui.world(|world| {
            // `0x809ac0` cancels every cast of ours, our own spell's targeting cursor first, as
            // the transfer's control clear does (`0x5194c0`).
            crate::spell::targeting::stop_own_spell_cursor_in_world(world);
            if world.contains_resource::<crate::spell::PendingCast>()
                && world.contains_resource::<crate::spell::ActiveChannel>()
            {
                crate::net::handlers::step(
                    world,
                    crate::windows::transfer::cancel_player_spells,
                    (),
                );
            }
        });
        ui.fire("PLAYER_CONTROL_LOST", Vec::new());
    }
    ui.world(crate::windows::action::usable_cache::step(
        crate::windows::action::usable_cache::Pass::Full,
    ));
}

/// `SMSG_CLIENT_CONTROL_UPDATE` (`0x72d0b0`): the update in its handler's step, or deferred for a
/// unit not in view.
fn on_control_update(In(ev): In<SessionEvent>, world: &mut World) {
    if let SessionEvent::ClientControl { mover, allow_move } = ev {
        crate::player::control_update(world, mover, allow_move);
    }
}

/// `SMSG_NEW_WORLD` arms the new world's load on a zero timer (`0x403dbe`, `0x403dcb`), which runs once the net poll has handled every packet queued with it (`0x6334f0`): the rest of the batch still sees the world being left. `SMSG_LOGIN_VERIFY_WORLD` loads in its handler (`0x403ea3`), only for a map other than the object manager's (`0x403e2c`, `0x403e37`). Either drops a map with no `Map.dbc` row unloaded (`0x403da5`, `0x403e81`).
fn on_worldport(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::Worldport {
        map_id, needs_ack, ..
    } = ev
    else {
        return;
    };
    if world
        .get_resource::<benilla_assets::MapCatalogRes>()
        .is_some_and(|c| c.0.directory(map_id).is_none())
    {
        warn!("net: worldport to map {map_id}, which has no Map.dbc row: not loaded");
        return;
    }
    if needs_ack {
        world.get_resource_or_init::<NewWorldLoad>().0 = Some(ev);
    } else if world
        .get_resource::<LoadedMap>()
        .is_some_and(|m| m.0 == Some(map_id))
    {
        debug!("net: login verify names map {map_id}, the one loaded: nothing to do");
    } else {
        load_new_world(world, ev);
    }
}

/// The map the object manager was built for (`0x403bf9` -> `0x4d77d2`), `None` with no game. benilla's first load is the login verify's, which stands in for the game's own build at the character's login (`0x4055dd`).
#[derive(Resource, Default)]
pub(crate) struct LoadedMap(pub(crate) Option<u32>);

/// The game's teardown drops the object manager (`0x406601`).
fn forget_loaded_map(mut commands: Commands) {
    commands.remove_resource::<LoadedMap>();
}

/// The load `SMSG_NEW_WORLD` armed and the net poll has not yet run; the last one armed wins, as the map global its parse writes does (`0xb2f048`, `0x403d17`), the directory's beside it (`0xb2f040`, `0x403dc5`).
#[derive(Resource, Default)]
pub(crate) struct NewWorldLoad(Option<SessionEvent>);

/// Run the armed load, after the poll's batch.
pub(crate) fn run_new_world_load(world: &mut World) {
    if let Some(ev) = world
        .get_resource_mut::<NewWorldLoad>()
        .and_then(|mut l| l.0.take())
    {
        load_new_world(world, ev);
    }
}

/// The new world's load (`0x403b70`), on a port and a changed-map login verify alike: the targeting stop (`0x403b9d`), the barber shop's close (`0x403ba2`), then the object manager's teardown (`0x403ba7`), whose destroy of our player leaves the UI's world, ahead of the despawns, its rebuild for the new map (`0x403bf9`), the close of every roll (`0x403c03`), then the LFG slot check (`0x403c08`); only the ack waits on the port (`0x403c9c`).
fn load_new_world(world: &mut World, ev: SessionEvent) {
    // The session's in-game clear, which cancels a logout still pending (`0x403b82` -> `0x6b1840`).
    crate::windows::logout::set_in_game(world, false);
    crate::ui_host::script::live::fire_handler_events(world);
    crate::spell::targeting::stop_targeting_in_world(world);
    crate::windows::barber::world_left(world);
    // The close's `BARBER_SHOP_CLOSE` at its step, ahead of the destroy's regen (`0x403ba2` before `0x403ba7`).
    crate::ui_host::script::live::fire_handler_events(world);
    crate::windows::unit::destroy_active_player(world);
    // The screen effect, the weather and its kit clear (`0x403bb7`, `0x403be2`, `0x403be9`).
    crate::sound::clear_for_new_world(world);
    benilla_world::weather::WeatherState::reset_in_world(world);
    if let SessionEvent::Worldport { map_id, .. } = ev {
        // The rebuild (`0x403bf9` -> `0x4d7750`): the UI's map latched and written, then the object manager's (`0x4d77d2`).
        crate::windows::instance::load_map(world, map_id);
        world.get_resource_or_init::<LoadedMap>().0 = Some(map_id);
    }
    crate::ui_host::script::live::fire_handler_events(world);
    if let Err(e) = world.run_system_cached_with(unload_world, ev) {
        error!("net: the worldport's load did not run: {e}");
    }
    crate::windows::loot_roll::close_all_rolls(world);
    crate::ui_host::script::live::fire_handler_events(world);
    crate::windows::lfg::check_clear_lfg_slot(world);
}

/// The teardown's object side: every streamed object purged, the destination handed on.
fn unload_world(
    In(ev): In<SessionEvent>,
    mut e: Edges,
    mut b: Bridge,
    mut group: ResMut<crate::windows::party::GroupState>,
) {
    if let SessionEvent::Worldport {
        map_id,
        position,
        orientation,
        needs_ack,
    } = ev
    {
        // Every streamed roster member is about to be purged; the reference deactivates each.
        // A party slot's disable queues `PARTY_MEMBER_DISABLE` (`0x52c82c`).
        if crate::windows::party::net::roster_deactivated(
            &mut group, &b.index, &b.stores, &b.auras, &b.net,
        ) {
            b.commands.queue(|world: &mut World| {
                crate::ui_host::script::live::queue_unit_signal(world, 0, "PARTY_MEMBER_DISABLE");
            });
        }
        worldport(
            map_id,
            position,
            orientation,
            needs_ack,
            &mut b.commands,
            &mut b.index,
            &mut e.transfer,
            &b.transports,
            &mut e.worldports,
        );
    }
}

fn on_transfer(In(ev): In<SessionEvent>, mut e: Edges) {
    match ev {
        SessionEvent::TransferPending {
            map_id,
            transport_entry,
            transport_map,
        } => {
            let info = transfer_pending(map_id, transport_entry, transport_map, &mut e.transfer);
            e.transfers_pending
                .write(benilla_session::net::TransferPendingMessage(info));
        }
        SessionEvent::TransferAborted { map, reason, .. } => {
            transfer_aborted(map, reason, &mut e.transfer)
        }
        _ => {}
    }
}

fn on_clock(In(ev): In<SessionEvent>, mut b: Bridge) {
    match ev {
        SessionEvent::TimeSpeed {
            hours,
            minutes,
            day_serial,
            timescale,
            packed,
            zone,
        } => time_speed(
            hours,
            minutes,
            day_serial,
            timescale,
            (packed, zone),
            &mut b.server_time,
        ),
        SessionEvent::GameTimeSet(clock) => game_time(clock, false, &mut b.server_time),
        SessionEvent::GameTimeSync(clock) => game_time(clock, true, &mut b.server_time),
        SessionEvent::GameSpeed { timescale } => game_speed(timescale, &mut b.server_time),
        SessionEvent::ServerUnixTime {
            unix_time,
            reset_in,
        } => server_unix_time(unix_time, reset_in, &mut b.wall_clock),
        _ => {}
    }
}

/// `SMSG_SET_FORCED_REACTIONS` (`0x5d15d0`): the list replaced, then every reaction re-read
/// (`0x71f8f0`), which the reaction readers do off this resource's change, our own update's
/// questgiver sweep (`0x71f94b`) with our player held (`0x5d15d0`). The reputation pane's handlers
/// are `crate::windows::reputation`'s.
fn on_reputations(
    In(ev): In<SessionEvent>,
    mut b: Bridge,
    me: Query<(), With<benilla_session::net::SelfPlayer>>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    if let SessionEvent::ForcedReactions { reactions } = ev {
        info!("net: {} forced reactions", reactions.len());
        b.reputations.1 = reactions;
        if !me.is_empty() {
            ui.world(crate::units::quest_markers::sweep);
        }
    }
}

/// Leaving the world empties the forced reactions, as the reference's reputation store does
/// (`0x5d24c0`).
fn clear_forced_reactions(mut reputations: ResMut<Reputations>) {
    reputations.1.clear();
}

/// The player's login-scoped stores the bridge defines.
fn on_player_store(In(ev): In<SessionEvent>, mut b: Bridge) {
    match ev {
        SessionEvent::BindPoint { area } => b.home_bind.0 = Some(area),
        SessionEvent::Proficiency {
            item_class,
            subclass_mask,
        } => {
            b.proficiencies.0.insert(item_class, subclass_mask);
        }
        _ => {}
    }
}

fn on_packet_dropped(In(ev): In<SessionEvent>, mut b: Bridge) {
    if let SessionEvent::PacketDropped {
        opcode,
        unparseable,
    } = ev
    {
        packet_dropped(opcode, unparseable, &mut b.dropped);
    }
}

/// The read thread consumes the pong inline, as the reference's receive path hands `SMSG_PONG` to
/// its pong handler; reaching here means that bypass is gone and every latency reading is a frame
/// late, so it warns.
fn on_pong(In(ev): In<SessionEvent>) {
    if let SessionEvent::Pong { sequence } = ev {
        warn!("net: pong seq={sequence} reached the drain — the read thread's RTT bypass is gone");
    }
}

/// The pre-logon handshake reached a new stage.
fn login_stage(stage: benilla_protocol::LoginStage, out: &mut MessageWriter<LoginStageMessage>) {
    out.write(LoginStageMessage { stage });
}

/// A login failed before the roster; the IO thread is back at its pre-logon park and
/// [`crate::glue::login`] decides what follows.
fn login_failed(
    refusal: Option<benilla_protocol::LoginRefusal>,
    reason: String,
    terminal: bool,
    out: &mut MessageWriter<LoginFailedMessage>,
) {
    out.write(LoginFailedMessage {
        refusal,
        reason,
        terminal,
    });
}

/// `SMSG_CHAR_CREATE`/`SMSG_CHAR_DELETE`: the glue screen turns the code into its string.
fn char_action_result(
    action: benilla_protocol::CharAction,
    code: u8,
    out: &mut MessageWriter<CharActionResultMessage>,
) {
    out.write(CharActionResultMessage { action, code });
}

/// `SMSG_CHAR_ENUM`: the roster and the connected realm, for character select.
fn character_list(
    characters: Vec<Character>,
    realm: Option<benilla_protocol::RealmInfo>,
    cause: benilla_protocol::RosterCause,
    epoch: u64,
    status: &mut NetStatus,
    char_lists: &mut MessageWriter<CharListMessage>,
) {
    info!(
        "net: character select — {} character(s) on the account",
        characters.len()
    );
    // A roster means a live link: clear the reason a lost link left, or the select screen keeps
    // its "Server down" note until the next world entry.
    status.last_reason = None;
    char_lists.write(CharListMessage {
        characters,
        realm,
        cause,
        epoch,
    });
}

/// `SMSG_CHARACTER_LOGIN_FAILED`: the announced entry is void; `crate::glue::char_select` says why.
fn character_login_failed(result: u8, out: &mut MessageWriter<CharacterLoginFailedMessage>) {
    warn!("net: character login refused (result {result:#04x})");
    out.write(CharacterLoginFailedMessage { result });
}

/// The first in-world event: records our guid and seeds the name cache with our own name.
fn connected(
    guid: u64,
    name: String,
    tutorial_flags: Option<Vec<u8>>,
    addon_info: Option<benilla_protocol::messages::AddonReply>,
    addon_reply: &mut benilla_session::net::AddonInfoReply,
    self_guid: &mut SelfGuid,
    status: &mut NetStatus,
    names: &mut NameCache,
    entered_world: &mut MessageWriter<EnteredWorldMessage>,
) {
    self_guid.0 = Some(guid);
    status.connected = true;
    status.last_reason = None;
    info!("net: in world as {name} (guid {guid})");
    // The reference clears player and pet names at every world entry, since a guid may name a new
    // character; creature templates survive.
    names.clear_world_session();
    // Our own name came with the login, so "player" never queries.
    names.insert_player(guid, name, None);
    // The link's reply, which the park announced before the UI load read it; set again at every
    // login, so a silent server inherits no earlier answer.
    addon_reply.0 = addon_info;
    entered_world.write(EnteredWorldMessage { tutorial_flags });
}

/// `SMSG_LOGOUT_COMPLETE`'s head (`0x6b2180`), ahead of the game's destroy: the in-game flag clears
/// while set (`0x6b2183`-`0x6b218e`, before `0x6b21b0`).
fn on_logout_head(In(ev): In<SessionEvent>, world: &mut World) {
    if let SessionEvent::LoggedOut = ev {
        crate::windows::logout::leave_game_head(world);
    }
}

/// `SMSG_LOGOUT_COMPLETE`'s tail, after the game's destroy (`0x6b21bf`, `0x6b21cb`).
fn on_logout_tail(In(ev): In<SessionEvent>, world: &mut World) {
    if let SessionEvent::LoggedOut = ev {
        crate::windows::logout::logout_complete_tail(world);
    }
}

/// `SMSG_CHARACTER_LOGIN_FAILED`'s head (`0x6b2070`), ahead of the game's destroy: the in-game
/// flag clears while set (`0x6b2076`-`0x6b2081`, before `0x6b20a7`).
fn on_login_failed_head(In(ev): In<SessionEvent>, world: &mut World) {
    if let SessionEvent::CharacterLoginFailed { .. } = ev {
        crate::windows::logout::leave_game_head(world);
    }
}

/// 12340 tears down inside its logout and refused-login handlers (`0x6b21b0`, `0x6b20a7`) with the
/// connection still up, and its send takes any packet then (`0x632b56`): the write thread keeps the
/// writer until the last of ours, `OnExit(InWorld)`'s, is queued.
fn leave_link(
    mut logouts: MessageReader<LoggedOutMessage>,
    mut refusals: MessageReader<CharacterLoginFailedMessage>,
    mut owed: Local<bool>,
    state: Option<Res<State<benilla_session::char_select::ClientState>>>,
    net: Res<NetCommands>,
) {
    let ended = logouts.read().count() + refusals.read().count();
    *owed |= ended > 0;
    if *owed && state.is_none_or(|s| *s.get() != benilla_session::char_select::ClientState::InWorld)
    {
        let _ = net.0.send(benilla_session::net::ClientCommand::LeftWorld);
        *owed = false;
    }
}

/// `SMSG_LOGOUT_COMPLETE`: back to character select.
fn logged_out(
    commands: &mut Commands,
    index: &mut GuidIndex,
    self_guid: &mut SelfGuid,
    logged_out: &mut MessageWriter<LoggedOutMessage>,
) {
    // A logout ends the character's session, so the avatar goes too, unlike a reconnectable
    // disconnect; the game destroy's head has run, so `SelfGuid` and the avatar go now.
    info!("net: logged out — back to character select");
    if let Some(guid) = self_guid.0.take() {
        if let Some(e) = index.0.remove(&guid) {
            commands.entity(e).despawn();
        }
    }
    logged_out.write(LoggedOutMessage);
}

/// The world session ended, the link kept or not: tears down the streamed world and clears every
/// session-scoped cache.
fn disconnected(
    reason: String,
    end: benilla_protocol::SessionEnd,
    kick_reason: u8,
    commands: &mut Commands,
    index: &mut GuidIndex,
    self_guid: &mut SelfGuid,
    status: &mut NetStatus,
    names: &mut NameCache,
    items: &mut Items,
    cooldowns: &mut crate::spell::Cooldowns,
    pending_transfer: &mut PendingTransfer,
    disconnects: &mut MessageWriter<DisconnectedMessage>,
) {
    // Whether the session is over is settled once, here, and carried to every reader.
    let msg = DisconnectedMessage {
        kick_reason,
        ..DisconnectedMessage::new(reason.clone(), end)
    };
    disconnects.write(msg);
    warn!("net: {reason} — tearing down the streamed world");
    // An unfinished far teleport dies with the socket.
    pending_transfer.0 = None;
    status.connected = false;
    // A logout or a refused login ends the character, the link kept: nothing reconnects it.
    let character_over = character_ends(end);
    // The RTT ring is not cleared here: the read thread wipes it as it re-enters its cycle loop.
    // Every streamed entity despawns at once, not faded, so none races the reconnect's creates.
    // The self avatar stays as the local puppet for the reconnect to refresh, unless the
    // character is over, and then it goes as on logout.
    let keep = if character_over { None } else { self_guid.0 };
    if character_over {
        self_guid.0 = None;
    }
    index.0.retain(|guid, e| {
        if Some(*guid) == keep {
            return true;
        }
        commands.entity(*e).despawn();
        false
    });
    // A failure to show at character select; a kept link has none.
    if end != benilla_protocol::SessionEnd::LoggedOut {
        status.last_reason = Some(reason);
    }
    // In-flight name queries died with the socket.
    names.clear_pending();
    items.clear_session();
    // `SMSG_INITIAL_SPELLS` resends every running cooldown at world entry and `seed_initial`
    // appends, so the list must not outlive the session.
    cooldowns.clear_session();
}

/// `MSG_MOVE_TELEPORT_ACK`: only our own is forwarded to the controller, whose ack resumes our
/// movement. The pose is deck-local when a transport is named, else the world's (`0x6eca00`). Its
/// receipt ends the movement under way (`0x72aec0` at `0x72d33b`), in this handler's step.
#[allow(clippy::too_many_arguments)]
fn teleport(
    guid: u64,
    counter: u32,
    position: [f32; 3],
    transport: Option<benilla_protocol::TransportPose>,
    orientation: f32,
    self_guid: &SelfGuid,
    arrivals: &mut benilla_session::net::ForcedMoveArrivals,
    teleports: &mut MessageWriter<TeleportMessage>,
    commands: &mut Commands,
) {
    if self_guid.0 == Some(guid) {
        teleports.write(TeleportMessage {
            guid,
            counter,
            position,
            orientation,
            transport: transport.map(|t| (t.guid, [t.pos.x, t.pos.y, t.pos.z], t.orientation)),
            arrival: arrivals.next_place(),
        });
        // Our body made the mover first (`0x72d319`-`0x72d32e`), then its movement ended.
        commands
            .queue(move |world: &mut World| crate::units::vehicle::set_active_mover(world, guid));
        commands.queue(move |world: &mut World| {
            crate::player::mover_sync::server_moves_mover(world, guid, "teleport");
        });
        commands.queue(crate::player::receive_server_moves);
    }
}

/// `SMSG_MOVE_KNOCK_BACK`: a ballistic launch our controller flies and acks, for our body or the
/// unit we drive (`0x72d1b0`); AzerothCore names a possessed unit when it is our mover. Observers
/// get `MSG_MOVE_KNOCK_BACK`, so one naming any other unit is dropped. Its receipt ends the
/// movement under way (`0x72d1be`-`0x72d236`), in this handler's step.
fn knock_back(
    guid: u64,
    counter: u32,
    launch: JumpInfo,
    self_guid: &SelfGuid,
    active_mover: Option<u64>,
    arrivals: &mut benilla_session::net::ForcedMoveArrivals,
    knockbacks: &mut MessageWriter<KnockBackMessage>,
    commands: &mut Commands,
) {
    if self_guid.0 == Some(guid) || active_mover == Some(guid) {
        knockbacks.write(KnockBackMessage {
            guid,
            counter,
            launch,
            arrival: arrivals.next_place(),
        });
        commands.queue(move |world: &mut World| {
            crate::player::mover_sync::server_moves_mover(world, guid, "knockback");
        });
        // The unit made the mover (`0x72d27b`-`0x72d291`) before its launch is queued on it
        // (`0x6ecc80` at `0x72d2bb`), in this step.
        commands
            .queue(move |world: &mut World| crate::units::vehicle::set_active_mover(world, guid));
        commands.queue(crate::player::receive_server_moves);
    }
}

/// `SMSG_TRANSFER_PENDING`: latched for the worldport; its transport block makes `NEW_WORLD`'s
/// coordinates boat-local.
fn transfer_pending(
    map_id: u32,
    transport_entry: Option<u32>,
    transport_map: Option<u32>,
    pending: &mut PendingTransfer,
) -> benilla_session::net::PendingTransferInfo {
    match transport_entry {
        Some(entry) => info!("net: transfer pending → map {map_id} riding transport {entry}"),
        None => info!("net: transfer pending → map {map_id}"),
    }
    let info = benilla_session::net::PendingTransferInfo {
        map_id,
        transport_entry,
        transport_map,
    };
    pending.0 = Some(info);
    info
}

/// `SMSG_TRANSFER_ABORTED`: clears the latch; [`crate::windows::transfer`] shows the refusal.
fn transfer_aborted(map: u32, reason: u8, pending: &mut PendingTransfer) {
    warn!("net: transfer to map {map} aborted (reason {reason})");
    pending.0 = None;
}

/// `SMSG_NEW_WORLD`/`SMSG_LOGIN_VERIFY_WORLD`: drops every tracked object, then hands the app
/// the destination. A transport whose timetable touches the new map is spared, so a ridden boat
/// sails through the map change and the server's re-create refreshes it in place.
fn worldport(
    map_id: u32,
    position: [f32; 3],
    orientation: f32,
    needs_ack: bool,
    commands: &mut Commands,
    index: &mut GuidIndex,
    pending: &mut PendingTransfer,
    transports: &Query<&crate::game_world::transport::Transport>,
    worldports: &mut MessageWriter<WorldportMessage>,
) {
    let mut disabled = Vec::new();
    index.0.retain(|guid, e| {
        if transports.get(*e).is_ok_and(|t| t.touches_map(map_id)) {
            // info, not debug: rare, and the crossing depends on it firing for the ridden boat.
            info!("worldport: sparing transport {guid:#x} (its path touches map {map_id})");
            return true;
        }
        commands.entity(*e).try_despawn();
        disabled.push(*guid);
        false
    });
    // Each object left behind is disabled, which clears its unit's threat list (`0x73509e`),
    // destroys a totem slot its unit holds (`0x73574a`) and zeroes the mover global naming it
    // (`0x7351c8`).
    commands.queue(move |world: &mut World| {
        for guid in disabled {
            crate::windows::threat::unit_disabled(world, guid);
            crate::windows::totem::unit_disabled(world, guid);
            crate::units::vehicle::mover_disabled(world, guid);
            crate::units::vehicle::unlist(world, guid);
            crate::game_world::outdoor_pvp::object_disabled(world, guid);
        }
        crate::player::movement_destroyed(world);
    });
    let announced = pending.0.take();
    if let Some(p) = announced {
        // vmangos pairs every NEW_WORLD with a same-map TRANSFER_PENDING; a mismatch only warns.
        if p.map_id != map_id {
            warn!(
                "worldport: NEW_WORLD map {map_id} ≠ announced transfer map {} — using {map_id}",
                p.map_id
            );
        }
    }
    let transport_entry = announced.and_then(|p| p.transport_entry);
    worldports.write(WorldportMessage {
        map_id,
        position,
        orientation,
        needs_ack,
        transport_entry,
    });
}

/// `SMSG_LOGIN_SETTIMESPEED`: the game clock that drives day/night lighting and the calendar.
fn time_speed(
    hours: u8,
    minutes: u8,
    day_serial: u32,
    timescale: f32,
    (packed, zone): (u32, i32),
    server_time: &mut ServerTime,
) {
    if server_time.0.is_none() {
        info!("net: server game-time {hours:02}:{minutes:02} (drives lighting)");
    }
    let clock = GameTime::new(hours, minutes, day_serial, timescale).dated(packed, zone);
    server_time.1 = clock.timescale();
    server_time.0 = Some(clock);
}

/// `SMSG_GAMETIME_SET` sets the clock to the packet's time (`0x7e2bb0`), `SMSG_GAMETIME_UPDATE`
/// syncs it, never back (`0x7e2a37`); both run at the speed the clock holds.
fn game_time(clock: GameClock, sync: bool, server_time: &mut ServerTime) {
    debug!(
        "net: server game-time {} to {:02}:{:02}",
        if sync { "synced" } else { "set" },
        clock.hours,
        clock.minutes
    );
    let next = GameTime::new(clock.hours, clock.minutes, clock.day_serial, server_time.1)
        .dated(clock.packed, clock.zone);
    server_time.0 = Some(match &server_time.0 {
        Some(now) if sync => now.synced(next),
        _ => next,
    });
}

/// `SMSG_GAMESPEED_SET`: the clock runs on from its current time at the new speed, which a clock
/// set later keeps (`0x7e2893`).
fn game_speed(timescale: f32, server_time: &mut ServerTime) {
    let timescale = timescale.clamp(GameTime::MIN_SPEED, GameTime::MAX_SPEED);
    server_time.1 = timescale;
    if let Some(clock) = server_time.0.as_mut() {
        clock.set_timescale(timescale);
    }
}

/// `SMSG_QUERY_TIME_RESPONSE`: the server wall clock that absolute descriptor stamps (the
/// timed-quest timer) are dated in; its skew against ours is logged once per session.
fn server_unix_time(unix_time: u32, reset_in: u32, clock: &mut ServerWallClock) {
    if !clock.is_set() {
        let local = benilla_ui::civil::unix_seconds();
        info!(
            "net: server wall clock {unix_time} (local clock differs by {}s)",
            local - i64::from(unix_time)
        );
    }
    clock.sample(unix_time, reset_in);
}

/// The dropped-packet tally: counts each drop and logs an opcode's first drop at info, one line
/// per opcode per run.
fn packet_dropped(opcode: u16, unparseable: bool, dropped: &mut DroppedOpcodes) {
    let tally = dropped.0.entry(opcode).or_default();
    if tally.unknown + tally.unparseable == 0 {
        info!(
            "net: dropped packet {opcode:#06x} ({}) — {} (first occurrence; tallying)",
            benilla_protocol::messages::opcode_name(opcode).unwrap_or("?"),
            if unparseable {
                "parser errored"
            } else {
                "no parser"
            },
        );
    }
    if unparseable {
        tally.unparseable += 1;
    } else {
        tally.unknown += 1;
    }
}

#[cfg(test)]
mod logout_order_tests {
    use crate::net::handlers::NetHandlers;
    use benilla_protocol::SessionEventKind;

    /// `0x6b2180`: the in-game flag clears (`0x6b218e`), the game's destroy runs (`0x6b21b0`),
    /// then the pending byte clears (`0x6b21bf`) and a quit closes (`0x6b21cb`).
    #[test]
    fn the_logout_completion_runs_head_destroy_then_tail() {
        let app = crate::game_plugins::schedule_tests::headless_client();
        let names =
            app.world().resource::<NetHandlers>().census()[&SessionEventKind::LoggedOut].clone();
        let at = |name: &str| {
            names
                .iter()
                .position(|n| n.ends_with(&format!("::{name}")))
                .unwrap_or_else(|| panic!("{name} not among {names:?}"))
        };
        assert!(at("on_logout_head") < at("on_logged_out"), "{names:?}");
        assert!(at("on_logged_out") < at("on_logout_tail"), "{names:?}");
    }
}

#[cfg(test)]
mod game_clock_tests {
    use super::*;

    fn clock(hours: u8, minutes: u8) -> GameClock {
        GameClock::new(((hours as u32) << 6) | minutes as u32, 0)
    }

    /// `SMSG_GAMETIME_SET` and `SMSG_GAMETIME_UPDATE` move the time and keep the speed.
    #[test]
    fn a_game_time_keeps_the_running_speed() {
        for sync in [false, true] {
            let mut server_time = ServerTime(Some(GameTime::new(6, 0, 0, 0.5)), 0.5);
            game_time(clock(21, 15), sync, &mut server_time);
            let now = server_time.0.unwrap();
            assert_eq!(now.timescale(), 0.5);
            assert!((21 * 60 + 15..21 * 60 + 17).contains(&now.minute_of_day()));
        }
    }

    /// A set goes back to the packet's time; a sync holds a clock that is ahead.
    #[test]
    fn a_set_runs_back_and_a_sync_holds() {
        let ahead = || {
            ServerTime(
                Some(GameTime::new(14, 5, 0, GameTime::MIN_SPEED)),
                GameTime::MIN_SPEED,
            )
        };
        let mut server_time = ahead();
        game_time(clock(14, 2), false, &mut server_time);
        assert_eq!(server_time.0.unwrap().minute_of_day(), 14 * 60 + 2);
        let mut server_time = ahead();
        game_time(clock(14, 2), true, &mut server_time);
        assert_eq!(server_time.0.unwrap().minute_of_day(), 14 * 60 + 5);
    }

    /// A speed before any time is kept for the time that follows; with none, the clock's 1/60.
    #[test]
    fn a_clock_packet_before_settimespeed() {
        let mut server_time = ServerTime::default();
        game_time(clock(8, 0), false, &mut server_time);
        assert_eq!(server_time.0.unwrap().timescale(), GameTime::MIN_SPEED);
        let mut server_time = ServerTime::default();
        game_speed(2.0, &mut server_time);
        assert!(server_time.0.is_none());
        game_time(clock(8, 0), true, &mut server_time);
        assert_eq!(server_time.0.unwrap().timescale(), 2.0);
    }

    /// `SMSG_GAMESPEED_SET` sets the speed of the running clock, clamped (`0x76cfa0`).
    #[test]
    fn a_game_speed_sets_the_running_clock() {
        let mut server_time = ServerTime(
            Some(GameTime::new(6, 0, 0, GameTime::MIN_SPEED)),
            GameTime::MIN_SPEED,
        );
        game_speed(0.25, &mut server_time);
        assert_eq!(server_time.0.unwrap().timescale(), 0.25);
        game_speed(0.0, &mut server_time);
        assert_eq!(server_time.0.unwrap().timescale(), GameTime::MIN_SPEED);
        assert_eq!(server_time.1, GameTime::MIN_SPEED);
    }
}

#[cfg(test)]
mod knock_back_tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    const ME: u64 = 0x7;
    const EYE: u64 = 0xF130_006F_5F29_221A;

    fn knocked(guid: u64, active_mover: Option<u64>) -> usize {
        let mut world = World::new();
        world.init_resource::<Messages<KnockBackMessage>>();
        world
            .run_system_once(
                move |mut out: MessageWriter<KnockBackMessage>, mut commands: Commands| {
                    knock_back(
                        guid,
                        1,
                        JumpInfo::default(),
                        &SelfGuid(Some(ME)),
                        active_mover,
                        &mut Default::default(),
                        &mut out,
                        &mut commands,
                    );
                },
            )
            .unwrap();
        world.resource::<Messages<KnockBackMessage>>().len()
    }

    /// `0x72d1b0` launches the unit named: our body, or the unit we drive.
    #[test]
    fn a_knockback_lands_on_our_body_or_the_unit_we_drive() {
        assert_eq!(knocked(ME, Some(ME)), 1);
        assert_eq!(knocked(EYE, Some(EYE)), 1, "a possessed mover is launched");
        assert_eq!(
            knocked(EYE, Some(ME)),
            0,
            "a unit we only watch is not ours to fly"
        );
    }

    /// The mover global after a knockback, or a teleport, naming our body arrives while `EYE` is
    /// the mover.
    fn mover_after(teleported: bool) -> u64 {
        let mut world = World::new();
        world.init_resource::<Messages<KnockBackMessage>>();
        world.init_resource::<Messages<TeleportMessage>>();
        world.insert_resource(crate::units::vehicle::MoverGlobal(EYE));
        world
            .run_system_once(
                move |mut knocks: MessageWriter<KnockBackMessage>,
                      mut teleports: MessageWriter<TeleportMessage>,
                      mut commands: Commands| {
                    if teleported {
                        teleport(
                            ME,
                            1,
                            [0.0; 3],
                            None,
                            0.0,
                            &SelfGuid(Some(ME)),
                            &mut Default::default(),
                            &mut teleports,
                            &mut commands,
                        );
                    } else {
                        knock_back(
                            ME,
                            1,
                            JumpInfo::default(),
                            &SelfGuid(Some(ME)),
                            Some(EYE),
                            &mut Default::default(),
                            &mut knocks,
                            &mut commands,
                        );
                    }
                },
            )
            .unwrap();
        world.resource::<crate::units::vehicle::MoverGlobal>().0
    }

    /// A knockback or a teleport naming our body while another unit is the mover makes our body
    /// the mover before its launch or its snap (`0x72d291`, `0x72d32e`).
    #[test]
    fn a_launch_or_a_teleport_on_our_body_makes_it_the_mover() {
        assert_eq!(mover_after(false), ME, "the knockback");
        assert_eq!(mover_after(true), ME, "the teleport");
    }
}

#[cfg(test)]
mod worldport_tests {
    use super::*;
    use crate::player::move_queue::{MoveEvent, Queued};
    use bevy::ecs::system::RunSystemOnce;

    /// The worldport destroys every object and the movement with it (`0x4d6750` at `0x403ba7`,
    /// `0x6f0c30` at `0x403b87`): an event our mover queued before it never runs after it.
    #[test]
    fn a_worldport_empties_the_movers_queue() {
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.init_resource::<PendingTransfer>();
        world.init_resource::<Messages<WorldportMessage>>();
        world.init_resource::<crate::player::Player>();
        world
            .resource_mut::<crate::player::Player>()
            .driven
            .queue
            .enqueue(Queued {
                time: 5,
                event: MoveEvent::Start { forward: true },
            });
        world
            .run_system_once(
                |mut commands: Commands,
                 mut index: ResMut<GuidIndex>,
                 mut pending: ResMut<PendingTransfer>,
                 transports: Query<&crate::game_world::transport::Transport>,
                 mut out: MessageWriter<WorldportMessage>| {
                    worldport(
                        571,
                        [0.0; 3],
                        0.0,
                        true,
                        &mut commands,
                        &mut index,
                        &mut pending,
                        &transports,
                        &mut out,
                    );
                },
            )
            .unwrap();
        assert!(world
            .resource::<crate::player::Player>()
            .driven
            .queue
            .is_empty());
    }

    /// The mover's object is disabled with every other at the worldport, which zeroes the mover
    /// global (`0x7351c8`); our player's create on the new map stores it again (`0x717c50`).
    #[test]
    fn a_worldport_zeroes_the_mover_global() {
        const EYE: u64 = 0xF130_006F_5F29_221A;
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        world.init_resource::<PendingTransfer>();
        world.init_resource::<Messages<WorldportMessage>>();
        world.insert_resource(crate::units::vehicle::MoverGlobal(EYE));
        let e = world.spawn_empty().id();
        world.resource_mut::<GuidIndex>().0.insert(EYE, e);
        world
            .run_system_once(
                |mut commands: Commands,
                 mut index: ResMut<GuidIndex>,
                 mut pending: ResMut<PendingTransfer>,
                 transports: Query<&crate::game_world::transport::Transport>,
                 mut out: MessageWriter<WorldportMessage>| {
                    worldport(
                        571,
                        [0.0; 3],
                        0.0,
                        true,
                        &mut commands,
                        &mut index,
                        &mut pending,
                        &transports,
                        &mut out,
                    );
                },
            )
            .unwrap();
        assert_eq!(world.resource::<crate::units::vehicle::MoverGlobal>().0, 0);
    }
}

#[cfg(test)]
mod teardown_tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    /// One teardown of `end` over a session in the world as guid 7, whose avatar is spawned:
    /// whether the self guid survived and the reason the select screen would show.
    fn teardown(end: benilla_protocol::SessionEnd) -> (Option<u64>, Option<String>, bool) {
        let mut app = App::new();
        app.init_resource::<GuidIndex>()
            .insert_resource(SelfGuid(Some(7)))
            .init_resource::<NetStatus>()
            .init_resource::<NameCache>()
            .init_resource::<Items>()
            .init_resource::<crate::spell::Cooldowns>()
            .init_resource::<PendingTransfer>()
            .add_message::<DisconnectedMessage>();
        let avatar = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(7, avatar);
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands,
                      mut index: ResMut<GuidIndex>,
                      mut self_guid: ResMut<SelfGuid>,
                      mut status: ResMut<NetStatus>,
                      mut names: ResMut<NameCache>,
                      mut items: ResMut<Items>,
                      mut cooldowns: ResMut<crate::spell::Cooldowns>,
                      mut transfer: ResMut<PendingTransfer>,
                      mut out: MessageWriter<DisconnectedMessage>| {
                    disconnected(
                        "character login refused".into(),
                        end,
                        0,
                        &mut commands,
                        &mut index,
                        &mut self_guid,
                        &mut status,
                        &mut names,
                        &mut items,
                        &mut cooldowns,
                        &mut transfer,
                        &mut out,
                    );
                },
            )
            .unwrap();
        (
            app.world().resource::<SelfGuid>().0,
            app.world().resource::<NetStatus>().last_reason.clone(),
            app.world().get_entity(avatar).is_ok(),
        )
    }

    /// A refused login (or a logout) ends the character with the link kept: the self guid goes as
    /// on a logout, and no failure is left for character select to show as "Server down".
    #[test]
    fn a_teardown_on_a_kept_link_ends_the_character_and_reports_no_failure() {
        let (guid, reason, avatar) = teardown(benilla_protocol::SessionEnd::LoggedOut);
        assert_eq!(guid, None, "the refused character's guid outlived it");
        assert_eq!(reason, None, "a kept link is no failure");
        assert!(!avatar);
    }

    /// An unattended run's lost link keeps the avatar for the reconnect, and its reason.
    #[test]
    fn a_reconnectable_loss_keeps_the_avatar_and_its_reason() {
        let _lock = crate::host::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _decl = crate::host::local_state::test_env::EnvGuard::set("WOW_UNATTENDED", "1");
        let (guid, reason, avatar) = teardown(benilla_protocol::SessionEnd::Lost);
        assert_eq!(guid, Some(7));
        assert!(reason.is_some());
        assert!(avatar);
    }
}

#[cfg(test)]
mod worldport_gate_tests {
    use super::*;

    fn port(map_id: u32, needs_ack: bool) -> SessionEvent {
        SessionEvent::Worldport {
            map_id,
            position: [0.0; 3],
            orientation: 0.0,
            needs_ack,
        }
    }

    /// Both handlers drop a map with no `Map.dbc` row unloaded (`0x403da5`, `0x403e81`), and a port arms its load even for the object manager's own map (`0x403dcb`): only the verify gates on the map (`0x403e37`, pinned in the barber characterization). Skips without data.
    #[test]
    fn a_port_loads_only_a_known_map() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let maps = benilla_formats::load_map_catalog(&mut chain).expect("Map.dbc");
        let mut world = World::new();
        world.insert_resource(benilla_assets::MapCatalogRes(maps));
        let armed = |world: &World| {
            world
                .get_resource::<NewWorldLoad>()
                .is_some_and(|l| l.0.is_some())
        };

        world
            .run_system_cached_with(on_worldport, port(9999, true))
            .unwrap();
        assert!(!armed(&world), "an unknown map arms no load");
        world
            .run_system_cached_with(on_worldport, port(9999, false))
            .unwrap();
        assert!(world.get_resource::<LoadedMap>().is_none(), "nor loads one");

        world.insert_resource(LoadedMap(Some(1)));
        world
            .run_system_cached_with(on_worldport, port(1, true))
            .unwrap();
        assert!(
            armed(&world),
            "a port to the map we are on still arms its load"
        );
    }
}

#[cfg(test)]
mod control_flag_tests;

#[cfg(test)]
mod leave_link_tests {
    use super::*;
    use benilla_session::char_select::ClientState;
    use benilla_session::net::ClientCommand;

    /// The writer is given up once per ended session, and only past `OnExit(InWorld)`.
    #[test]
    fn the_link_is_left_once_the_world_state_is_gone() {
        for refused in [false, true] {
            let (tx, rx) = crossbeam_channel::unbounded();
            let mut app = App::new();
            app.add_plugins(bevy::state::app::StatesPlugin)
                .insert_state(ClientState::InWorld)
                .add_message::<LoggedOutMessage>()
                .add_message::<CharacterLoginFailedMessage>()
                .insert_resource(NetCommands(tx))
                .add_systems(Last, leave_link);
            app.update();
            if refused {
                app.world_mut()
                    .write_message(CharacterLoginFailedMessage { result: 1 });
            } else {
                app.world_mut().write_message(LoggedOutMessage);
            }
            app.update();
            assert!(rx.try_recv().is_err(), "the world is not left yet");
            app.world_mut()
                .resource_mut::<NextState<ClientState>>()
                .set(ClientState::CharSelect);
            app.update();
            assert!(matches!(rx.try_recv(), Ok(ClientCommand::LeftWorld)));
            app.update();
            assert!(rx.try_recv().is_err(), "once");
        }
    }
}
