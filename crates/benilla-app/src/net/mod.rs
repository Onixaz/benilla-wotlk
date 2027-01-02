//! The network-to-ECS bridge. A read thread owns the blocking [`WorldSession`] and streams
//! [`SessionEvent`]s; a write thread drains [`ClientCommand`]s. [`apply_net_updates`] turns the
//! events into real entities keyed by [`Guid`] through [`GuidIndex`]; movement paths become
//! [`Spline`]s, the server clock [`ServerTime`], one-shot directives Bevy [`Message`]s.
//!
//! It runs in [`WorldStage::Net`], before `Input`, so a server teleport snaps, streams and covers
//! in one frame. Coordinates cross from WoW into Bevy space here (`wow_to_bevy`).

use benilla_session::net::{
    population_pulse, publish_world_time, AccountExpansion, AddonInfoReply, AiReactionMessage,
    BillingTimeRested, ChannelChanged, CharActionResultMessage, CharListMessage, CharPick,
    ClientCommand, ControlFlag, DrivenCreate, DrivenMove, DroppedOpcodes, EmoteMessage,
    EnteredWorldMessage, FieldChanged, ForcedMoveArrivals, GuidIndex, HomeBind, KickReason,
    KnockBackMessage, LoginAbandon, LoginFailedMessage, LoginQueuedMessage, LoginStageMessage,
    LoginSubmit, MoveModeMessage, NetCommands, NetEvents, NetOffline, NetStatus, ObjectStore,
    PendingTransfer, PetDismissSoundMessage, PetTalkMessage, PingShared, PlayedClock,
    Proficiencies, RealmChoice, RealmListMessage, Reputations, RosterFailedMessage, RosterPolicy,
    SelfCreateMover, SelfGuid, SelfMoveMessage, SelfPlayer, ServerSaidMessage, ServerSoundMessage,
    ServerTime, ServerWallClock, SpeedChangeMessage, TeleportMessage, WorldAuthMessage,
    WorldportMessage,
};

use benilla_protocol::ObjectFields;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_world::schedule::WorldStage;

mod apply;
pub(crate) mod handlers;
pub(crate) mod io;
mod motion;
mod objects;
mod parked;
pub(crate) mod warden;
pub(crate) use motion::{flush_relay, leave_transport, store_queued_speeds};
#[cfg(test)]
pub(crate) use motion::{PendingMove, RelayMove, WatchedBody};
pub(crate) use objects::{run_monster_move, tear_down, STAND_STATE_DEAD, UNIT_FLAG2_FEIGN_DEATH};
pub(crate) use parked::ParkedObjects;
pub(crate) use world::{clear_world_state, reset_phase_mask};
mod session;
mod world;
pub(crate) use session::{
    clear_forced_reactions, control_flag_half, drop_every_object, new_world_load_due,
    run_new_world_load, LoadedMap,
};

pub(crate) use apply::{apply_net_updates, tag_self_player};
pub(crate) use handlers::NetHandlerApp;

use motion::{
    mark_spline_drowns, mark_swimming_creatures, move_remote_units, move_spline_units,
    sample_splines,
};
// `pub(crate)`: `creature_anim` reads the shuffle latch it produces, and a test runs both.
pub(crate) use motion::{
    apply_walk_end_facing, drive_display_facing, facing_bearing, turn_into_frame, DisplayFacing,
    FacingHold, WalkEndFacing,
};
pub(crate) use motion::{
    body_monster_move, created_path, gravity_state_changed, path_gait, PathGait, UnitBody,
};
pub(crate) use motion::{
    jump_seed, keep_relayed_word, CreatureSwimming, FacingStep, MonsterMoveCue, MoveEventCue,
    RemoteBody, RemoteMotion, Spline, SplineStopped, SwimFlyTransition, UnitMoveModes,
};

/// The net subsystem: spawns the background IO threads and drives the per-frame event drain.
pub(crate) struct NetPlugin {
    /// `false` in capture mode ([`crate::dev::capture`]): the channels exist, sends are no-ops, and
    /// no IO thread runs.
    pub(crate) connect: bool,
}

impl Plugin for NetPlugin {
    fn build(&self, app: &mut App) {
        // The release-on-enter for the ask-once caches this plugin owns.
        crate::runtime::query_cache::register::<crate::units::names::NameCache>(app);
        crate::runtime::query_cache::register::<crate::game_world::go_templates::GameObjectTemplates>(
            app,
        );
        crate::runtime::query_cache::register::<crate::items::Items>(app);
        let handles = io::spawn_net(self.connect);
        if !self.connect {
            app.insert_resource(NetOffline);
        }
        // The clock the packets set (`SMSG_LOGIN_SETTIMESPEED` in its handler), handed to the day
        // and night the paint's world update reads (`0x4f8410` at `0x4fa820`).
        app.add_systems(
            Update,
            publish_world_time.in_set(crate::game_loop::NetStep::Handlers),
        );
        world::register(app);
        session::register(app);
        objects::register(app);
        crate::units::names::net::register(app);
        app.insert_resource(NetEvents(handles.events))
            .insert_resource(NetCommands(handles.commands))
            .insert_resource(CharPick(handles.pick))
            .insert_resource(RealmChoice(handles.realm))
            .insert_resource(RosterPolicy(handles.screen_asks_roster))
            .insert_resource(LoginSubmit(handles.login))
            .insert_resource(LoginAbandon(handles.login_abandon))
            .insert_resource(PingShared(handles.ping))
            .init_resource::<GuidIndex>()
            .init_resource::<ParkedObjects>()
            .init_resource::<SelfGuid>()
            .init_resource::<ForcedMoveArrivals>()
            .init_resource::<AddonInfoReply>()
            .init_resource::<AccountExpansion>()
            .init_resource::<BillingTimeRested>()
            .init_resource::<PendingTransfer>()
            .init_resource::<KickReason>()
            .init_resource::<NetStatus>()
            .init_resource::<DroppedOpcodes>()
            .init_resource::<ServerTime>()
            .init_resource::<ServerWallClock>()
            .init_resource::<Reputations>()
            .init_resource::<HomeBind>()
            .init_resource::<PlayedClock>()
            .init_resource::<Proficiencies>()
            .init_resource::<ControlFlag>()
            .init_resource::<crate::units::names::NameCache>()
            .init_resource::<crate::units::names::NameWaits>()
            .init_resource::<crate::game_world::go_templates::GameObjectTemplates>()
            .init_resource::<crate::items::Items>()
            .init_non_send_resource::<crate::items::RecordWaits>()
            .init_resource::<crate::game_world::world_state::WorldStates>()
            .add_message::<TeleportMessage>()
            .add_message::<FieldChanged>()
            .add_message::<ChannelChanged>()
            .add_message::<SelfMoveMessage>()
            .add_message::<DrivenMove>()
            .add_message::<DrivenCreate>()
            .add_message::<SelfCreateMover>()
            .add_message::<SpeedChangeMessage>()
            .add_message::<MoveModeMessage>()
            .add_message::<KnockBackMessage>()
            .add_message::<ServerSoundMessage>()
            .add_message::<EmoteMessage>()
            .add_message::<AiReactionMessage>()
            .add_message::<PetTalkMessage>()
            .add_message::<PetDismissSoundMessage>()
            .add_message::<WorldportMessage>()
            .add_message::<RealmListMessage>()
            .add_message::<CharListMessage>()
            .add_message::<WorldAuthMessage>()
            .add_message::<RosterFailedMessage>()
            .add_message::<CharActionResultMessage>()
            .add_message::<EnteredWorldMessage>()
            .add_message::<ServerSaidMessage>()
            .add_message::<LoginStageMessage>()
            .add_message::<LoginQueuedMessage>()
            .add_message::<LoginFailedMessage>()
            .add_message::<DisconnectedMessage>()
            .add_systems(
                Update,
                (
                    apply_net_updates,
                    tag_self_player,
                    // A flyer bound under liquid drowns when it dies (`0x73af80`).
                    mark_spline_drowns,
                )
                    .chain()
                    .in_set(WorldStage::Net),
            )
            // The units' display facing, in the world update after its tail (`0x739630` at
            // `0x4fabb7`).
            .add_systems(
                Update,
                drive_display_facing.in_set(crate::game_loop::WorldStep::Facing),
            )
            // The movement idle moves the units (`0x6f13e0` at `0x6f14cc`) after the transports
            // (`0x6f14ae`), so the poll's handlers read them where the last frame left them. First
            // the swim verbs the last update's decisions queued (`0x6f0bba`, `0x6efed2`), from the
            // water at the feet, and the deck paths, whose places the riders compose from.
            .add_systems(
                crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
                (mark_swimming_creatures, sample_splines)
                    .chain()
                    .after(crate::game_world::transport::tick_transports)
                    .before(crate::game_world::transport::compose_riders),
            )
            // Then other players through the frame's update, on their relayed statuses, the
            // server-moved units along their paths, and the final facing of each walk that ended
            // (`0x6eb0b0`).
            .add_systems(
                crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
                (move_remote_units, move_spline_units, apply_walk_end_facing)
                    .chain()
                    .after(crate::game_world::transport::ground_deck_riders)
                    .before(WorldStage::Input),
            )
            .add_systems(
                Startup,
                motion::load_chase_rates.after(benilla_assets::AssetSet::Open),
            )
            // The swim decisions hand their dry branches to the splash; a frame begins with none,
            // so they never pile up where no splash takes them.
            .init_resource::<crate::player::DryDecisions>()
            .add_systems(First, |mut dry: ResMut<crate::player::DryDecisions>| {
                if !dry.0.is_empty() {
                    dry.0.clear();
                }
            });
    }
}

/// Trace tag `pop`'s line, which the dev build registers when the tag is traced.
pub(crate) fn population_systems(app: &mut App) {
    app.add_systems(
        Update,
        // The count the frame's packets left.
        population_pulse.in_set(crate::game_loop::NetStep::Handlers),
    );
}

// ── ECS state: components ────────────────────────────────────────────────────────────────────────

// A component only streamed entities carry is a sparse set, past the spawn's own three (`Guid`,
// `NetEntity`, `ObjectStore`): each dense one gained in a new order mints a table, an empty
// table outlives every unit that made it, and every dense query walks them all.

// ── ECS state: resources ─────────────────────────────────────────────────────────────────────────

/// Our create's tail (`0x6e8186`): our object tagged ours, the played-time ask (`0x6e6e27`) and the
/// active-mover send (`0x6e8160` -> `0x513880`), then the UI's world entry (`0x528010`) in the step,
/// ahead of every later packet; with no in-game UI up yet (12340's UI init always comes first) only
/// its pet step runs here, and the UI init's end runs the entry (`0x52ae84`).
pub(crate) fn enter_world_at_create(world: &mut World, guid: u64) {
    let me = world
        .get_resource::<GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied());
    if let Some(me) = me {
        world.entity_mut(me).insert(SelfPlayer);
    }
    // A create's world entry runs outside any UI reload (`0xbd0790` clear).
    if let Some(mut reload) = world.get_resource_mut::<crate::frames::lifecycle::ReloadEntry>() {
        reload.0 = false;
    }
    if benilla_assets::trace::enabled() {
        benilla_assets::trace::line(
            "mvr",
            &format!("SET_ACTIVE_MOVER guid={guid:#x} (self create)"),
        );
    }
    // The player's constructor unseeds the played clock (`0x6e6dfe`), so it reads 0 until this
    // player's answer (`0x6cf443`), then seeds it with an unshown ask (`0x6e6e27`), ahead of the mover.
    if let Some(mut clock) = world.get_resource_mut::<PlayedClock>() {
        clock.0 = None;
    }
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(ClientCommand::PlayedTime { show: false });
        let _ = net.0.send(ClientCommand::SetActiveMover { guid });
    }
    if crate::ui_host::script::ingame_ui_up_in(world) {
        crate::frames::unit::world_entry(world);
        return;
    }
    let stepped = world.contains_resource::<crate::frames::pet::possess::WorldEntryPetStep>();
    if let Some(me) = me.filter(|_| stepped) {
        crate::frames::pet::possess::world_entry_at_create(world, me);
    }
}

/// The streamed objects, whatever the kind, with their descriptor stores, our own player, and an
/// item's countdown cells. Read-only. The by-guid lookups are the object manager's.
#[derive(SystemParam)]
pub struct Objects<'w, 's> {
    index: Res<'w, GuidIndex>,
    stores: Query<'w, 's, &'static ObjectStore>,
    countdowns: Query<'w, 's, &'static crate::items::Countdowns>,
    me: Query<'w, 's, Entity, With<SelfPlayer>>,
}

impl Objects<'_, '_> {
    /// The entity behind a guid, if streamed, as the object manager's guid lookup finds it.
    pub fn entity(&self, guid: u64) -> Option<Entity> {
        self.index.0.get(&guid).copied()
    }

    /// A streamed object's merged descriptor fields, found as the reference does, by guid.
    pub fn object(&self, guid: u64) -> Option<&ObjectFields> {
        self.store(guid).map(|s| &s.0)
    }

    /// A streamed object's descriptor store by guid.
    pub(crate) fn store(&self, guid: u64) -> Option<&ObjectStore> {
        self.index
            .0
            .get(&guid)
            .and_then(|&e| self.stores.get(e).ok())
    }

    /// Every streamed object, items included.
    pub fn iter(&self) -> impl Iterator<Item = (u64, Entity, &ObjectFields)> + '_ {
        self.index
            .0
            .iter()
            .filter_map(|(&guid, &e)| Some((guid, e, &self.stores.get(e).ok()?.0)))
    }

    /// Our own player, once in the world.
    pub fn player(&self) -> Option<Entity> {
        self.me.single().ok()
    }

    /// Our own player's descriptor fields, once in the world.
    pub fn player_object(&self) -> Option<&ObjectFields> {
        self.player()
            .and_then(|e| self.stores.get(e).ok())
            .map(|s| &s.0)
    }

    /// Our own player's descriptor store, once in the world.
    pub(crate) fn player_store(&self) -> Option<&ObjectStore> {
        self.player().and_then(|e| self.stores.get(e).ok())
    }

    /// An item object's countdown cells.
    pub(crate) fn countdowns(&self, guid: u64) -> Option<&crate::items::Countdowns> {
        self.index
            .0
            .get(&guid)
            .and_then(|&e| self.countdowns.get(e).ok())
    }
}

// ── Outbound commands + one-shot inbound events ──────────────────────────────────────────────────

/// The world session ended. After a logout or a refused character login ([`SessionEnd::LoggedOut`](
/// benilla_protocol::SessionEnd::LoggedOut)) the IO thread is back at character select on the
/// same link; after a loss, at its pre-logon park.
#[derive(Message, Clone)]
pub(crate) struct DisconnectedMessage {
    pub(crate) reason: String,
    pub(crate) end: benilla_protocol::SessionEnd,
    /// The reference's `DISCONNECTED_FROM_SERVER`: back at the account screen, nothing retried.
    /// Decided once in [`Self::new`], so its readers (the destroy, the screen, the credentials)
    /// cannot disagree.
    pub(crate) session_over: bool,
    /// The last [`KickReason`], `DISCONNECTED_FROM_SERVER`'s argument.
    pub(crate) kick_reason: u8,
}

impl DisconnectedMessage {
    /// `session_over` is false after a logout (the link is kept and character select is what the
    /// player asked for) and in a run declared unattended ([`crate::runtime::run_mode::unattended`]), which reconnects. Not the
    /// login env vars: a person's launch line sets them too, and a reconnect would take the
    /// account back from whoever displaced us.
    pub(crate) fn new(reason: String, end: benilla_protocol::SessionEnd) -> Self {
        let session_over =
            end == benilla_protocol::SessionEnd::Lost && !crate::runtime::run_mode::unattended();
        Self {
            reason,
            end,
            session_over,
            kick_reason: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_session::net::Guid;

    /// Login env vars alone do not make a run unattended: a person's launch line sets them too.
    #[test]
    fn a_kick_ends_the_session_unless_the_run_declared_itself_driverless() {
        use crate::runtime::local_state::test_env::{EnvGuard, ENV_LOCK};
        let _lock = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let lost = || {
            DisconnectedMessage::new("kicked".into(), benilla_protocol::SessionEnd::Lost)
                .session_over
        };

        // Credentials in the environment and nothing declared: a person, so the session is over.
        let _user = EnvGuard::set("WOW_USER", "player");
        let _pass = EnvGuard::set("WOW_PASS", "secret");
        let _char = EnvGuard::set("WOW_CHAR", "Hero");
        let _decl = EnvGuard::unset("WOW_UNATTENDED");
        let _cap = EnvGuard::unset("WOW_CAPTURE");
        let _rig = EnvGuard::unset("WOW_RIG");
        assert!(lost(), "the reported regression: this must be `true`");

        assert!(
            !DisconnectedMessage::new("bye".into(), benilla_protocol::SessionEnd::LoggedOut)
                .session_over
        );

        // A declared unattended run, a rig or a capture reconnects.
        {
            let _d = EnvGuard::set("WOW_UNATTENDED", "1");
            assert!(!lost(), "a declared probe still reconnects");
        }
        {
            let _r = EnvGuard::set("WOW_RIG", "at:229,0,0,0");
            assert!(!lost(), "a rig drives the body; it cannot be a person");
        }
        {
            let _c = EnvGuard::set("WOW_CAPTURE", "some-scenario");
            assert!(
                !lost(),
                "a capture authors the camera; it cannot be a person"
            );
        }
        assert!(lost(), "and the guards put every one of those back");
    }

    #[test]
    fn objects_lists_every_streamed_object_and_names_our_own() {
        use bevy::ecs::system::RunSystemOnce;
        const ME: u64 = 0x5E1F;
        const BOAR: u64 = 0xF130_0000_0000_0042;
        let mut world = World::new();
        world.init_resource::<GuidIndex>();
        let fields = |health| {
            ObjectStore(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_HEALTH,
                health,
            )]))
        };
        let me = world.spawn((SelfPlayer, Guid(ME), fields(256))).id();
        let boar = world.spawn((Guid(BOAR), fields(40))).id();
        world
            .resource_mut::<GuidIndex>()
            .0
            .extend([(ME, me), (BOAR, boar)]);
        let (listed, player) = world
            .run_system_once(|objects: Objects| {
                let mut listed: Vec<_> = objects
                    .iter()
                    .map(|(guid, e, f)| (guid, e, f.unit_health()))
                    .collect();
                listed.sort_by_key(|&(guid, ..)| guid);
                (listed, objects.player())
            })
            .unwrap();
        assert_eq!(listed, [(ME, me, Some(256)), (BOAR, boar, Some(40))]);
        assert_eq!(player, Some(me));
    }
}
