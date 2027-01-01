//! The network-to-ECS bridge. A read thread owns the blocking [`WorldSession`] and streams
//! [`SessionEvent`]s; a write thread drains [`ClientCommand`]s. [`apply_net_updates`] turns the
//! events into real entities keyed by [`Guid`] through [`GuidIndex`]; movement paths become
//! [`Spline`]s, the server clock [`ServerTime`], one-shot directives Bevy [`Message`]s.
//!
//! It runs in [`WorldStage::Net`], before `Input`, so a server teleport snaps, streams and covers
//! in one frame. Coordinates cross from WoW into Bevy space here (`wow_to_bevy`).

use crate::creature_anim::move_flags::MoveFlags;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use benilla_protocol::{
    messages::WhoRequest, EntityKind, JumpInfo, MoveMode, MoveSpeeds, ObjectFields, SessionEvent,
    SpeedKind, TransportPose,
};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use crossbeam_channel::{Receiver, Sender};

use benilla_world::schedule::WorldStage;

mod apply;
pub(crate) mod handlers;
pub(crate) mod io;
mod motion;
mod objects;
mod parked;
pub(crate) mod wire_audit;
pub(crate) use motion::{flush_relay, leave_transport};
pub(crate) use objects::{run_monster_move, tear_down, STAND_STATE_DEAD, UNIT_FLAG2_FEIGN_DEATH};
pub(crate) use parked::ParkedObjects;
pub(crate) use world::clear_world_state;
mod session;
mod world;
pub(crate) use session::{control_flag_half, LoadedMap};

pub(crate) use apply::{apply_net_updates, tag_self_player};
pub(crate) use handlers::NetHandlerApp;

pub(crate) use io::LoginRequest;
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
    jump_seed, CreatureSwimming, FacingStep, MonsterMoveCue, MoveEventCue, RemoteBody,
    RemoteMotion, Spline, SplineStopped, SwimFlyTransition, UnitMoveModes,
};

/// The net subsystem: spawns the background IO threads and drives the per-frame event drain.
pub(crate) struct NetPlugin {
    /// `false` in capture mode ([`crate::capture`]): the channels exist, sends are no-ops, and no
    /// IO thread runs.
    pub(crate) connect: bool,
}

/// This process has no IO thread ([`NetPlugin::connect`] false); `crate::preflight` announces it.
/// Not [`NetStatus`]'s `connected`, which a dropped connection also clears.
#[derive(Resource)]
pub(crate) struct NetOffline;

impl Plugin for NetPlugin {
    fn build(&self, app: &mut App) {
        // The release-on-enter for the ask-once caches this plugin owns.
        crate::query_cache::register::<crate::names::NameCache>(app);
        crate::query_cache::register::<crate::go_templates::GameObjectTemplates>(app);
        crate::query_cache::register::<crate::items::Items>(app);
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
        crate::names::net::register(app);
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
            .init_resource::<crate::names::NameCache>()
            .init_resource::<crate::names::NameWaits>()
            .init_resource::<crate::go_templates::GameObjectTemplates>()
            .init_resource::<crate::items::Items>()
            .init_non_send_resource::<crate::items::RecordWaits>()
            .init_resource::<crate::world_state::WorldStates>()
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
            .add_message::<TransferPendingMessage>()
            .add_message::<RealmListMessage>()
            .add_message::<CharListMessage>()
            .add_message::<WorldAuthMessage>()
            .add_message::<RosterFailedMessage>()
            .add_message::<CharActionResultMessage>()
            .add_message::<CharacterLoginFailedMessage>()
            .add_message::<EnteredWorldMessage>()
            .add_message::<ServerSaidMessage>()
            .add_message::<LoggedOutMessage>()
            .add_message::<LoginStageMessage>()
            .add_message::<LoginQueuedMessage>()
            .add_message::<LoginFailedMessage>()
            .add_message::<DisconnectedMessage>()
            .add_systems(
                Update,
                (
                    apply_net_updates,
                    tag_self_player,
                    sample_splines,
                    // Swim state from the water at the feet (the wire never carries it for
                    // creatures).
                    mark_swimming_creatures,
                    // A flyer bound under liquid drowns when it dies (`0x73af80`).
                    mark_spline_drowns,
                    // A finished walk's final facing becomes the pump's raw goal.
                    apply_walk_end_facing,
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
            // (`0x6f14ae`): other players through the frame's update, on their relayed statuses,
            // and the server-moved units along their paths.
            .add_systems(
                crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
                (move_remote_units, move_spline_units)
                    .chain()
                    .after(crate::transport::ground_deck_riders)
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

/// Trace tag `pop`: once a second, the count of entities in the object index, which shows whether
/// the world arrives after a teleport or waits for the server's ~20 s relocation timer.
fn population_pulse(index: Res<GuidIndex>, time: Res<Time>, mut last: Local<f32>) {
    let now = time.elapsed_secs();
    if now - *last < 1.0 {
        return;
    }
    *last = now;
    benilla_assets::trace::line("pop", &format!("net entities={}", index.0.len()));
}

// ── ECS state: components ────────────────────────────────────────────────────────────────────────

// A component only streamed entities carry is a sparse set, past the spawn's own three (`Guid`,
// `NetEntity`, `ObjectStore`): each dense one gained in a new order mints a table, an empty
// table outlives every unit that made it, and every dense query walks them all.

/// The server guid of a streamed entity.
#[derive(Component, Clone, Copy)]
pub(crate) struct Guid(pub(crate) u64);

/// A streamed entity's kind and display id, from which [`crate::entities`] builds its visual.
#[derive(Component, Clone, Copy)]
// The swim stamp rides in with the entity, so setting and clearing it moves no archetype.
// Its step moves its `Transform`, and the scene's pre-animate places it.
#[require(motion::SwimStamp, benilla_world::rig_anim::SceneMover)]
pub(crate) struct NetEntity {
    pub(crate) kind: EntityKind,
    pub(crate) display_id: Option<u32>,
    /// `OBJECT_FIELD_SCALE_X`, the wire's factor of the true scale; a unit multiplies its model
    /// scale in (`entities::model_scale`). A live change eases over 2 s with a cosine smoothstep,
    /// through `entities::live_display`.
    pub(crate) scale: f32,
}

/// A `CREATE_OBJECT2` creature or GameObject: the bool the reference's init takes, read once by its
/// first animation pass (`0x740054`, `0x70c370`).
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(crate) struct FreshSpawn;

/// A unit's movement speeds (yd/s) from its `LIVING` movement block. The animation selector runs
/// above 2x `walk`.
#[derive(Component, Clone, Copy)]
#[component(storage = "SparseSet")]
pub(crate) struct UnitSpeeds(pub(crate) MoveSpeeds);

/// A mover's speed from its move flags, as the movement object's current-speed getter picks it.
/// The order is the fact: no direction bit is 0; swimming first; then walk mode as
/// `min(walk, run)` even backward; then run, backward as `min(run_back, run)`. Each min is x87
/// `fcompp`, ties and NaN taking the forward field. 3.3.5a's base-speed getter (`0x987570`) counts
/// the vertical bits as moving and puts flight ahead of swim.
///
/// No zero-`walk` fallback: the constructor's zeroed speeds are never observable, since the
/// post-create apply applies our own speed block as it does a remote one.
pub(crate) fn current_speed(s: &MoveSpeeds, flags: MoveFlags) -> f32 {
    use crate::creature_anim::move_flags as f;
    if !flags.intersects(f::ANY_MOVE | f::ASCENDING | f::DESCENDING) {
        return 0.0;
    }
    if flags.intersects(f::FLYING) {
        return if flags.intersects(f::BACKWARD) {
            s.flight_back.min(s.flight)
        } else {
            s.flight
        };
    }
    if flags.intersects(f::SWIMMING) {
        return if flags.intersects(f::BACKWARD) {
            s.swim_back.min(s.swim)
        } else {
            s.swim
        };
    }
    if flags.intersects(f::WALKING) {
        return s.walk.min(s.run);
    }
    if flags.intersects(f::BACKWARD) {
        return s.run_back.min(s.run);
    }
    s.run
}

/// A streamed object's descriptor fields, seeded by the create block and merged with each
/// `Values` delta. Speeds and pose are movement-block data, not here.
#[derive(Component, Clone, Default)]
pub(crate) struct ObjectStore(pub(crate) ObjectFields);

impl ObjectStore {
    /// The verbs' unit lookup (`0x60c1f0`), type mask 8 (`0x60c21e`): a unit or a player, which
    /// share the unit block; a game object, corpse or item is not one.
    pub(crate) fn is_unit(&self) -> bool {
        use benilla_protocol::messages::ObjectType;
        matches!(
            self.0.object_type(),
            Some(ObjectType::Unit | ObjectType::Player)
        )
    }
}

/// One descriptor dword moved on a streamed object, the reference's field-mirror edge: the values
/// notifier diffs live against a shadow copy and passes the old value. A first create fires
/// nothing; a re-create of a live guid fires like a delta.
///
/// `kind` is the store's class from its create block, since a raw index differs per class (`36`
/// is a unit's `BYTES_0` and a corpse's `DYNAMIC_FLAGS`).
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FieldChanged {
    pub entity: Entity,
    pub guid: u64,
    pub kind: benilla_protocol::messages::ObjectType,
    pub index: u16,
    pub old: u32,
    pub new: u32,
}

impl FieldChanged {
    /// A unit-block edge: units and players share the UNIT block.
    pub fn is_unit(&self) -> bool {
        use benilla_protocol::messages::ObjectType;
        matches!(self.kind, ObjectType::Unit | ObjectType::Player)
    }
    /// The edge on one named unit field.
    pub fn unit_field(&self, index: u16) -> bool {
        self.is_unit() && self.index == index
    }
}

/// One run of 12340's handler on a unit's 12 bytes of channel object and channel spell
/// (`0x741f50`): once per update that moved any of them, with the old values (`0x73f4f0`).
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChannelChanged {
    pub entity: Entity,
    pub old_spell: u32,
    pub old_object: Option<u64>,
}

/// Merge a descriptor update into a store, emit its [`FieldChanged`] edges and report a unit's
/// [`ChannelChanged`]; the drain and the test harness share it.
pub(crate) fn merge_store_fields(
    store: &mut ObjectFields,
    delta: ObjectFields,
    entity: Entity,
    guid: u64,
    mut emit: impl FnMut(FieldChanged),
) -> Option<ChannelChanged> {
    use benilla_protocol::messages::ObjectType;
    let Some(kind) = store.created_as() else {
        // A bare delta with no create: nothing for the reference to notify on; the fields land.
        store.merge(delta);
        return None;
    };
    let channel = |s: &ObjectFields| (s.unit_channel_spell(), s.unit_channel_object());
    let old = channel(store);
    store.merge_diff(delta, |index, old, new| {
        emit(FieldChanged {
            entity,
            guid,
            kind,
            index,
            old,
            new,
        });
    });
    let moved = matches!(kind, ObjectType::Unit | ObjectType::Player) && channel(store) != old;
    moved.then_some(ChannelChanged {
        entity,
        old_spell: old.0,
        old_object: old.1,
    })
}

/// Apply a descriptor update the way the drain does. The first one must be
/// [`ObjectFields::into_created`], like a real create block.
#[cfg(test)]
pub(crate) fn apply_fields_for_test(world: &mut World, entity: Entity, delta: ObjectFields) {
    let guid = world.get::<Guid>(entity).map_or(0, |g| g.0);
    let mut edges = Vec::new();
    let mut channel = None;
    match world.get_mut::<ObjectStore>(entity) {
        Some(mut store) => {
            channel = merge_store_fields(&mut store.0, delta, entity, guid, |e| edges.push(e));
        }
        None => {
            assert!(
                delta.created_as().is_some(),
                "a fixture's first descriptor is a create block: chain `.into_created(..)`"
            );
            world.entity_mut(entity).insert(ObjectStore(delta));
        }
    }
    world
        .resource_mut::<Messages<FieldChanged>>()
        .write_batch(edges);
    if let Some(channel) = channel {
        // Only a rig that reads it registers it.
        world.write_message(channel);
    }
}

/// Our own character's entity (guid == [`SelfGuid`]): identity, not what we steer ([`Embodied`]).
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(crate) struct SelfPlayer;

/// The body this client is attached to: the reference's camera anchor (`camera+0x88`), written only
/// by the constructor and the camera's target setter, never by a control update. Normally our own
/// body; under possession, the possessed unit.
///
/// At most one entity carries it, and a claimed mover not yet streamed is none: outbound
/// `MSG_MOVE_*` carry no guid, so a fallback to our body would write our pose onto the creature.
/// Whether it may move is [`ActiveMover`]. [`crate::player`] owns the placement.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(crate) struct Embodied;

/// The unit this client authors motion for: the reference's active-mover global (written only by
/// its active-mover setter). A control update that forbids the unit zeroes it, which stops input
/// and every movement report.
///
/// The server-replay lanes filter `Without<ActiveMover>`, not `Without<Embodied>`, so a body we
/// are attached to but lost control of still follows the server.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(crate) struct ActiveMover;

// ── ECS state: resources ─────────────────────────────────────────────────────────────────────────

/// The inbound event channel, drained each frame by [`apply_net_updates`].
#[derive(Resource)]
pub(crate) struct NetEvents(pub(crate) Receiver<SessionEvent>);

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
    if let Some(mut reload) = world.get_resource_mut::<crate::ui_script::ReloadEntry>() {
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
    if crate::ui_script::ingame_ui_up_in(world) {
        crate::ui_unit::world_entry(world);
        return;
    }
    let stepped = world.contains_resource::<crate::ui_pet::possess::WorldEntryPetStep>();
    if let Some(me) = me.filter(|_| stepped) {
        crate::ui_pet::possess::world_entry_at_create(world, me);
    }
}

/// The outbound command channel.
#[derive(Resource)]
pub(crate) struct NetCommands(pub(crate) Sender<ClientCommand>);

/// The character-select channel to the IO thread parked at select: create and delete are served
/// in place, re-emitting the roster (under the native policy), until an [`CharRequest::Enter`]
/// moves into the world.
#[derive(Resource)]
pub(crate) struct CharPick(pub(crate) ParkSender<CharRequest>);

/// A request to the IO thread at a park. The character screen's and the realm list's requests
/// travel on one channel, in the order the app made them: the reference's verbs act at the call
/// (`GetCharacterListUpdate` sends its `CMSG_CHAR_ENUM`, `ChangeRealm` then closes the link), so
/// the IO thread must meet them in that order, which two channels cannot give.
pub(crate) enum ParkRequest {
    Char(CharRequest),
    Realm(RealmRequest),
}

impl From<CharRequest> for ParkRequest {
    fn from(r: CharRequest) -> Self {
        ParkRequest::Char(r)
    }
}

impl From<RealmRequest> for ParkRequest {
    fn from(r: RealmRequest) -> Self {
        ParkRequest::Realm(r)
    }
}

/// The IO thread is gone.
#[derive(Debug)]
pub(crate) struct ParkGone;

/// The app's end of the park channel for one kind of request.
pub(crate) enum ParkSender<T> {
    /// The shared, ordered channel the IO thread reads.
    Park(Sender<ParkRequest>, std::marker::PhantomData<fn(T)>),
    /// A channel of that kind alone, for a test that reads the requests itself.
    #[cfg(test)]
    Direct(Sender<T>),
}

impl<T> Clone for ParkSender<T> {
    fn clone(&self) -> Self {
        match self {
            ParkSender::Park(tx, kind) => ParkSender::Park(tx.clone(), *kind),
            #[cfg(test)]
            ParkSender::Direct(tx) => ParkSender::Direct(tx.clone()),
        }
    }
}

impl<T> ParkSender<T> {
    /// The app's end of the IO thread's park channel.
    pub(super) fn park(tx: Sender<ParkRequest>) -> Self {
        ParkSender::Park(tx, std::marker::PhantomData)
    }
}

impl<T> ParkSender<T> {
    /// Send a request of either kind, in the order it is made against the rest.
    pub(crate) fn send_request(&self, request: ParkRequest) -> Result<(), ParkGone> {
        match self {
            ParkSender::Park(tx, _) => tx.send(request).map_err(|_| ParkGone),
            #[cfg(test)]
            ParkSender::Direct(_) => Err(ParkGone),
        }
    }
}

impl<T: Into<ParkRequest>> ParkSender<T> {
    pub(crate) fn send(&self, request: T) -> Result<(), ParkGone> {
        match self {
            ParkSender::Park(tx, _) => tx.send(request.into()).map_err(|_| ParkGone),
            #[cfg(test)]
            ParkSender::Direct(tx) => tx.send(request).map_err(|_| ParkGone),
        }
    }
}

#[cfg(test)]
impl<T> From<Sender<T>> for ParkSender<T> {
    fn from(tx: Sender<T>) -> Self {
        ParkSender::Direct(tx)
    }
}

/// One request to the IO thread parked at character select.
pub(crate) enum CharRequest {
    /// Log in as this character (`CMSG_PLAYER_LOGIN`).
    Enter(u64),
    /// Create a character (`CMSG_CHAR_CREATE`), then stay parked at select with the fresh roster.
    Create(benilla_protocol::CharCreateReq),
    /// Delete a character by guid (`CMSG_CHAR_DELETE`), then stay parked at select.
    Delete(u64),
    /// Select's Back: drop the session and return to the pre-logon park.
    Abandon,
    /// Fetch the roster again (`CMSG_CHAR_ENUM`) on the parked session, then stay parked with
    /// the fresh roster: `GetCharacterListUpdate`, which the stock screen calls whenever it shows.
    Enumerate,
    /// `ReadyForAccountDataTimes` (`0x4de390`): ask for the account's account-data times, which
    /// the park reads and hands on.
    AccountDataReady,
    /// An account-data request or upload from the character screen ([`crate::account_data`]).
    AccountData(crate::account_data::Wire),
    /// `RequestRealmSplitInfo` (`0xFFFFFFFF`) or `SetRealmSplitState`: `CMSG_REALM_SPLIT`, whose
    /// answer the park reads and hands on.
    RealmSplit(u32),
    /// A paid character service (rename, customize, race or faction change, declension): the
    /// request, whose answer the park reads and hands on.
    Service { opcode: u16, body: Vec<u8> },
    /// A barrier: answered once every request before it is on the wire.
    Flush(crossbeam_channel::Sender<()>),
}

/// Whether the screen asks for its roster (the stock glue screens' `GetCharacterListUpdate`)
/// instead of the IO thread fetching it on reaching the character park (with no glue VM up). Set
/// by the UI session as it installs the VM that runs: true with the stock glue VM up, false
/// otherwise, so a run whose stock VM did not build still gets its roster. The IO thread reads it
/// as each park is entered.
#[derive(Resource, Clone)]
pub(crate) struct RosterPolicy(pub(crate) std::sync::Arc<std::sync::atomic::AtomicBool>);

/// The realm channel: the answer to each [`RealmListMessage`]. Two parks listen, the login-side
/// one and the character one, since the reference's realm list is a dialog over either screen
/// (`RealmList.xml` is `frameStrata="DIALOG"`).
#[derive(Resource)]
pub(crate) struct RealmChoice(pub(crate) ParkSender<RealmRequest>);

/// One request to the IO thread about the realm list, served at the logon park and at character
/// select; at the login park a query fails and the rest are dropped.
#[derive(Debug)]
pub(crate) enum RealmRequest {
    /// Dial this realm, the record as the list held it, as the reference's realm connect dials its
    /// copy whatever a later list says. `generation` is the abandon generation the app held when it
    /// asked: a later Cancel ends the dial however early it lands.
    Enter {
        realm: benilla_protocol::RealmInfo,
        generation: u64,
    },
    /// Query the realm list (`RequestRealmList`, every 5 s from `RealmList_OnUpdate`); the answer
    /// is a [`RealmListMessage`], failed when the link gave none.
    Refresh,
    /// The login manager's cancel (from `RealmListDialogCancelled` on the login screen, the logon's
    /// Cancel and `DisconnectFromServer`): the realmd link closes and the thread parks for
    /// credentials. At character select, where `RealmListDialogCancelled` is a no-op, nothing.
    Close,
    /// The realm connect with the world up: the session at character select drops and the thread
    /// returns to the logon park, the realmd link as it was (closed since a world entry).
    /// Elsewhere, nothing.
    Leave,
}

/// The credentials channel to the IO thread's pre-logon park, sent by [`crate::login`].
#[derive(Resource)]
pub(crate) struct LoginSubmit(pub(crate) Sender<io::LoginRequest>);

/// The login abandon generation: Cancel bumps it, and the IO thread drops an
/// [`io::LoginRequest`] or a [`RealmRequest::Enter`] asked under an older value.
#[derive(Resource)]
pub(crate) struct LoginAbandon(pub(crate) std::sync::Arc<std::sync::atomic::AtomicU64>);

impl LoginAbandon {
    /// The generation an ask is stamped with now.
    pub(crate) fn now(abandon: Option<&LoginAbandon>) -> u64 {
        abandon.map_or(0, |a| a.0.load(std::sync::atomic::Ordering::SeqCst))
    }
}

/// Guid to entity for every kind, items included, like the reference's one object-manager index.
/// Written only by `net::objects`.
#[derive(Resource, Default)]
pub(crate) struct GuidIndex(pub(crate) HashMap<u64, Entity>);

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

/// Our own player's guid, once in the world.
#[derive(Resource, Default)]
pub(crate) struct SelfGuid(pub(crate) Option<u64>);

/// Connection status; `last_reason` keeps the most recent failure.
#[derive(Resource, Default)]
pub(crate) struct NetStatus {
    pub(crate) connected: bool,
    pub(crate) last_reason: Option<String>,
}

/// The ping clock and RTT history, shared with both net threads: the write thread stamps each
/// `CMSG_PING`, the read thread times `SMSG_PONG` on arrival. The app only reads and clears it,
/// never times a pong from the drain.
#[derive(Resource)]
pub(crate) struct PingShared(pub(crate) std::sync::Arc<std::sync::Mutex<io::PingClock>>);

/// Server packets the codec dropped, by opcode: `unknown` has no parse arm, `unparseable` failed
/// its parser. Never cleared on reconnect.
#[derive(Resource, Default)]
pub(crate) struct DroppedOpcodes(pub(crate) HashMap<u16, DropTally>);

/// Per-opcode drop counts.
#[derive(Default, Clone, Copy)]
pub(crate) struct DropTally {
    pub(crate) unknown: u64,
    pub(crate) unparseable: u64,
}

/// The in-game clock (`SMSG_LOGIN_SETTIMESPEED`), advanced by its timescale, and the speed a
/// clock set later runs at: 12340's clock holds a speed before any time, 1/60 from its
/// constructor (`0x76d608`).
#[derive(Resource)]
pub(crate) struct ServerTime(pub(crate) Option<GameTime>, pub(crate) f32);

impl Default for ServerTime {
    fn default() -> Self {
        Self(None, GameTime::MIN_SPEED)
    }
}

/// Publish the session clock into [`benilla_world::lighting::WorldTime`] each frame; with no
/// server, its default (noon).
pub(crate) fn publish_world_time(
    server: Res<ServerTime>,
    mut world_time: ResMut<benilla_world::lighting::WorldTime>,
) {
    *world_time = match server.0 {
        Some(gt) => benilla_world::lighting::WorldTime {
            minute: gt.minute_of_day(),
            minute_f: gt.minute_of_day_f32(),
            day: gt.day_continuous(),
            live: true,
        },
        None => benilla_world::lighting::WorldTime::default(),
    };
}

/// The server's unix wall clock (`SMSG_QUERY_TIME_RESPONSE`), advanced monotonically. Descriptor
/// deadlines are absolute server stamps (a timed quest's is `time(nullptr) + limitTime`, vmangos
/// `Player::AddQuest`), so a countdown reads this, never the local clock.
#[derive(Resource, Default)]
pub(crate) struct ServerWallClock {
    sample: Option<WallClockSample>,
}

/// One `SMSG_QUERY_TIME_RESPONSE` sample and the monotonic instant it arrived.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WallClockSample {
    /// The server's `time(nullptr)` at `received`.
    base_unix: u32,
    /// The seconds to the daily quest reset at `received`.
    reset_in: u32,
    received: Instant,
}

impl ServerWallClock {
    /// Take a fresh sample; it reads about RTT/2 behind, below a countdown's one-second grain.
    pub(crate) fn sample(&mut self, unix_time: u32, reset_in: u32) {
        self.sample = Some(WallClockSample {
            base_unix: unix_time,
            reset_in,
            received: Instant::now(),
        });
    }

    /// When the log's rebuild asks the time again after this sample: the earlier of an hour and the reset (`0x5dff6a`-`0x5dff7e`).
    pub(crate) fn reask_at(&self) -> Option<Instant> {
        let s = self.sample?;
        Some(s.received + RESYNC_AFTER.min(Duration::from_secs(u64::from(s.reset_in))))
    }

    /// Whether an answer has landed.
    pub(crate) fn is_set(&self) -> bool {
        self.sample.is_some()
    }

    /// The daily quest reset in server unix seconds, as the sample placed it.
    pub(crate) fn quest_reset_unix(&self) -> Option<f64> {
        self.sample
            .map(|s| f64::from(s.base_unix) + f64::from(s.reset_in))
    }

    /// Server unix seconds now, fractional.
    pub(crate) fn now_unix(&self) -> Option<f64> {
        self.sample
            .map(|s| f64::from(s.base_unix) + s.received.elapsed().as_secs_f64())
    }
}

/// The wall-clock resync interval: the reference re-asks after an hour (armed `now + 0xe10`).
const RESYNC_AFTER: Duration = Duration::from_secs(3600);

/// The world entry's quest log part asks for the server's wall clock (`0x5e6fa0` -> `0x5e6fd7`); its re-ask goes out from the log's rebuild (`0x5e6d79`).
pub(crate) fn send_query_time(world: &mut World) {
    if let Some(commands) = world.get_resource::<NetCommands>() {
        let _ = commands.0.send(ClientCommand::QueryTime);
    }
}

/// Our `(flags, standing)` per slot, indexed by `Faction.dbc`'s `reputationIndex`. The standing
/// excludes the race/class base, which the [`FactionSlots`] column holds. Filled by
/// `SMSG_INITIALIZE_FACTIONS`, kept current by `SMSG_SET_FACTION_STANDING` (which also reveals)
/// and `SMSG_SET_FACTION_VISIBLE`. Flag bit `0x08` marks a pane header. Then the `(faction,
/// reaction)` list `SMSG_SET_FORCED_REACTIONS` replaces whole (the reputation store's forced
/// reactions), emptied when the world is left (`0x5d24c0`). Then the store's columns the wire
/// does not carry.
#[derive(Resource, Default)]
pub(crate) struct Reputations(
    pub(crate) Vec<(u8, i32)>,
    pub(crate) Vec<(u32, u32)>,
    pub(crate) FactionSlots,
);

/// The reputation store's two other columns per slot (`0xc22b70`, 16 bytes a slot): the faction
/// id (`+0x0`) and the race/class base (`+0x8`). Only the list's world entry writes them
/// (`0x5d2d1f`, `0x5d2d6e`) and the game shutdown zeroes them (`0x5d15ba`); every reader takes
/// them from here, so before the first world entry a slot names faction 0 with base 0.
pub(crate) struct FactionSlots(
    pub(crate) [(u32, i32); benilla_protocol::messages::FACTION_LIST_LEN],
);

impl FactionSlots {
    pub(crate) const ZERO: Self = Self([(0, 0); benilla_protocol::messages::FACTION_LIST_LEN]);

    /// The faction a slot names, 0 past the store (`0x5d2155`).
    pub(crate) fn faction(&self, slot: usize) -> u32 {
        self.0.get(slot).map_or(0, |s| s.0)
    }

    /// The base a slot carries, 0 past the store.
    pub(crate) fn base(&self, slot: usize) -> i32 {
        self.0.get(slot).map_or(0, |s| s.1)
    }
}

impl Default for FactionSlots {
    fn default() -> Self {
        Self::ZERO
    }
}

impl Reputations {
    /// The standing every rank is read from: the slot's stored base plus its wire standing
    /// (`0x5d05b0`: `0x5d05ea`; `0x5d0600`: `0x5d063a`), 0 without a slot (`0x5d05dd`).
    pub(crate) fn standing(&self, rep_index: i32) -> i32 {
        usize::try_from(rep_index).ok().map_or(0, |slot| {
            self.2.base(slot) + self.0.get(slot).map_or(0, |&(_, wire)| wire)
        })
    }

    /// The forced-reaction lookup (`0x5d06a0`): the first entry naming the `Faction.dbc` faction.
    pub(crate) fn forced_reaction(&self, faction: u32) -> Option<u32> {
        self.1.iter().find(|&&(f, _)| f == faction).map(|&(_, r)| r)
    }
}

/// The hearthstone bind point (`SMSG_BINDPOINTUPDATE`): the AreaTable id the tooltip's `$z`
/// token names.
#[derive(Resource, Default)]
pub(crate) struct HomeBind(pub(crate) Option<u32>);

/// The played clock's seed (`0x6cf470`): every `SMSG_PLAYED_TIME`'s total, shown or not, and when
/// it came, which the refund and trade windows count against, read at the call.
#[derive(Resource, Default)]
pub(crate) struct PlayedClock(pub(crate) Option<(u32, Instant)>);

impl PlayedClock {
    /// The played clock now (`0x6cf440`): the total plus the seconds since; 0 before the first answer.
    pub(crate) fn now(&self) -> i64 {
        self.0.map_or(0, |(total, at)| {
            i64::from(total) + at.elapsed().as_secs() as i64
        })
    }
}

/// Equip proficiencies (`SMSG_SET_PROFICIENCY`): item class (2 weapon, 4 armor) to a subclass
/// bitmask, the client's `[class]` store.
#[derive(Resource, Default)]
pub(crate) struct Proficiencies(pub(crate) std::collections::HashMap<u32, u32>);

/// The in-game clock from `SMSG_LOGIN_SETTIMESPEED`: the server's `localtime()`, advancing at
/// `timescale` game-minutes per real second (vmangos about `0.01667`, real time).
#[derive(Debug, Clone, Copy)]
pub(crate) struct GameTime {
    /// Minute of the game day (`0..1440`) at `received`.
    base_minute: u32,
    /// Day serial of the packed date, `year*372 + month*31 + day`; only differences matter.
    base_day: u32,
    timescale: f32,
    received: Instant,
    /// Game minutes the clock had already run at `received`, at the speeds before this one.
    carried: f64,
    /// The whole minutes a sync found the clock ahead by, which it holds at until the packet's
    /// time catches up (`0x76dae7` adds them to the hold the frame tick spends, `0x76d90c`).
    lead: f64,
    /// The packed date and clock at `received`, the client game clock's seed (`0x7e28e0`).
    base: benilla_ui::script::WowTime,
}

impl GameTime {
    /// The speed bounds every speed is clamped to (`0x76cfa0`: `0xa393e4`, `0xa393e0`).
    pub(crate) const MIN_SPEED: f32 = 1.0 / 60.0;
    pub(crate) const MAX_SPEED: f32 = 60.0;

    pub(crate) fn new(hours: u8, minutes: u8, day_serial: u32, timescale: f32) -> Self {
        Self {
            base_minute: hours as u32 * 60 + minutes as u32,
            base_day: day_serial,
            timescale: timescale.clamp(Self::MIN_SPEED, Self::MAX_SPEED),
            received: Instant::now(),
            carried: 0.0,
            lead: 0.0,
            base: benilla_ui::script::WowTime::default(),
        }
    }

    pub(crate) fn timescale(&self) -> f32 {
        self.timescale
    }

    /// Run on at `timescale` from the current time, as `SMSG_GAMESPEED_SET` sets the speed alone
    /// (`0x7e2893`).
    pub(crate) fn set_timescale(&mut self, timescale: f32) {
        self.carried = self.elapsed_minutes();
        self.received = Instant::now();
        self.timescale = timescale.clamp(Self::MIN_SPEED, Self::MAX_SPEED);
    }

    /// `SMSG_GAMETIME_UPDATE`'s sync to `next` (`0x76d9a0`, not forced): a clock behind takes its
    /// time; one ahead keeps its own and holds there for the whole minutes it leads, within a day,
    /// until the packet's time has run that far (`0x76da69`-`0x76da6f`, `0x76dae7`).
    pub(crate) fn synced(&self, mut next: GameTime) -> GameTime {
        let now = i64::from(self.base_day) * 1440
            + i64::from(self.base_minute)
            + self.elapsed_minutes().floor() as i64;
        let then = i64::from(next.base_day) * 1440 + i64::from(next.base_minute);
        next.lead = ((now - then) % 1440).max(0) as f64;
        next
    }

    /// The whole minutes the last sync found the clock ahead by, 0 when it was not.
    pub(crate) fn lead_minutes(&self) -> i32 {
        self.lead as i32
    }

    /// Game minutes run since the seed; a held clock reads its lead until the run passes it (the
    /// frame tick spends the hold before it ticks, `0x76d941`-`0x76d954`).
    fn elapsed_minutes(&self) -> f64 {
        (self.carried + self.received.elapsed().as_secs_f64() * f64::from(self.timescale))
            .max(self.lead)
    }

    /// Seat the packed date and the zone offset the calendar reads.
    pub(crate) fn dated(mut self, packed: u32, zone: i32) -> Self {
        self.base = benilla_ui::script::WowTime {
            tz_hours: zone,
            ..benilla_ui::script::WowTime::decode(packed)
        };
        self
    }

    /// The client game clock: the seed advanced a minute per elapsed game minute, its date carried
    /// across midnight (`0x76d740`).
    pub(crate) fn calendar_now(&self) -> benilla_ui::script::WowTime {
        let mut now = self.base;
        now.add_minutes(self.elapsed_minutes().floor() as i32);
        now
    }

    /// Current minute of the game day (`0..1440`).
    pub(crate) fn minute_of_day(&self) -> u32 {
        self.minute_of_day_f32() as u32
    }

    /// Current fractional minute of the game day, so the sky bodies move without steps.
    pub(crate) fn minute_of_day_f32(&self) -> f32 {
        (f64::from(self.base_minute) + self.elapsed_minutes()).rem_euclid(1440.0) as f32
    }

    /// Today's game date as the packed fields hold it: 0-based month and day, years since 2000.
    /// The day advances through the serial, so a month boundary is not calendar-exact.
    pub(crate) fn date(&self) -> (u32, u32, u32) {
        let serial = self.day_continuous().floor() as u32;
        (serial % 372 / 31, serial % 31, serial / 372)
    }

    /// Days and day fraction since the serial epoch, unwrapped, for the moon phase
    /// `(dayCounter + todPhase) mod 1.7`; `f64` for sub-minute grain at ~12k days.
    pub(crate) fn day_continuous(&self) -> f64 {
        f64::from(self.base_day) + (f64::from(self.base_minute) + self.elapsed_minutes()) / 1440.0
    }
}

// ── Outbound commands + one-shot inbound events ──────────────────────────────────────────────────

/// One self-movement message, each a `MSG_MOVE_*` opcode: a move event's (`0x6ef860`), a step's
/// edge or a heartbeat while moving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MoveKind {
    StartForward,
    StartBackward,
    Stop,
    StartStrafeLeft,
    StartStrafeRight,
    StopStrafe,
    StartTurnLeft,
    StartTurnRight,
    StopTurn,
    Jump,
    FallLand,
    StartSwim,
    StopSwim,
    /// 3.3.5a's vertical channel: StartAscend, StartDescend and the one stop for both.
    StartAscend,
    StartDescend,
    StopAscend,
    /// 3.3.5a's `CMSG_MOVE_SET_FLY`, the report of a flight starting or ending.
    SetFly,
    /// The walk/run toggle: sent from the toggle handler (`ToggleRun`), not the move broadcaster,
    /// so it goes out standing still.
    SetWalkMode,
    SetRunMode,
    SetFacing,
    /// A pitch set while swimming, flying or always pitching (`0x6e9380`).
    SetPitch,
    /// The pitch keys' start and stop (`0x6ef860` events `0xe`, `0xf`, `0x10`).
    StartPitchUp,
    StartPitchDown,
    StopPitch,
    Heartbeat,
    /// A fall's clock restarted on the ground (`0x6e9270`).
    FallReset,
    /// The transport changed under the mover (`0x6eb0b0`).
    ChangeTransport,
    /// We leave the vehicle we drive (`0x6f06c6`).
    DismissVehicle,
    /// We leave its seat for the slot `seat` of `vehicle`, or with 0 for the one before (`0xff`) or
    /// after (1) ours (`0x6f06fa`).
    ChangeSeats {
        vehicle: u64,
        seat: u8,
    },
}

impl MoveKind {
    pub(crate) fn opcode(self) -> u16 {
        use benilla_protocol::messages::opcode as op;
        match self {
            MoveKind::StartForward => op::MSG_MOVE_START_FORWARD,
            MoveKind::StartBackward => op::MSG_MOVE_START_BACKWARD,
            MoveKind::Stop => op::MSG_MOVE_STOP,
            MoveKind::StartStrafeLeft => op::MSG_MOVE_START_STRAFE_LEFT,
            MoveKind::StartStrafeRight => op::MSG_MOVE_START_STRAFE_RIGHT,
            MoveKind::StopStrafe => op::MSG_MOVE_STOP_STRAFE,
            MoveKind::StartTurnLeft => op::MSG_MOVE_START_TURN_LEFT,
            MoveKind::StartTurnRight => op::MSG_MOVE_START_TURN_RIGHT,
            MoveKind::StopTurn => op::MSG_MOVE_STOP_TURN,
            MoveKind::Jump => op::MSG_MOVE_JUMP,
            MoveKind::FallLand => op::MSG_MOVE_FALL_LAND,
            MoveKind::StartSwim => op::MSG_MOVE_START_SWIM,
            MoveKind::StopSwim => op::MSG_MOVE_STOP_SWIM,
            MoveKind::StartAscend => op::MSG_MOVE_START_ASCEND,
            MoveKind::StartDescend => op::MSG_MOVE_START_DESCEND,
            MoveKind::StopAscend => op::MSG_MOVE_STOP_ASCEND,
            MoveKind::SetFly => op::CMSG_MOVE_SET_FLY,
            MoveKind::SetWalkMode => op::MSG_MOVE_SET_WALK_MODE,
            MoveKind::SetRunMode => op::MSG_MOVE_SET_RUN_MODE,
            MoveKind::SetFacing => op::MSG_MOVE_SET_FACING,
            MoveKind::SetPitch => op::MSG_MOVE_SET_PITCH,
            MoveKind::StartPitchUp => op::MSG_MOVE_START_PITCH_UP,
            MoveKind::StartPitchDown => op::MSG_MOVE_START_PITCH_DOWN,
            MoveKind::StopPitch => op::MSG_MOVE_STOP_PITCH,
            MoveKind::Heartbeat => op::MSG_MOVE_HEARTBEAT,
            MoveKind::FallReset => op::CMSG_MOVE_FALL_RESET,
            MoveKind::ChangeTransport => op::CMSG_MOVE_CHNG_TRANSPORT,
            MoveKind::DismissVehicle => op::CMSG_DISMISS_CONTROLLED_VEHICLE,
            MoveKind::ChangeSeats { .. } => op::CMSG_CHANGE_SEATS_ON_CONTROLLED_VEHICLE,
        }
    }
}

/// The `ChatMsg` type an addon message rides: the verb's five lanes (`0x50062b`-`0x500645`).
pub(crate) fn addon_wire_chat_type(distribution: benilla_ui::script::AddonDistribution) -> u32 {
    use benilla_protocol::messages as m;
    use benilla_ui::script::AddonDistribution as D;
    match distribution {
        D::Party => m::CHAT_TYPE_PARTY,
        D::Raid => m::CHAT_TYPE_RAID,
        D::Guild => m::CHAT_TYPE_GUILD,
        D::Battleground => m::CHAT_TYPE_BATTLEGROUND,
        D::Whisper => m::CHAT_TYPE_WHISPER,
    }
}

/// The `ChatMsg` type of a chat-bar line: the full sendable set (vmangos
/// `HandleChatMessageOpcode`). `Whisper` and `Channel` name their target in `target`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ChatKind {
    /// `/say`; GM dot-commands go out this way, parsed after the language gate.
    Say,
    /// `/yell` (`CHAT_MSG_YELL`, `SharedDefines.h:1199`).
    Yell,
    /// A custom `/emote`, shown verbatim as `"PlayerName <text>"`.
    Emote,
    /// `/whisper`: the target's name precedes the text (`Chat.cpp:3-12`).
    Whisper,
    /// `/p`, dropped silently when ungrouped (`ChatHandler.cpp:472-493`).
    Party,
    /// `/p` from the party leader (`0x50d516`), every member's `CHAT_MSG_PARTY_LEADER`.
    PartyLeader,
    /// `/ra`; needs a raid (`ChatHandler.cpp:514-536`).
    Raid,
    /// `/ra` from the group leader (`0x50d412`).
    RaidLeader,
    /// `/rw`, leader or assistant only (`ChatHandler.cpp:561-576`).
    RaidWarning,
    /// `/g`; needs a guild (`ChatHandler.cpp:494-503`).
    Guild,
    /// `/o`; needs a guild (`ChatHandler.cpp:504-513`).
    Officer,
    /// Needs a battleground group (`ChatHandler.cpp:579-593`).
    Battleground,
    /// A battleground line from the group leader (`0x50d4e9`).
    BattlegroundLeader,
    /// Toggles AFK, the text the auto-reply if any; it clears DND (`ChatHandler.cpp:611-630`).
    Afk,
    /// Toggles DND, which clears AFK (`ChatHandler.cpp:632-648`).
    Dnd,
    /// A channel line by name, dropped unless we are on it (`ChatHandler.cpp:255-327`).
    Channel,
    /// The four Battle.net names of `SendChatMessage`'s table (`0x4fbb20`), sent as typed.
    Bn,
    BnWhisper,
    BnWhisperInform,
    BnConversation,
}

impl ChatKind {
    /// The `CMSG_MESSAGECHAT` `type` field; `None` for a lane the client never sends.
    pub(crate) fn chat_type(self) -> Option<u32> {
        use benilla_protocol::messages as m;
        Some(match self {
            Self::Say => m::CHAT_TYPE_SAY,
            Self::Yell => m::CHAT_TYPE_YELL,
            Self::Emote => m::CHAT_TYPE_EMOTE,
            Self::Whisper => m::CHAT_TYPE_WHISPER,
            Self::Party => m::CHAT_TYPE_PARTY,
            Self::PartyLeader => m::CHAT_TYPE_PARTY_LEADER,
            Self::Raid => m::CHAT_TYPE_RAID,
            Self::RaidWarning => m::CHAT_TYPE_RAID_WARNING,
            Self::Guild => m::CHAT_TYPE_GUILD,
            Self::Officer => m::CHAT_TYPE_OFFICER,
            Self::Battleground => m::CHAT_TYPE_BATTLEGROUND,
            Self::Afk => m::CHAT_TYPE_AFK,
            Self::Dnd => m::CHAT_TYPE_DND,
            Self::Channel => m::CHAT_TYPE_CHANNEL,
            Self::RaidLeader => m::CHAT_TYPE_RAID_LEADER,
            Self::BattlegroundLeader => m::CHAT_TYPE_BATTLEGROUND_LEADER,
            Self::Bn => m::CHAT_TYPE_BN,
            Self::BnWhisper => m::CHAT_TYPE_BN_WHISPER,
            Self::BnWhisperInform => m::CHAT_TYPE_BN_WHISPER_INFORM,
            Self::BnConversation => m::CHAT_TYPE_BN_CONVERSATION,
        })
    }
}

/// `WOW_CAST_TRACE=1`: log our own cast packets and every outbound movement packet. vmangos
/// interrupts a cast on a movement report whose position differs at all (`Player::SetPosition`).
pub(crate) static CAST_TRACE: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var("WOW_CAST_TRACE").is_ok());

/// One arena-team send, the team id resolved by the VM from its slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ArenaTeamCommand {
    /// The team cache's ask: `CMSG_ARENA_TEAM_QUERY`.
    Query {
        team_id: u32,
    },
    /// `ArenaTeamRoster(team)`: `CMSG_ARENA_TEAM_ROSTER`.
    Roster {
        team_id: u32,
    },
    Invite {
        team_id: u32,
        name: String,
    },
    Remove {
        team_id: u32,
        name: String,
    },
    Leader {
        team_id: u32,
        name: String,
    },
    Leave {
        team_id: u32,
    },
    Disband {
        team_id: u32,
    },
    Accept,
    Decline,
}

/// A vehicle request (`0x74c7f0`-`0x74ca90`, `0x757200`, `0x6d27c0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum VehicleCommand {
    /// `CMSG_REQUEST_VEHICLE_EXIT`, `_PREV_SEAT` or `_NEXT_SEAT`, empty, by opcode.
    Empty(u16),
    /// `CMSG_REQUEST_VEHICLE_SWITCH_SEAT`: `vehicle`'s `seat`.
    SwitchSeat { vehicle: u64, seat: u8 },
    /// `CMSG_EJECT_PASSENGER` or `CMSG_PLAYER_VEHICLE_ENTER`, a bare guid, by opcode.
    ByGuid { opcode: u16, guid: u64 },
    /// A pitch report (`MSG_MOVE_SET_PITCH` and the pitch starts and stop), by opcode.
    Pitch {
        opcode: u16,
        mover: u64,
        flags: MoveFlags,
        flags2: u16,
        pos: [f32; 3],
        orientation: f32,
        pitch: f32,
    },
    /// `CMSG_UPDATE_PROJECTILE_POSITION`: our trajectory missile's local hit, raw WoW.
    ProjectileHit {
        caster: u64,
        spell: u32,
        cast_id: u8,
        at: [f32; 3],
    },
}

/// A message to the server through the write thread, carrying any pose it needs.
#[derive(Debug)]
pub(crate) enum ClientCommand {
    /// A self-movement packet. Each tail is written iff its flag is set (`FALLING`, `SWIMMING`,
    /// `ON_TRANSPORT`): a flag without its tail desyncs the server's parse.
    Move {
        kind: MoveKind,
        flags: MoveFlags,
        /// The mover's second flags word, copied whole (`0x987153`).
        flags2: u16,
        pos: [f32; 3],
        orientation: f32,
        /// The mover's pitch (radians, up positive), written while swimming, flying or under
        /// `ALWAYS_ALLOW_PITCHING`.
        pitch: f32,
        fall_time: u32,
        jump: Option<JumpInfo>,
        /// The rider's pose in the transport's local frame.
        transport: Option<TransportPose>,
        /// The time the message carries (`0x71f0c0`): its event's, on the packet clock; `None`
        /// stamps it as it is written.
        time: Option<u32>,
    },
    /// `CMSG_MOVE_SPLINE_DONE`: a server spline that drove our player ended. The server holds the
    /// mover spline-pending until it arrives.
    MoveSplineDone {
        flags: MoveFlags,
        flags2: u16,
        pos: [f32; 3],
        orientation: f32,
        pitch: f32,
        fall_time: u32,
        jump: Option<JumpInfo>,
        /// The rider's pose in the transport's local frame.
        transport: Option<TransportPose>,
        spline_id: u32,
    },
    /// `CMSG_FORCE_*_SPEED_CHANGE_ACK`: echoes guid, counter and exact speed with a live movement
    /// payload. Unacked, the server force-resolves after ~4 s and flags the session.
    ForceSpeedAck {
        kind: SpeedKind,
        guid: u64,
        counter: u32,
        speed: f32,
        flags: MoveFlags,
        flags2: u16,
        pos: [f32; 3],
        orientation: f32,
        pitch: f32,
        fall_time: u32,
        jump: Option<JumpInfo>,
        transport: Option<TransportPose>,
    },
    /// `CMSG_MOVE_TIME_SKIPPED`: our mover skipped `lag_ms` without integrating; `guid` must be the
    /// active mover. Just after boarding, the server answers with the transport's create update.
    MoveTimeSkipped {
        guid: u64,
        lag_ms: u32,
    },
    /// A vehicle request.
    Vehicle(VehicleCommand),
    /// `CMSG_TIME_SYNC_RESP`: the request's counter and our movement clock when it was handled.
    TimeSyncResp {
        counter: u32,
        client_ms: u32,
    },
    /// `CMSG_WARDEN_DATA`: every Warden reply the world read queued, sealed in order.
    WardenReplies,
    /// `CMSG_SET_ACTIVE_MOVER`: at our own player's create and on possession; the server drops
    /// `MSG_MOVE_*` for an unconfirmed mover.
    SetActiveMover {
        guid: u64,
    },
    /// `CMSG_MOVE_NOT_ACTIVE_MOVER`: the server re-broadcasts a stop from this pose.
    NotActiveMover {
        guid: u64,
        flags: MoveFlags,
        flags2: u16,
        pos: [f32; 3],
        orientation: f32,
        pitch: f32,
        fall_time: u32,
        jump: Option<benilla_protocol::JumpInfo>,
        transport: Option<benilla_protocol::TransportPose>,
    },
    /// `CMSG_FAR_SIGHT`: `true` on attach, `false` on release; neither names an object.
    FarSight {
        engage: bool,
    },
    /// `CMSG_ZONEUPDATE`: the zone id, sent by the no-WMO zone step when its zone, leaf area or
    /// map id changed (`0x78eeb0` -> `0x78ee30` at `0x78f00f`); zero sends nothing (`0x78ee3b`).
    ZoneReport {
        zone_id: u32,
    },
    /// `MSG_MOVE_TELEPORT_ACK`: unacked, the server freezes our movement.
    TeleportAck {
        guid: u64,
        counter: u32,
    },
    /// `MSG_MOVE_WORLDPORT_ACK`: unblocks the new map's stream.
    WorldportAck,
    /// `CMSG_SET_SELECTION`; `guid == 0` clears.
    SetSelection {
        guid: u64,
    },
    /// `CMSG_GET_MIRRORIMAGE_DATA`: ask for a clone's caster look.
    GetMirrorImageData {
        guid: u64,
    },
    /// `CMSG_MESSAGECHAT`. A plain line, `.` GM commands included, goes as `Say`.
    Chat {
        kind: ChatKind,
        target: Option<String>,
        /// The line's bytes as the verb cut them, which need not end on a UTF-8 boundary.
        text: Vec<u8>,
        /// The `Languages.dbc` id `SendChatMessage` named; `None` speaks the character's own.
        language: Option<u32>,
    },
    /// `SendAddonMessage`: a `CMSG_MESSAGECHAT` in `LANG_ADDON` (1.12 has no addon opcode and no
    /// whispered addon message). `text` is `prefix` TAB `message`.
    AddonMessage {
        distribution: benilla_ui::script::AddonDistribution,
        /// The whisper's player; `None` on the group lanes.
        target: Option<String>,
        text: Vec<u8>,
    },
    /// `CMSG_NAME_QUERY`, sent only by [`crate::names::NameCache`]'s ask-once resolve.
    NameQuery {
        guid: u64,
    },
    /// `CMSG_CREATURE_QUERY`, the entry from the guid's bits 24-47.
    CreatureQuery {
        entry: u32,
        guid: u64,
    },
    /// `CMSG_PET_NAME_QUERY`: a pet's bits 24-47 are its pet number, not a creature entry.
    PetNameQuery {
        pet_number: u32,
        guid: u64,
    },
    /// `CMSG_ITEM_QUERY_SINGLE` (`guid` 0 for template-only), sent only by
    /// [`crate::items::Items`]' ask-once resolve.
    ItemQuery {
        entry: u32,
        guid: u64,
    },
    /// `CMSG_USE_ITEM` by wire position: bag 255 and an absolute slot for the player's own array
    /// (equipment, backpack, keyring), else the bag's slot 19-22 and the inner slot.
    /// `spell_id` is the cast's, `item_guid` the item's, which the server matches against the
    /// slot. `target` is the same cast-targets block as a cast's (the sender `0x80b351` writes
    /// both).
    UseItem {
        /// The cast attempt's record `castCount` (`0x8050dc`).
        count: u8,
        bag_index: u8,
        slot: u8,
        spell_id: u32,
        item_guid: u64,
        target: benilla_protocol::messages::UseItemTarget,
    },
    /// `CMSG_OPEN_ITEM` (`0x6dce70`): the server answers `SMSG_LOOT_RESPONSE` on the item's own
    /// guid; a wrapped gift instead changes entry in place with no window.
    OpenItem {
        bag_index: u8,
        slot: u8,
    },
    /// `CMSG_WRAP_ITEM`, the paper first as on the wire. The client filters nothing; the server
    /// refuses with an `ERR_CANT_WRAP_*`, and success is silent.
    WrapItem {
        gift_bag: u8,
        gift_slot: u8,
        item_bag: u8,
        item_slot: u8,
    },
    /// `CMSG_AUTOEQUIP_ITEM`.
    AutoEquipItem {
        bag_index: u8,
        slot: u8,
    },
    /// `CMSG_SET_AMMO`, the auto-equip fork for ammo: by entry, the stack stays in the bag and
    /// `PLAYER_AMMO_ID` names it.
    SetAmmo {
        entry: u32,
    },
    /// `CMSG_SWAP_INV_ITEM`: both slots on the player array; an empty destination is a move.
    SwapInvItem {
        src_slot: u8,
        dst_slot: u8,
    },
    /// `CMSG_SWAP_ITEM`, when either end is in an equipped bag; the body is destination first
    /// (vmangos `Packets/Item.cpp:30-36`).
    SwapItem {
        dst_bag: u8,
        dst_slot: u8,
        src_bag: u8,
        src_slot: u8,
    },
    /// `CMSG_AUTOSTORE_BAG_ITEM`: into `dst_bag` with no destination slot.
    AutoStoreBagItem {
        src_bag: u8,
        src_slot: u8,
        dst_bag: u8,
    },
    /// `CMSG_SPLIT_ITEM`: part of a stack, either end in any bag.
    SplitItem {
        src_bag: u8,
        src_slot: u8,
        dst_bag: u8,
        dst_slot: u8,
        count: u32,
    },
    /// `CMSG_DESTROYITEM`; `count` 0 is the whole stack.
    DestroyItem {
        bag_index: u8,
        slot: u8,
        count: u32,
    },
    /// `CMSG_EMOTE`: an `Emotes.dbc` animation id.
    Emote {
        emote_id: u32,
    },
    /// `CMSG_TEXT_EMOTE`; our own sound and animation ride the `SMSG_TEXT_EMOTE` echo, which brings
    /// `file_index` back.
    TextEmote {
        text_id: u32,
        file_index: i32,
        target: u64,
    },
    /// `CMSG_CAST_SPELL`; `None` is a self or implicit target.
    CastSpell {
        /// The cast attempt's record `castCount` (`0x8050dc`).
        count: u8,
        spell_id: u32,
        target: Option<u64>,
    },
    /// `CMSG_CAST_SPELL` at a corpse: its bit and packed guid, a resurrection on a released player.
    CastSpellCorpse {
        /// The cast attempt's record `castCount` (`0x8050dc`).
        count: u8,
        spell_id: u32,
        target: benilla_protocol::messages::CorpseTarget,
        corpse_guid: u64,
    },
    /// `CMSG_CAST_SPELL` with `TARGET_FLAG_DEST_LOCATION`; `dest` in WoW coordinates.
    CastSpellAtDest {
        /// The cast attempt's record `castCount` (`0x8050dc`).
        count: u8,
        spell_id: u32,
        dest: benilla_protocol::messages::TargetPoint,
    },
    /// `CMSG_CAST_SPELL` with `TARGET_FLAG_SOURCE_LOCATION` (bit 5); `src` in WoW coordinates.
    CastSpellAtSource {
        /// The cast attempt's record `castCount` (`0x8050dc`).
        count: u8,
        spell_id: u32,
        src: benilla_protocol::messages::TargetPoint,
    },
    /// `CMSG_CANCEL_AURA`, by spell id, not slot; the removal returns as a `UNIT_FIELD_AURA` delta.
    CancelAura {
        spell_id: u32,
    },
    /// `CMSG_CANCEL_MOUNT_AURA`, the auto-dismount ahead of a mounted cast, swing, loot or use.
    CancelMountAura,
    /// `CMSG_DISMISS_CRITTER`, the companion out by guid; it leaves as a `UNIT_FIELD_CRITTER` delta.
    DismissCritter {
        guid: u64,
    },
    /// `CMSG_SET_ACTION_BUTTON`: `button` is the Lua action id minus 1, `packed` is
    /// `kind<<24 | action` (0 clears). Client-authoritative, no answer.
    SetActionButton {
        button: u8,
        packed: u32,
    },
    /// `CMSG_TOTEM_DESTROYED`: dismiss the totem in `slot` (0 fire .. 3 air). No answer.
    TotemDestroyed {
        slot: u8,
    },
    /// `CMSG_SET_ACTIONBAR_TOGGLES`, one per call. The byte is server-owned (`PLAYER_FIELD_BYTES`
    /// byte 2, nothing in the client writes it), so it only changes by the descriptor echo.
    /// Disconnected, a silent no-op.
    SetActionBarToggles {
        toggles: u8,
    },
    /// `CMSG_PET_ACTION`: `packed` is the slot's word as the server sent it, dispatched on its type
    /// byte; `target_guid` is our selection, or the player under the pet book's `onSelf`. The
    /// server does not reply, so the caller applies the change locally first.
    PetAction {
        pet_guid: u64,
        packed: u32,
        target_guid: u64,
    },
    /// `CMSG_PET_CAST_SPELL`: a cast with the pet as caster, through the cast ladder; the targets
    /// block is a cast's.
    PetCastSpell {
        /// The cast attempt's record `castCount` (`0x8050dc`).
        count: u8,
        pet_guid: u64,
        spell_id: u32,
        target: benilla_protocol::messages::UseItemTarget,
    },
    /// `CMSG_PET_CAST_SPELL` for a trajectory missile: the flown shot and the mover's pose for its
    /// stop report.
    PetCastTrajectory {
        /// The cast attempt's record `castCount` (`0x8050dc`).
        count: u8,
        pet_guid: u64,
        spell_id: u32,
        shot: benilla_protocol::messages::TrajectoryShot,
        flags: MoveFlags,
        flags2: u16,
        pos: [f32; 3],
        orientation: f32,
    },
    /// `CMSG_UPDATE_MISSILE_TRAJECTORY`: a trajectory cast's final aim and the mover's pose for its
    /// stop report.
    UpdateMissileTrajectory {
        caster: u64,
        spell_id: u32,
        shot: benilla_protocol::messages::TrajectoryShot,
        flags: MoveFlags,
        flags2: u16,
        pos: [f32; 3],
        orientation: f32,
    },
    /// `CMSG_PET_SET_ACTION`: one or two `(position, word)` pairs. The bar's autocast toggle is
    /// one entry with bit 30 flipped.
    PetSetAction {
        pet_guid: u64,
        entries: Vec<(u32, u32)>,
    },
    /// `CMSG_PET_STOP_ATTACK`: the Attack button's second press.
    PetStopAttack {
        pet_guid: u64,
    },
    /// `CMSG_PET_CANCEL_AURA`; the removal returns as a `UNIT_FIELD_AURA` delta on the pet.
    PetCancelAura {
        pet_guid: u64,
        spell_id: u32,
    },
    /// `CMSG_PET_SPELL_AUTOCAST`: the pet spellbook's `ToggleSpellAutocast`, by spell id; the bar's
    /// toggle is [`Self::PetSetAction`]. No reply.
    PetSpellAutocast {
        pet_guid: u64,
        spell_id: u32,
        enabled: bool,
    },
    /// `CMSG_PET_ABANDON`: the menu's Abandon only. Dismiss (`PetDismiss`) is a [`Self::PetAction`]
    /// with word `0x07000003`. Answered by a zero-guid `SMSG_PET_SPELLS`.
    PetAbandon {
        pet_guid: u64,
    },
    /// `CMSG_PET_RENAME`: success arrives as a bumped `UNIT_FIELD_PET_NAME_TIMESTAMP`.
    PetRename {
        pet_guid: u64,
        name: String,
    },
    /// `CMSG_REQUEST_PET_INFO`: the world-enter ask while we hold a charm or summon.
    RequestPetInfo,
    /// `CMSG_ATTACKSWING`; echoed as `SMSG_ATTACKSTART`.
    AttackSwing {
        guid: u64,
    },
    /// `CMSG_ATTACKSTOP`, sent when the target is lost; the weapons stay drawn.
    AttackStop,
    /// `CMSG_CANCEL_AUTO_REPEAT_SPELL`, sent by every local cancel; harmless when the server
    /// cancelled first.
    CancelAutoRepeat,
    /// `CMSG_CANCEL_CAST`: the cancelled record's `castCount` (`0x8062de`), or 0 from a refusal's wand repeat cancel (`0x8082ad`), then the spell.
    CancelCast {
        spell_id: u32,
        count: u8,
    },
    /// `CMSG_CANCEL_CHANNELLING`; the server ignores the spell id the client writes.
    CancelChannelling {
        spell_id: u32,
    },
    /// `CMSG_SETSHEATHED` (0 stowed, 1 melee, 2 ranged); the client sends 1 on starting melee
    /// stowed. Our own pose follows the `UNIT_FIELD_BYTES_2` echo.
    SetSheathed {
        state: u32,
    },
    /// `CMSG_STANDSTATECHANGE` (0 stand, 1 sit, 3 sleep, 8 kneel); our own pose follows the
    /// `UNIT_FIELD_BYTES_1` echo.
    StandStateChange {
        state: u32,
    },
    /// `CMSG_MOUNTSPECIAL_ANIM`: we play MountSpecial (94) locally and ignore our own echo.
    MountSpecial,
    /// `CMSG_GOSSIP_HELLO`: works on any interactable creature (the server's interact check is
    /// passed `UNIT_NPC_FLAG_NONE`, `NPCHandler.cpp:347`).
    GossipHello {
        guid: u64,
    },
    /// `CMSG_GOSSIP_SELECT_OPTION`: the menu's id, the line's `index`, and a coded line's code.
    GossipSelectOption {
        guid: u64,
        menu_id: u32,
        option: u32,
        code: Option<String>,
    },
    /// `CMSG_NPC_TEXT_QUERY`, asked once per `text_id` on menu receipt.
    NpcTextQuery {
        text_id: u32,
        guid: u64,
    },
    /// `CMSG_LIST_INVENTORY`: a vendor-only NPC's direct opener.
    ListInventory {
        guid: u64,
    },
    /// `CMSG_BUY_ITEM`: the item `entry` at 1-based row `slot`; `count` stacks go to the first
    /// free slot.
    BuyItem {
        vendor: u64,
        entry: u32,
        slot: u32,
        count: u32,
    },
    /// `CMSG_BUY_ITEM_IN_SLOT`: a vendor row dropped on a slot. `bag_guid` is the container's, or
    /// the player's own for the backpack and equipment.
    BuyItemInSlot {
        vendor: u64,
        entry: u32,
        slot: u32,
        bag_guid: u64,
        bag_slot: u8,
        count: u32,
    },
    /// `CMSG_SELL_ITEM`; `count` 0 is the whole stack. Success is silent; a refusal is
    /// `SMSG_SELL_ITEM`'s error shape.
    SellItem {
        vendor: u64,
        item_guid: u64,
        count: u32,
    },
    /// `CMSG_BUYBACK_ITEM`: `slot` is the absolute player-array buyback slot 74-85.
    BuybackItem {
        vendor: u64,
        slot: u32,
    },
    /// `CMSG_REPAIR_ITEM`; `item_guid` 0 repairs everything, `guild_bank` from the guild's purse.
    /// No answer packet.
    RepairItem {
        vendor: u64,
        item_guid: u64,
        guild_bank: bool,
    },
    /// `CMSG_GMTICKET_CREATE` from `map`/`pos` where we stand; `more_help` is the follow-up to a
    /// GM's answer.
    GmTicketCreate {
        map: u32,
        pos: [f32; 3],
        text: String,
        need_response: bool,
        more_help: bool,
    },
    /// `CMSG_GMTICKET_UPDATETEXT`: the open ticket's new text.
    GmTicketUpdate {
        text: String,
    },
    /// `CMSG_GMRESPONSE_RESOLVE`: `GMResponseResolve()`.
    GmResponseResolve,
    /// `CMSG_GMTICKET_GETTICKET`: `GetGMTicket()`.
    GmTicketGet,
    /// `CMSG_GMTICKET_DELETETICKET`.
    GmTicketDelete,
    /// `CMSG_GMTICKET_SYSTEMSTATUS`: `GetGMStatus()`.
    GmTicketSystemStatus,
    /// `CMSG_GM_REPORT_LAG`: `GMReportLag(type)` from `map`/`pos` where we stand.
    GmReportLag {
        kind: u32,
        map: u32,
        pos: [f32; 3],
    },
    /// `CMSG_GMSURVEY_SUBMIT`: `GMSurveySubmit()`.
    GmSurveySubmit {
        survey: u32,
        answers: Vec<(u32, u8, String)>,
        comment: String,
    },
    /// `CMSG_BINDER_ACTIVATE`, the `CONFIRM_BINDER` Accept: the only packet in the flow that
    /// binds. Declining sends nothing.
    BinderActivate {
        binder: u64,
    },
    /// `CMSG_SUMMON_RESPONSE`: the `CONFIRM_SUMMON` answer, `agree` for Accept.
    SummonResponse {
        summoner: u64,
        agree: bool,
    },
    /// `MSG_TALENT_WIPE_CONFIRM`, the `CONFIRM_TALENT_WIPE` Accept: the only packet in the flow
    /// that resets. Declining sends nothing.
    TalentWipeConfirm {
        trainer: u64,
    },
    // ── The dialog engine's verbs ──
    /// `ForceLogout()`: `CMSG_PLAYER_LOGOUT` (`0x4A`), only with a live world session.
    ForceLogout,
    /// `AcceptAreaSpiritHeal()`: `CMSG_AREA_SPIRIT_HEALER_QUEUE` with the cached healer.
    AreaSpiritHealerQueue {
        healer: u64,
    },
    /// `CMSG_AREA_SPIRIT_HEALER_QUERY`, asking a newly adopted healer's wave clock. No Lua verb
    /// sends it: only the set-current-healer routine.
    AreaSpiritHealerQuery {
        healer: u64,
    },
    /// `AcceptBattlefieldPort(index, accept)`: `CMSG_BATTLEFIELD_PORT`, the slot's queue word.
    BattlefieldPort {
        queue: u64,
        accept: bool,
    },
    /// `RequestBattlefieldScoreData()`: `MSG_PVP_LOG_DATA`.
    RequestBattlefieldScoreData,
    /// `LeaveBattlefield()`: `CMSG_LEAVE_BATTLEFIELD`, the active slot's queue word.
    LeaveBattlefield {
        queue: u64,
    },
    /// `HearthAndResurrectFromArea()`: `CMSG_HEARTH_AND_RESURRECT`.
    HearthAndResurrect,
    /// The Wintergrasp battle manager's four sends.
    BattlefieldMgr(benilla_ui::script::BattlefieldMgrRequest),
    /// An arena-team send.
    ArenaTeam(ArenaTeamCommand),
    /// A dungeon finder send, queued by its verb or the world-enter cascade.
    Lfg(benilla_ui::script::LfgRequest),
    /// A calendar send, as its 12340 sender writes it.
    Calendar(benilla_protocol::messages::CalendarCommand),
    // ── The tutorial system ──
    /// `FlagTutorial` or an auto-acknowledge: `CMSG_TUTORIAL_FLAG`, the 0-based id.
    TutorialFlag {
        id: u32,
    },
    /// `ClearTutorials()`: `CMSG_TUTORIAL_CLEAR`.
    TutorialClear,
    /// `ResetTutorials()`: `CMSG_TUTORIAL_RESET`.
    TutorialReset,
    // ── The battleground list window ──
    /// `RequestBattlegroundInstanceInfo(index)`: `CMSG_BATTLEFIELD_LIST`.
    BattlefieldList {
        bg_type: u32,
        xp_disabled: bool,
    },
    /// `JoinBattlefield` for a battleground: `CMSG_BATTLEMASTER_JOIN`, battlemaster 0 from the
    /// PvP window.
    BattlemasterJoin {
        battlemaster: u64,
        bg_type: u32,
        instance_id: u32,
        as_group: bool,
    },
    /// `JoinBattlefield` for an arena: `CMSG_BATTLEMASTER_JOIN_ARENA`.
    BattlemasterJoinArena {
        battlemaster: u64,
        slot: u8,
        as_group: bool,
        rated: bool,
    },
    /// `RequestBattlefieldPositions()`: `MSG_BATTLEGROUND_PLAYER_POSITIONS`, throttled to the
    /// reference's 5000 ms.
    RequestBattlefieldPositions,
    // ── The tabard designer ──
    /// The NPC-click ladder's TABARDDESIGNER arm: `MSG_TABARDVENDOR_ACTIVATE`.
    TabardVendorActivate {
        npc: u64,
    },
    /// `TabardModel:Save()` past its checks: `MSG_SAVE_GUILD_EMBLEM`.
    SaveGuildEmblem {
        vendor: u64,
        design: [u32; 5],
    },
    // ── The barber shop ──
    /// `ApplyBarberShopStyle()` past its checks: `CMSG_ALTER_APPEARANCE`'s four ids.
    AlterAppearance {
        styles: [u32; 4],
    },
    /// The ladder's BATTLEMASTER arm: `CMSG_BATTLEMASTER_HELLO` (`0x6d25c0`).
    BattlemasterHello {
        npc: u64,
    },
    /// The world-enter status request: `CMSG_BATTLEFIELD_STATUS`.
    BattlefieldStatusRequest,
    /// `CMSG_BANKER_ACTIVATE` (`0x6d2340`): a pure banker's direct opener (bit 8 the lowest service
    /// bit); a gossip banker goes through the menu. Answered by `SMSG_SHOW_BANK`.
    BankerActivate {
        guid: u64,
    },
    /// `CMSG_SPELLCLICK`: right-click a spellclick NPC, a vehicle to board.
    SpellClick {
        guid: u64,
    },
    /// `CMSG_BUY_BANK_SLOT`: success is only the `PLAYER_BYTES_2` count rising; a refusal is
    /// `SMSG_BUY_BANK_SLOT_RESULT`.
    BuyBankSlot {
        guid: u64,
    },
    /// `CMSG_AUTOBANK_ITEM` (`0x6d2b30`): deposit into the bank.
    AutoBankItem {
        bag: u8,
        slot: u8,
    },
    /// `CMSG_AUTOSTORE_BANK_ITEM` (`0x6d2a40`): withdraw into the bags.
    AutoStoreBankItem {
        bag: u8,
        slot: u8,
    },
    /// `CMSG_TRAINER_LIST`: the refresh after a purchase, which the server does not resend.
    TrainerList {
        trainer: u64,
    },
    /// `CMSG_TRAINER_BUY_SPELL`: success is `SMSG_TRAINER_BUY_SUCCEEDED` and
    /// `SMSG_LEARNED_SPELL`, refusal `SMSG_TRAINER_BUY_FAILED`.
    TrainerBuySpell {
        trainer: u64,
        spell_id: u32,
    },
    /// `MSG_LIST_STABLED_PETS` (`0x6d26c0`): the refresh after each change, none of which returns a
    /// list.
    ListStabledPets {
        npc: u64,
    },
    /// `CMSG_STABLE_PET`: the server picks the first free slot.
    StablePet {
        npc: u64,
    },
    /// `CMSG_UNSTABLE_PET`, only with no pet out; otherwise [`Self::StableSwapPet`].
    UnstablePet {
        npc: u64,
        pet_number: u32,
    },
    /// `CMSG_STABLE_SWAP_PET`.
    StableSwapPet {
        npc: u64,
        pet_number: u32,
    },
    /// `CMSG_BUY_STABLE_SLOT`; a refusal is `SMSG_STABLE_RESULT`'s `ERR_MONEY`.
    BuyStableSlot {
        npc: u64,
    },
    /// `CMSG_LEARN_TALENT`: a `Talent.dbc` row and the 0-based rank to learn, the active
    /// group's next. The server answers with `SMSG_TALENTS_INFO`.
    LearnTalent {
        talent_id: u32,
        rank: u32,
    },
    /// `CMSG_REMOVE_GLYPH`: empty a glyph socket, 0-based.
    RemoveGlyph {
        socket: u32,
    },
    /// `CMSG_EQUIPMENT_SET_SAVE`: a set's guid (0 new), id, name, icon and 19 item guids.
    EquipmentSetSave(benilla_protocol::messages::EquipmentSet),
    /// `CMSG_EQUIPMENT_SET_DELETE`: a saved set's guid.
    EquipmentSetDelete {
        guid: u64,
    },
    /// `CMSG_EQUIPMENT_SET_USE`: per slot the item and where it is.
    EquipmentSetUse {
        slots: [benilla_protocol::messages::EquipmentSetUseSlot;
            benilla_protocol::messages::EQUIPMENT_SET_SLOTS],
    },
    /// `CMSG_SET_TITLE`: show a known title by mask id, -1 for none.
    SetTitle {
        mask_id: i32,
    },
    /// `CMSG_LEARN_PREVIEW_TALENTS`: the preview mode's Learn, each `(talentId, rank)` whose
    /// preview rank passes its learned one.
    LearnPreviewTalents {
        talents: Vec<(u32, u32)>,
    },
    /// `CMSG_PET_LEARN_TALENT`: the pet's next 0-based rank of a talent.
    PetLearnTalent {
        pet_guid: u64,
        talent_id: u32,
        rank: u32,
    },
    /// `CMSG_LEARN_PREVIEW_TALENTS_PET`: the pet's preview Learn.
    LearnPreviewTalentsPet {
        pet_guid: u64,
        talents: Vec<(u32, u32)>,
    },
    /// `CMSG_UNLEARN_SKILL`. No ack: the line leaves only by the `PLAYER_SKILL_INFO` update.
    UnlearnSkill {
        skill_id: u32,
    },
    /// `CMSG_SET_FACTION_ATWAR`, by reputation-list slot. No ack; vmangos drops it in combat.
    SetFactionAtWar {
        rep_list_id: u32,
        at_war: bool,
    },
    /// `CMSG_SET_FACTION_INACTIVE`, by reputation-list slot. No ack.
    SetFactionInactive {
        rep_list_id: u32,
        inactive: bool,
    },
    /// `CMSG_SET_WATCHED_FACTION`: `-1` watches nothing (slot 0 is a real faction). Answered by
    /// `PLAYER_FIELD_WATCHED_FACTION_INDEX`.
    SetWatchedFaction {
        rep_list_id: i32,
    },
    /// `CMSG_GAMEOBJ_USE`: the server answers by GameObject type (a chest with loot, a door with a
    /// `GAMEOBJECT_STATE` flip) or refuses silently.
    GameObjUse {
        guid: u64,
    },
    /// `CMSG_AREATRIGGER`: we entered an `AreaTrigger.dbc` volume. A teleport answers with the
    /// ordinary transfer, a refusal with `SMSG_AREA_TRIGGER_MESSAGE`, most with nothing.
    AreaTrigger {
        trigger_id: u32,
    },
    /// `CMSG_GAMEOBJECT_QUERY`, asked once per entry ([`crate::go_templates`]).
    GameObjectQuery {
        entry: u32,
        guid: u64,
    },
    /// `CMSG_PAGE_TEXT_QUERY` (the server discards `guid`); vmangos answers the whole forward
    /// chain, one response per page.
    PageTextQuery {
        page_id: u32,
        guid: u64,
    },
    /// `CMSG_CAST_SPELL` at a GameObject: an OPEN_LOCK cast on a lock, vein or herb.
    CastSpellGameObject {
        /// The cast attempt's record `castCount` (`0x8050dc`).
        count: u8,
        spell_id: u32,
        go_guid: u64,
    },
    /// An item-targeted cast (`TARGET_FLAG_ITEM` and a packed guid).
    CastSpellItem {
        /// The cast attempt's record `castCount` (`0x8050dc`).
        count: u8,
        spell_id: u32,
        item_guid: u64,
    },
    /// A cast at the trade window's not-traded slot (`TARGET_FLAG_TRADE_ITEM`).
    CastSpellTradeItem {
        /// The cast attempt's record `castCount` (`0x8050dc`).
        count: u8,
        spell_id: u32,
    },
    /// A glyph-socket cast from the book (`TARGET_FLAG_GLYPH_SLOT`, no payload).
    CastSpellGlyph {
        /// The cast attempt's record `castCount` (`0x8050dc`).
        count: u8,
        spell_id: u32,
    },
    /// `CMSG_LOOT` on a unit; the server rejects a GameObject guid, which loots by `GameObjUse`.
    Loot {
        guid: u64,
    },
    /// `CMSG_AUTOSTORE_LOOT_ITEM` (`0x6d2c20`) by the 0-based wire loot slot.
    AutostoreLootItem {
        slot: u8,
    },
    /// `CMSG_LOOT_MONEY` (`0x6d4b90`): answered by `SMSG_LOOT_CLEAR_MONEY`; solo, no
    /// `SMSG_LOOT_MONEY_NOTIFY`.
    LootMoney,
    /// `CMSG_LOOT_RELEASE`: the server ignores `guid` and releases whatever loot it holds for us.
    LootRelease {
        guid: u64,
    },
    /// `CMSG_LOOT_ROLL`, by the `(looted_target, item_slot)` pair; the Lua `rollID` is client-only.
    LootRoll {
        looted_target: u64,
        item_slot: u32,
        roll_type: u8,
    },
    /// `CMSG_LOOT_MASTER_GIVE`: `slot` is the wire slot. Success is `SMSG_LOOT_REMOVED`, a refusal
    /// a `MASTER_*` loot error.
    LootMasterGive {
        guid: u64,
        slot: u8,
        target: u64,
    },
    /// `CMSG_QUESTGIVER_QUERY_QUEST`; answered by `SMSG_QUESTGIVER_QUEST_DETAILS`.
    QuestgiverQuery {
        npc: u64,
        quest: u32,
    },
    /// `CMSG_QUESTGIVER_ACCEPT_QUEST`; the server closes gossip with `SMSG_GOSSIP_COMPLETE`.
    QuestgiverAccept {
        npc: u64,
        quest: u32,
        /// The details panel's start-cheat byte, echoed back.
        start_cheat: u32,
    },
    /// `CMSG_QUESTGIVER_COMPLETE_QUEST`; answered by `SMSG_QUESTGIVER_REQUEST_ITEMS`, or
    /// `OFFER_REWARD` with no required items.
    QuestgiverComplete {
        npc: u64,
        quest: u32,
    },
    /// `CMSG_QUESTGIVER_REQUEST_REWARD`; answered by `SMSG_QUESTGIVER_OFFER_REWARD`.
    QuestgiverRequestReward {
        npc: u64,
        quest: u32,
    },
    /// `CMSG_QUESTGIVER_CHOOSE_REWARD` with the 0-based choice.
    QuestgiverChooseReward {
        npc: u64,
        quest: u32,
        choice: u32,
    },
    /// `CMSG_QUEST_QUERY`: the quest log's ask-once template, needing no NPC.
    QuestQuery {
        quest: u32,
    },
    /// `CMSG_QUERY_QUESTS_COMPLETED`, from `QueryQuestsCompleted()`.
    QueryQuestsCompleted,
    /// `CMSG_QUESTGIVER_STATUS_MULTIPLE_QUERY`, the marker sweep's one ask.
    QuestgiverStatusMultipleQuery,
    /// `CMSG_QUEST_POI_QUERY`: the quests the log holds no POI for.
    QuestPoiQuery {
        quests: Vec<u32>,
    },
    /// `CMSG_QUESTGIVER_STATUS_QUERY` (`0x6d5000`, `0x6d5080`): the overhead `!`/`?` marker.
    QuestgiverStatusQuery {
        npc: u64,
    },
    /// `CMSG_QUESTGIVER_HELLO` (`0x6d1ea0`): re-opens a non-gossip NPC's quest list after a
    /// decline.
    QuestgiverHello {
        npc: u64,
    },
    /// `CMSG_QUESTLOG_REMOVE_QUEST`. No ack: the `PLAYER_QUEST_LOG` slot fields clear.
    QuestlogRemove {
        slot: u8,
    },
    // ── The party quest share ──
    /// `CMSG_PUSHQUESTTOPARTY`; answered by `MSG_QUEST_PUSH_RESULT`s per member.
    PushQuestToParty {
        quest: u32,
    },
    /// `CMSG_QUEST_CONFIRM_ACCEPT`, the escort confirm's Yes; dismissing sends nothing.
    QuestConfirmAccept {
        quest: u32,
    },
    /// `MSG_QUEST_PUSH_RESULT`: our decline of a shared quest, to `sharer`; `quest` is 0 from a
    /// walk-away.
    QuestPushResult {
        sharer: u64,
        quest: u32,
        msg: benilla_protocol::messages::QuestShareMsg,
    },
    // ── Mail ──
    /// `CMSG_GET_MAIL_LIST`: the window's open and refresh.
    GetMailList {
        mailbox: u64,
    },
    /// `CMSG_SEND_MAIL`; `items` are `(send slot, item guid)`, empty for none.
    SendMail {
        mailbox: u64,
        receiver: String,
        subject: String,
        body: String,
        /// The `Stationery.dbc` id.
        stationery: u32,
        /// The `Package.dbc` id, 0 without an item.
        package: u32,
        items: Vec<(u8, u64)>,
        money: u32,
        cod: u32,
    },
    /// `CMSG_MAIL_TAKE_MONEY`.
    MailTakeMoney {
        mailbox: u64,
        mail_id: u32,
    },
    /// `CMSG_MAIL_TAKE_ITEM`: one attachment, by its item guid's low part.
    MailTakeItem {
        mailbox: u64,
        mail_id: u32,
        item_guid_low: u32,
    },
    /// `CMSG_MAIL_MARK_AS_READ`, when a letter opens. No response.
    MailMarkAsRead {
        mailbox: u64,
        mail_id: u32,
    },
    /// `CMSG_MAIL_RETURN_TO_SENDER`, naming the sender.
    MailReturnToSender {
        mailbox: u64,
        mail_id: u32,
        sender: u64,
    },
    /// `CMSG_SET_TAXI_BENCHMARK_MODE`: `SetTaxiBenchmarkMode(on)`.
    SetTaxiBenchmarkMode {
        on: bool,
    },
    /// `CMSG_SKILL_BUY_RANK`: `AcceptSkillUps()`.
    SkillBuyRank {
        lines: Vec<(u32, u32)>,
    },
    /// `CMSG_SKILL_BUY_STEP`: `BuySkillTier(index)`.
    SkillBuyStep {
        line: u32,
    },
    /// `CMSG_CANCEL_TEMP_ENCHANTMENT`: `CancelItemTempEnchantment(slot)`.
    CancelTempEnchantment {
        slot: u32,
    },
    /// `CMSG_AUTOEQUIP_ITEM_SLOT`: `EquipItemByName(item, slot)`.
    AutoEquipItemSlot {
        item: u64,
        slot: u8,
    },
    /// `CMSG_GRANT_LEVEL`: `GrantLevel(unit)`.
    GrantLevel {
        friend: u64,
    },
    /// `CMSG_CHAT_CHANNEL_DECLINE_INVITE`: `DeclineInvite(channel)`.
    DeclineChannelInvite {
        name: String,
    },
    /// `CMSG_OPT_OUT_OF_LOOT`: `SetOptOutOfLoot(on)`.
    OptOutOfLoot {
        on: bool,
    },
    /// `CMSG_REPORT_PVP_AFK`: `ReportPlayerIsPVPAFK(unit)`.
    ReportPvpAfk {
        guid: u64,
    },
    /// `CMSG_COMPLAIN` about a chat line's sender.
    ComplainChat {
        sender: u64,
        sender_word: u32,
        chat_type: u32,
        zone_channel: u32,
        age_secs: u32,
        description: String,
    },
    /// `CMSG_COMPLAIN` about a mail's sender.
    ComplainMail {
        sender: u64,
        mail_id: u32,
    },
    /// `CMSG_MAIL_DELETE`, with a `mail_delete_reason`.
    MailDelete {
        mailbox: u64,
        mail_id: u32,
        reason: u32,
    },
    /// `CMSG_MAIL_CREATE_TEXT_ITEM`; answered by `SMSG_SEND_MAIL_RESULT` with `MADE_PERMANENT`.
    MailCreateTextItem {
        mailbox: u64,
        mail_id: u32,
    },
    /// `CMSG_ITEM_TEXT_QUERY`: a copied letter's text, once per letter item.
    ItemTextQuery {
        item_guid: u64,
    },
    /// `MSG_QUERY_NEXT_MAIL_TIME`: seeds `HasNewMail()` and the recent senders.
    QueryNextMailTime,
    // ── The auction house ──
    // Every verb carries the auctioneer guid.
    /// `MSG_AUCTION_HELLO` (`0x6d2640`): the reply, with the `AuctionHouse.dbc` id, opens the
    /// window.
    AuctionHello {
        auctioneer: u64,
    },
    /// `CMSG_AUCTION_LIST_ITEMS`: the Browse filters and the Browse list's sort criteria.
    AuctionListItems {
        auctioneer: u64,
        query: benilla_protocol::messages::AuctionListQuery,
    },
    /// `CMSG_AUCTION_LIST_OWNER_ITEMS`: our own listings.
    AuctionListOwnerItems {
        auctioneer: u64,
        list_from: u32,
    },
    /// `CMSG_AUCTION_LIST_PENDING_SALES`: our sold auctions whose money is in the mail.
    AuctionListPendingSales {
        auctioneer: u64,
    },
    /// `CMSG_AUCTION_LIST_BIDDER_ITEMS` with the outbid auction ids of this house.
    AuctionListBidderItems {
        auctioneer: u64,
        list_from: u32,
        auction_ids: Vec<u32>,
    },
    /// `CMSG_AUCTION_SELL_ITEM`: one auction of `items` `(guid, count)`; `etime_minutes` is 720,
    /// 1440 or 2880.
    AuctionSellItem {
        auctioneer: u64,
        items: Vec<(u64, u32)>,
        bid: u32,
        buyout: u32,
        etime_minutes: u32,
    },
    /// `CMSG_AUCTION_PLACE_BID`: a `price` equal to a nonzero buyout is the buyout.
    AuctionPlaceBid {
        auctioneer: u64,
        auction_id: u32,
        price: u32,
    },
    /// `CMSG_AUCTION_REMOVE_ITEM`: the seller's cancel.
    AuctionRemoveItem {
        auctioneer: u64,
        auction_id: u32,
    },
    /// `CMSG_QUERY_TIME`, answered into [`ServerWallClock`].
    QueryTime,
    /// `CMSG_INSPECT`: the window paints from the streamed `PLAYER_VISIBLE_ITEM_*` fields; the
    /// send also sets our selection server-side (`MiscHandler.cpp:945`).
    Inspect {
        target: u64,
    },
    /// `MSG_INSPECT_HONOR_STATS` and `MSG_INSPECT_ARENA_TEAMS` (`0x5e9140`): the only source of
    /// another player's honor and teams, whose fields are private. A refusal is silence.
    InspectHonorStats {
        target: u64,
    },
    /// `CMSG_QUERY_INSPECT_ACHIEVEMENTS`: `SetAchievementComparisonUnit`'s query; the answer is
    /// `SMSG_RESPOND_INSPECT_ACHIEVEMENTS`.
    QueryInspectAchievements {
        target: u64,
    },
    // ── Player trade ──
    /// `CMSG_INITIATE_TRADE`: a refusal answers us; success sends the target `BEGIN_TRADE`.
    InitiateTrade {
        target: u64,
    },
    /// `CMSG_BEGIN_TRADE`: accept a request; the server sends `OPEN_WINDOW` to both. Sent only by
    /// [`crate::ui_trade::answer_trade_request`].
    BeginTrade,
    /// `CMSG_IGNORE_TRADE` (`0x119`): the refusal ladder's ignore leg; vmangos answers the
    /// initiator `TRADE_STATUS_IGNORE_YOU`.
    IgnoreTrade,
    /// `CMSG_BUSY_TRADE` (`0x118`): five of the ladder's eight refusal legs; vmangos sends
    /// `TRADE_STATUS_BUSY` to both. The player's own No is [`Self::CancelTrade`].
    BusyTrade,
    /// `CMSG_ACCEPT_TRADE`: the Trade button, carrying the partner's offer state.
    AcceptTrade {
        their_state: u32,
    },
    /// `CMSG_UNACCEPT_TRADE`: drop our accept, stay in the trade.
    UnacceptTrade,
    /// `CMSG_CANCEL_TRADE`.
    CancelTrade,
    /// `CMSG_SET_TRADE_GOLD`: clears both accepts and re-arms the server's 200 ms delay; echoed
    /// in `SMSG_TRADE_STATUS_EXTENDED`.
    SetTradeGold {
        copper: u32,
    },
    /// `CMSG_SET_TRADE_ITEM`: `trade_slot` 0..=6, 6 the not-traded enchant slot.
    SetTradeItem {
        trade_slot: u8,
        bag: u8,
        slot: u8,
    },
    /// `CMSG_CLEAR_TRADE_ITEM`, 0-based slot.
    ClearTradeItem {
        trade_slot: u8,
    },
    /// `CMSG_LOGOUT_REQUEST`: `SMSG_LOGOUT_COMPLETE` becomes a [`LoggedOutMessage`] and a
    /// reconnect to character select.
    Logout,
    /// `CMSG_LOGOUT_CANCEL`; acked by `SMSG_LOGOUT_CANCEL_ACK`.
    LogoutCancel,
    /// `CMSG_JOIN_CHANNEL`: `/join` and the zone auto-join. `channel_id` (the name's
    /// `ChatChannels.dbc` row, 0 for a custom channel), `auto_joined` and `voice` ride only
    /// 3.3.5a's body; [`crate::ui_chat::ChannelState::join_command`] fills them.
    JoinChannel {
        name: String,
        password: String,
        channel_id: u32,
        auto_joined: bool,
        voice: bool,
    },
    /// `CMSG_LEAVE_CHANNEL`; `channel_id` rides only 3.3.5a's body.
    LeaveChannel {
        name: String,
        channel_id: u32,
    },
    /// `CMSG_CHANNEL_LIST`.
    ChannelList {
        name: String,
    },
    /// The channel pane's selection: `CMSG_SET_CHANNEL_WATCH`.
    SetChannelWatch {
        name: String,
    },
    /// `ClearChannelWatch()` (`0x4ffc50`): empty `CMSG_CLEAR_CHANNEL_WATCH`.
    ClearChannelWatch,
    /// The channel pane's roster ask: `CMSG_CHANNEL_DISPLAY_LIST`.
    ChannelDisplayList {
        name: String,
    },
    /// `/random [min] [max]` (`MSG_RANDOM_ROLL`).
    RandomRoll {
        min: u32,
        max: u32,
    },
    /// `DisplayChannelOwner`: `CMSG_CHANNEL_OWNER`.
    ChannelOwner {
        name: String,
    },
    /// `SetChannelOwner`: `CMSG_CHANNEL_SET_OWNER`.
    ChannelSetOwner {
        name: String,
        player: String,
    },
    /// `SetChannelPassword`: `CMSG_CHANNEL_PASSWORD`; empty clears.
    ChannelPassword {
        name: String,
        password: String,
    },
    ChannelModerator {
        name: String,
        player: String,
    },
    ChannelUnmoderator {
        name: String,
        player: String,
    },
    ChannelMute {
        name: String,
        player: String,
    },
    ChannelUnmute {
        name: String,
        player: String,
    },
    ChannelInvite {
        name: String,
        player: String,
    },
    ChannelKick {
        name: String,
        player: String,
    },
    ChannelBan {
        name: String,
        player: String,
    },
    ChannelUnban {
        name: String,
        player: String,
    },
    /// `ChannelToggleAnnouncements`: `CMSG_CHANNEL_ANNOUNCEMENTS`.
    ChannelAnnouncements {
        name: String,
    },
    /// `ChannelModerate`: `CMSG_CHANNEL_MODERATE`.
    ChannelModerate {
        name: String,
    },
    /// `CMSG_PLAYED_TIME`: `show` for `/played` and `RequestTimePlayed`, off for the world
    /// entry's ask that seeds the played clock.
    PlayedTime {
        show: bool,
    },
    /// `CMSG_SOCKET_GEMS`: the socketing window's accept.
    SocketGems {
        item: u64,
        gems: [u64; 3],
    },
    /// `CMSG_ITEM_REFUND_INFO`: ask a refundable purchase's record.
    ItemRefundInfo {
        item: u64,
    },
    /// `CMSG_ITEM_REFUND`: refund a purchase.
    ItemRefund {
        item: u64,
    },
    /// `CMSG_READ_ITEM`: ask to read a book at a bag position.
    ReadItem {
        bag: u8,
        slot: u8,
    },
    /// `CMSG_ITEM_NAME_QUERY`: an entry for the item-name cache.
    ItemNameQuery {
        entry: u32,
    },
    /// An account-data request or upload in the world ([`crate::account_data`]). With no world
    /// writer and the link parked, it goes out on the parked session.
    AccountData(crate::account_data::Wire),
    /// The world is left and the teardown's sends are queued ahead of this: the write thread may
    /// hand the writer back to the character park. Nothing goes on the wire.
    LeftWorld,
    /// A barrier: answered once every command before it is on the wire, the parked session's
    /// included.
    Flush(crossbeam_channel::Sender<()>),
    /// `OpeningCinematic()`: `CMSG_OPENING_CINEMATIC`, empty.
    OpeningCinematic,
    /// A movie's end: `CMSG_COMPLETE_MOVIE`, empty.
    CompleteMovie,
    /// `CMSG_COMPLETE_CINEMATIC`, at the end or skip, or at once for an unresolvable trigger.
    /// Unacked, vmangos keeps visibility on the cinematic camera and nearby NPCs despawn.
    CompleteCinematic,
    /// `CMSG_NEXT_CINEMATIC_CAMERA`, for every shot including the first: the send is in the shot
    /// arm, so a single-camera intro sends one.
    NextCinematicCamera,
    /// Acknowledge a root, water-walk, feather-fall or hover on [`MoveMode::ack_opcode`], with our
    /// live movement status; unacked, the server never applies it. `flags` must carry the mode bit
    /// (or a mid-fall root's pending bit beside `FALLING`): the server takes the word as the new
    /// flags.
    MoveModeAck {
        guid: u64,
        counter: u32,
        mode: MoveMode,
        apply: bool,
        flags: MoveFlags,
        flags2: u16,
        pos: [f32; 3],
        orientation: f32,
        pitch: f32,
        fall_time: u32,
        jump: Option<JumpInfo>,
        transport: Option<TransportPose>,
    },
    /// `CMSG_MOVE_SET_COLLISION_HGT_ACK`: the granted `height` echoed after our live pose.
    CollisionHeightAck {
        guid: u64,
        counter: u32,
        height: f32,
        flags: MoveFlags,
        flags2: u16,
        pos: [f32; 3],
        orientation: f32,
        pitch: f32,
        fall_time: u32,
        jump: Option<JumpInfo>,
        transport: Option<TransportPose>,
    },
    /// `CMSG_MOVE_KNOCK_BACK_ACK`, `launch` echoed as the jump tail. Sent on the frame the mover
    /// takes off, never on receipt: the reference applies then sends in one call, so the wire pose
    /// is post-launch.
    KnockBackAck {
        guid: u64,
        counter: u32,
        launch: JumpInfo,
        flags: MoveFlags,
        flags2: u16,
        pos: [f32; 3],
        orientation: f32,
        pitch: f32,
        transport: Option<TransportPose>,
    },
    /// `CMSG_REPOP_REQUEST`: Release Spirit, or the world entry's own while dead.
    RepopRequest {
        automatic: bool,
    },
    /// `MSG_CORPSE_QUERY`, on becoming a ghost and at each world entry as one.
    CorpseQuery,
    /// `CMSG_WORLD_STATE_UI_TIMER_UPDATE`: ask for the server's UI clock.
    UiTimeRequest,
    /// `CMSG_ACCEPT_LEVEL_GRANT`: accept the pending refer-a-friend level.
    AcceptLevelGrant {
        granter: u64,
    },
    /// `CMSG_CORPSE_MAP_POSITION_QUERY`: where our corpse's unstreamed transport is.
    CorpseMapPositionQuery {
        transport: u32,
    },
    /// `CMSG_RECLAIM_CORPSE`: the server requires a ghost, the delay elapsed and 39 yd.
    ReclaimCorpse {
        corpse: u64,
    },
    /// `CMSG_SELF_RES`: the server casts `PLAYER_SELF_RES_SPELL`. No answer packet.
    SelfRes,
    /// `CMSG_SPIRIT_HEALER_ACTIVATE`: 50% res, 25% durability, sickness from level 11.
    SpiritHealerActivate {
        npc: u64,
    },
    /// `CMSG_RESURRECT_RESPONSE`.
    ResurrectResponse {
        caster: u64,
        accept: bool,
    },
    // ── Group ──
    /// `CMSG_GROUP_INVITE` by name with `InviteUnit`'s flags; acked by `SMSG_PARTY_COMMAND_RESULT`.
    GroupInvite {
        name: String,
        flags: u32,
    },
    /// `CMSG_GROUP_ACCEPT` with `AcceptGroup`'s role bits.
    GroupAccept {
        roles: u32,
    },
    /// `CMSG_GROUP_DECLINE`.
    GroupDecline,
    /// `CMSG_GROUP_UNINVITE` by name, leader only.
    GroupUninvite {
        name: String,
    },
    /// `CMSG_GROUP_UNINVITE_GUID`, `UninviteUnit`'s kick, with its reason.
    GroupUninviteGuid {
        guid: u64,
        reason: String,
    },
    /// `CMSG_GROUP_SET_LEADER`, leader only.
    GroupSetLeader {
        guid: u64,
    },
    /// `CMSG_GROUP_DISBAND` (`0x6d4540`): leave the group, despite the name.
    GroupLeave,
    /// `CMSG_GROUP_RAID_CONVERT`, leader only.
    GroupRaidConvert,
    /// `CMSG_REQUEST_PARTY_MEMBER_STATS`, only on the reference's two edges: a member's object
    /// leaves, or a new roster member's object is not held. No timer.
    RequestPartyMemberStats {
        guid: u64,
    },
    /// `CMSG_LOOT_METHOD` (`0x6d46d0`): `method` 0..4, `threshold` quality 2..4. Leader only.
    LootMethod {
        method: u32,
        master: u64,
        threshold: u32,
    },
    /// `MSG_RAID_TARGET_UPDATE`: `icon` 0..7, `guid` 0 clears it. Leader or assistant only.
    SetRaidTarget {
        icon: u8,
        guid: u64,
    },
    /// `MSG_RAID_TARGET_UPDATE` with `0xff` alone: ask for the whole icon board.
    RequestRaidTargets,
    /// `MSG_MINIMAP_PING`, raw world `(x, y)`. The server relays it to the rest of the group and
    /// ignores it solo, so our own marker is drawn locally.
    MinimapPing {
        x: f32,
        y: f32,
    },
    // ── Raid management ──
    /// `CMSG_GROUP_CHANGE_SUB_GROUP`: by name, 0-based subgroup. Leader or assistant only.
    GroupChangeSubGroup {
        name: String,
        group: u8,
    },
    /// `CMSG_GROUP_SWAP_SUB_GROUP`, two names.
    GroupSwapSubGroup {
        name: String,
        other: String,
    },
    /// `MSG_PARTY_ASSIGNMENT` (`0x6d7290`): set or clear a main tank (0) or main assist (1).
    PartyAssignment {
        assignment: u8,
        set: bool,
        guid: u64,
    },
    /// `CMSG_SET_SAVED_INSTANCE_EXTEND`.
    SavedInstanceExtend {
        map: u32,
        difficulty: u32,
        extend: bool,
    },
    /// `CMSG_GROUP_ASSISTANT_LEADER`, leader only.
    GroupAssistantLeader {
        guid: u64,
        grant: bool,
    },
    /// `MSG_RAID_READY_CHECK` with an empty body, leader only.
    ReadyCheckStart,
    /// `MSG_RAID_READY_CHECK_FINISHED`: the initiator's check closed.
    ReadyCheckFinish,
    /// `MSG_RAID_READY_CHECK` with one byte.
    ReadyCheckAnswer {
        ready: bool,
    },
    /// `CMSG_REQUEST_RAID_INFO`.
    RequestRaidInfo,
    /// `CMSG_RESET_INSTANCES`; answered per instance, `SMSG_INSTANCE_RESET` or `_FAILED`.
    ResetInstances,
    /// `CMSG_INSTANCE_LOCK_RESPONSE`: the lock warning's answer.
    InstanceLockResponse {
        accept: bool,
    },
    /// A client `MSG_SET_DUNGEON_DIFFICULTY`, 0-based.
    SetDungeonDifficulty {
        difficulty: u32,
    },
    /// A client `MSG_SET_RAID_DIFFICULTY`, 0-based.
    SetRaidDifficulty {
        difficulty: u32,
    },
    /// `ChangePlayerDifficulty(difficulty)` (`0x52d8d0`): `CMSG_CHANGEPLAYER_DIFFICULTY` (`0` or `1`).
    ChangePlayerDifficulty {
        difficulty: u32,
    },
    /// `ReportBug` / `ReportSuggestion` (`0x6b22a0`): `CMSG_BUG`.
    ReportBug {
        suggestion: u32,
        content: String,
        description: String,
    },
    // ── Duel ── (a challenge is a `CastSpell` of the duel spell)
    /// `CMSG_DUEL_ACCEPTED`, also the challenger's own auto-accept.
    DuelAccepted {
        arbiter: u64,
    },
    /// `CMSG_DUEL_CANCELLED`: decline, cancel and forfeit alike.
    DuelCancelled {
        arbiter: u64,
    },
    // ── Social ── (added by name, removed by guid)
    /// `CMSG_CONTACT_LIST`: `ShowFriends()`, for the lists `mask` names.
    ContactList {
        mask: u32,
    },
    /// `CMSG_ADD_FRIEND`, with the friend's note.
    AddFriend {
        name: String,
        note: String,
    },
    /// `CMSG_DEL_FRIEND`.
    DelFriend {
        guid: u64,
    },
    /// `CMSG_SET_CONTACT_NOTES`.
    SetContactNotes {
        guid: u64,
        note: String,
    },
    /// `CMSG_ADD_IGNORE`.
    AddIgnore {
        name: String,
    },
    /// `CMSG_DEL_IGNORE`.
    DelIgnore {
        guid: u64,
    },
    /// `CMSG_ADD_VOICE_IGNORE`: `AddMute`.
    AddMute {
        name: String,
    },
    /// `CMSG_DEL_VOICE_IGNORE`.
    DelMute {
        guid: u64,
    },
    /// `CMSG_CHAT_IGNORED` (`0x500180`): the server still delivers ignored chat, so the client
    /// drops it and reports, and the sender hears they are ignored; `reason` 0 for an ignored
    /// sender (`0x50c186`), 1 for a commentator's refused whisper (`0x50c134`).
    ChatIgnored {
        guid: u64,
        reason: u8,
    },
    /// `CMSG_CHAT_FILTERED`: a whisper the spam filter dropped, reported with its sender
    /// (`0x50a6c4`-`0x50a718`).
    ChatFiltered {
        guid: u64,
    },
    /// `CMSG_WHO`, the `/who` filter parsed into wire fields as `SendWho` builds them.
    Who {
        request: Box<WhoRequest>,
    },
    /// `CMSG_TOGGLE_PVP`: nothing changes locally; the answer is the PvP bit, and flagging off
    /// waits out the server's 300 s timer.
    TogglePvp,
    /// `SetPVP(state)`: `CMSG_TOGGLE_PVP` with the state byte.
    SetPvp {
        state: u8,
    },
    /// `CMSG_SHOWING_HELM` with the state asked for; the answer is `PLAYER_FLAGS`' `HIDE_HELM`.
    ShowingHelm {
        show: bool,
    },
    /// `CMSG_SHOWING_CLOAK`, as [`Self::ShowingHelm`].
    ShowingCloak {
        show: bool,
    },
    /// `SetAllowLowLevelRaid(allow)` (`0x51d600`): `CMSG_SET_ALLOW_LOW_LEVEL_RAID1` and `2`.
    SetAllowLowLevelRaid {
        allow: bool,
    },
    // ── Guild ──
    // Members by name; rank 0 is the guild master. A change is answered by a fresh
    // `SMSG_GUILD_ROSTER`, never applied at the send; a refusal by `SMSG_GUILD_COMMAND_RESULT`.
    /// `CMSG_GUILD_QUERY`, the ask-once guild name cache.
    GuildQuery {
        guild_id: u32,
    },
    /// `CMSG_GUILD_CREATE`: vmangos registers it `STATUS_NEVER` (founding is the charter flow).
    #[allow(dead_code)]
    GuildCreate {
        name: String,
    },
    /// `CMSG_GUILD_INVITE`.
    GuildInvite {
        name: String,
    },
    /// `CMSG_GUILD_ACCEPT` (`0x6d4760`): the server holds which invite.
    GuildAccept,
    /// `CMSG_GUILD_DECLINE` (`0x6d47d0`).
    GuildDecline,
    /// `CMSG_GUILD_INFO`: founding date and counts.
    GuildInfoRequest,
    /// `MSG_GUILD_EVENT_LOG_QUERY`: the guild's event log.
    GuildEventLogQuery,
    /// `MSG_GUILD_BANK_MONEY_WITHDRAWN`: today's remaining guild-bank withdrawal.
    GuildBankMoneyWithdrawnRequest,
    /// Any other guild bank send.
    GuildBank(benilla_protocol::messages::GuildBankSend),
    /// `MSG_GUILD_PERMISSIONS`: our rank's rights and bank rights.
    GuildPermissionsRequest,
    /// `CMSG_GUILD_ROSTER`.
    GuildRosterRequest,
    /// `CMSG_GUILD_PROMOTE`.
    GuildPromote {
        name: String,
    },
    /// `CMSG_GUILD_DEMOTE`.
    GuildDemote {
        name: String,
    },
    /// `CMSG_GUILD_LEAVE`: refused to a guild master while others remain.
    GuildLeave,
    /// `CMSG_GUILD_REMOVE`.
    GuildRemove {
        name: String,
    },
    /// `CMSG_GUILD_DISBAND`, guild master only.
    GuildDisband,
    /// `CMSG_GUILD_LEADER`.
    GuildLeader {
        name: String,
    },
    /// `CMSG_GUILD_MOTD`; empty clears.
    GuildMotd {
        motd: String,
    },
    /// `CMSG_GUILD_RANK`: a rank's rights, name and bank half together (`0x5cb21a`).
    GuildRank {
        rank_id: u32,
        rights: u32,
        name: String,
        gold_per_day: u32,
        tabs: [(u32, u32); benilla_protocol::messages::GUILD_BANK_TABS],
    },
    /// `CMSG_GUILD_ADD_RANK`: appended at the bottom.
    GuildAddRank {
        name: String,
    },
    /// `CMSG_GUILD_DEL_RANK`: always the lowest rank; no id on the wire.
    GuildDelRank,
    /// `CMSG_GUILD_SET_PUBLIC_NOTE`.
    GuildSetPublicNote {
        name: String,
        note: String,
    },
    /// `CMSG_GUILD_SET_OFFICER_NOTE`; editing and viewing officer notes are separate rights.
    GuildSetOfficerNote {
        name: String,
        note: String,
    },
    /// `CMSG_GUILD_INFO_TEXT`; returns as the roster's `info` field.
    GuildInfoText {
        text: String,
    },
    // ── Petitions (founding a guild) ──
    // A charter is addressed by its item guid except in the record query. A refusal is
    // `SMSG_GUILD_COMMAND_RESULT`; almost nothing is acked, so nothing is applied at the send.
    /// `CMSG_PETITION_SHOWLIST` (`0x6d2480`).
    PetitionShowList {
        npc: u64,
    },
    /// `CMSG_PETITION_BUY` for the vendor row `index`: success is only the new item.
    PetitionBuy {
        npc: u64,
        name: String,
        index: u32,
    },
    /// `CMSG_PETITION_SHOW_SIGNATURES` (`0x6d6e00`), on use and after a signature lands.
    PetitionShowSignatures {
        item: u64,
    },
    /// `CMSG_PETITION_SIGN`: `byte` is the optional Lua argument (default 1), which vmangos drops.
    PetitionSign {
        item: u64,
        byte: i8,
    },
    /// `CMSG_OFFER_PETITION`: success answers the target, not us; `team_size` is an arena
    /// charter's, 0 for any other.
    OfferPetition {
        team_size: u32,
        item: u64,
        player: u64,
    },
    /// `CMSG_TURN_IN_PETITION`, owner only; a name collision answers a guild command result only.
    TurnInPetition {
        item: u64,
    },
    /// `CMSG_TURN_IN_PETITION` for an arena charter, with its banner.
    TurnInArenaPetition {
        item: u64,
        banner: benilla_protocol::messages::ArenaBanner,
    },
    /// `CMSG_PETITION_QUERY`: the only source of the guild name and signature requirement.
    PetitionQuery {
        petition_id: u32,
        item: u64,
    },
    /// `MSG_PETITION_RENAME`; echoed only on success.
    PetitionRename {
        item: u64,
        name: String,
    },
    /// `MSG_PETITION_DECLINE`: we send the item guid; the owner receives ours.
    #[allow(dead_code)]
    PetitionDecline {
        item: u64,
    },
    // ── Taxi ──
    /// `CMSG_TAXINODE_STATUS_QUERY` with the flight master's guid (`0x6d5130`).
    TaxiNodeStatusQuery {
        guid: u64,
    },
    /// `CMSG_ENABLETAXI` (`0x6d62a0`): a right-click on a flight master whose node we lack,
    /// answered by the learn pair.
    EnableTaxi {
        guid: u64,
    },
    /// `CMSG_TAXIQUERYAVAILABLENODES` (`0x6d6320`): a pure flight master's opener (gossip wins on a
    /// gossip NPC). A known node answers `SMSG_SHOWTAXINODES`; a new one the learn pair, and opens
    /// nothing.
    TaxiQueryNodes {
        guid: u64,
    },
    /// `CMSG_ACTIVATETAXI` (`0x6d63a0`): one hop; answered by `SMSG_ACTIVATETAXIREPLY`.
    ActivateTaxi {
        guid: u64,
        source_node: u32,
        dest_node: u32,
    },
    /// `CMSG_ACTIVATETAXIEXPRESS`: sent when no direct `TaxiPath` edge joins the two nodes, not by
    /// hop count; the node chain in order.
    ActivateTaxiExpress {
        guid: u64,
        nodes: Vec<u32>,
    },
}

/// The realm list (`CMD_REALM_LIST`); the IO thread waits for a [`RealmRequest`]. `failed` is a
/// query that got no answer (`REALM_LIST_FAILED`), `realms` then the list last held.
#[derive(Message)]
pub(crate) struct RealmListMessage {
    pub(crate) realms: Vec<benilla_protocol::RealmInfo>,
    pub(crate) failed: bool,
}

/// The character roster (`SMSG_CHAR_ENUM`); the IO thread waits for [`crate::char_select`] to
/// pick. `realm` is the realm this session connected to.
#[derive(Message)]
pub(crate) struct CharListMessage {
    pub(crate) characters: Vec<benilla_protocol::Character>,
    pub(crate) realm: Option<benilla_protocol::RealmInfo>,
    /// What the roster was fetched for.
    pub(crate) cause: benilla_protocol::RosterCause,
    /// The world session that sent it ([`WorldAuthMessage::epoch`]).
    pub(crate) epoch: u64,
}

/// The world server accepted the authentication: the world connect to `realm` is done and the IO
/// thread is at the character park (`SMSG_AUTH_RESPONSE` success).
#[derive(Message)]
pub(crate) struct WorldAuthMessage {
    pub(crate) realm: benilla_protocol::RealmInfo,
    /// This world session's number, counted per process: what its roster replies carry.
    pub(crate) epoch: u64,
    /// The abandon generation of the attempt that dialed it: behind [`LoginAbandon`], the attempt
    /// was cancelled or disconnected since, and the session is not the screen's.
    pub(crate) generation: u64,
}

/// A roster ask on the world session `epoch` failed on the stream.
#[derive(Message)]
pub(crate) struct RosterFailedMessage {
    pub(crate) epoch: u64,
}

/// A character create or delete result; a refreshed [`CharListMessage`] precedes a success.
/// `code` is the raw `WorldResult` byte.
#[derive(Message, Clone, Copy)]
pub(crate) struct CharActionResultMessage {
    pub(crate) action: benilla_protocol::CharAction,
    pub(crate) code: u8,
}

/// `SMSG_CHARACTER_LOGIN_FAILED`: the picked character was refused. `result` is the raw reason,
/// read by the glue manager (`crate::ui_script::glue_mgr`).
#[derive(Message, Clone, Copy)]
pub(crate) struct CharacterLoginFailedMessage {
    pub(crate) result: u8,
}

/// We entered the world.
#[derive(Message)]
pub(crate) struct EnteredWorldMessage {
    /// The tutorial flags, if `SMSG_TUTORIAL_FLAGS` came during the login handshake.
    pub(crate) tutorial_flags: Option<Vec<u8>>,
}

/// What `SMSG_ADDON_INFO` made of the addons, or `None` if the server did not answer. A resource,
/// since it must exist before the world-entry UI load runs any addon; rewritten on every login from
/// the reply its link got.
#[derive(Resource, Default)]
pub(crate) struct AddonInfoReply(pub(crate) Option<benilla_protocol::messages::AddonReply>);

/// The account's expansion byte from `SMSG_AUTH_RESPONSE`: a resource, as stock FrameXML reads
/// `GetAccountExpansionLevel()` in `ReputationFrame_OnLoad` and `LFDFrame.lua` at file scope.
#[derive(Resource, Default)]
pub(crate) struct AccountExpansion(pub(crate) u8);

/// The rested billing minutes from `SMSG_AUTH_RESPONSE`, the global `GetBillingTimeRested()` reads
/// at the call (`0x511c40`).
#[derive(Resource, Default)]
pub(crate) struct BillingTimeRested(pub(crate) u32);

/// One `CHAT_MSG_SYSTEM` line, such as a GM command's answer: the only evidence of server state
/// with no field, like vmangos god mode (`Unit::m_invincibilityHpThreshold`).
#[derive(Message, Clone)]
pub(crate) struct ServerSaidMessage {
    pub(crate) text: String,
}

/// `SMSG_LOGOUT_COMPLETE`: back to character select. The drain tears down our own entity.
#[derive(Message)]
pub(crate) struct LoggedOutMessage;

/// A login stage, shown as its `LOGIN_STATE_*` string.
#[derive(Message, Clone, Copy)]
pub(crate) struct LoginStageMessage {
    pub(crate) stage: benilla_protocol::LoginStage,
}

/// Queued for a full realm, one per `AUTH_WAIT_QUEUE`; the attempt is still live.
#[derive(Message, Clone)]
pub(crate) struct LoginQueuedMessage {
    pub(crate) position: Option<u32>,
    pub(crate) realm: Option<String>,
}

/// The world session ended. After a logout or a refused character login ([`SessionEnd::LoggedOut`](
/// benilla_protocol::SessionEnd::LoggedOut)) the IO thread is back at character select on the
/// same link; after a loss, at its pre-logon park.
#[derive(Message, Clone)]
pub(crate) struct DisconnectedMessage {
    pub(crate) reason: String,
    pub(crate) end: benilla_protocol::SessionEnd,
    /// The reference's `DISCONNECTED_FROM_SERVER`: back at the account screen, nothing retried.
    /// Decided once in [`Self::new`], so its four readers (teardown, screen, cover, credentials)
    /// cannot disagree.
    pub(crate) session_over: bool,
    /// The last [`KickReason`], `DISCONNECTED_FROM_SERVER`'s argument.
    pub(crate) kick_reason: u8,
}

impl DisconnectedMessage {
    /// `session_over` is false after a logout (the link is kept and character select is what the
    /// player asked for) and in a run declared unattended ([`crate::run_mode::unattended`]), which reconnects. Not the
    /// login env vars: a person's launch line sets them too, and a reconnect would take the
    /// account back from whoever displaced us.
    pub(crate) fn new(reason: String, end: benilla_protocol::SessionEnd) -> Self {
        let session_over =
            end == benilla_protocol::SessionEnd::Lost && !crate::run_mode::unattended();
        Self {
            reason,
            end,
            session_over,
            kick_reason: 0,
        }
    }
}

/// A login attempt failed before the roster; the IO thread is back at its pre-logon park.
/// `terminal` is a failure retrying cannot fix (the server requires Warden, say): never resubmit.
#[derive(Message, Clone)]
pub(crate) struct LoginFailedMessage {
    /// Which server refused us, with which byte; `None` on a transport failure.
    pub(crate) refusal: Option<benilla_protocol::LoginRefusal>,
    pub(crate) reason: String,
    pub(crate) terminal: bool,
}

/// A same-map teleport of our player: snapped at its receipt, acked as the executor runs its event.
#[derive(Message, Clone, Copy, PartialEq, Debug)]
pub(crate) struct TeleportMessage {
    pub(crate) guid: u64,
    pub(crate) counter: u32,
    pub(crate) position: [f32; 3],
    pub(crate) orientation: f32,
    /// `(transport guid, pose in its frame, facing in its frame)`, set when the teleport keeps us
    /// aboard: a transport's own same-map jump moves its passengers this way.
    pub(crate) transport: Option<(u64, [f32; 3], f32)>,
    /// Its place among the frame's forced-move packets ([`ForcedMoveArrivals`]).
    pub(crate) arrival: u64,
}

/// A monster move on the unit we drive, for the mover to build onto its own block at once
/// (`0x73c8e0`): the packet's start, flags, duration, waypoints, final facing and arc as sent, in
/// the transport's frame when `transport` names one. `target` is a target facing's position then.
#[derive(Message, Clone, Debug, PartialEq)]
pub(crate) struct DrivenMove {
    pub(crate) transport: Option<u64>,
    pub(crate) start: [f32; 3],
    pub(crate) spline_id: u32,
    pub(crate) stop: bool,
    pub(crate) flags: u32,
    pub(crate) duration_ms: u32,
    pub(crate) waypoints: Vec<[f32; 3]>,
    pub(crate) facing: benilla_protocol::MonsterMoveFacing,
    pub(crate) target: Option<[f32; 3]>,
    pub(crate) arc: Option<(f32, u32)>,
}

/// The path our own create block carries (`0x6f1240`), for the mover's block.
#[derive(Message, Clone, Debug)]
pub(crate) struct DrivenCreate(pub(crate) benilla_protocol::CreateSpline);

/// An inbound `MSG_MOVE_*` for our own mover: always server-authored (vmangos
/// `MovementInfo::SetAsServerSide`), from GM moves and the anticheat snap-back, with no ack owed.
/// The reference applies it like a remote's, having no mover-guid gate; ours lands in
/// `player::wire_in`.
#[derive(Message, Clone, Copy)]
pub(crate) struct SelfMoveMessage {
    pub(crate) position: [f32; 3],
    pub(crate) orientation: f32,
    /// Merged under [`crate::creature_anim::move_flags::SERVER_AUTHORED`], never assigned.
    pub(crate) flags: MoveFlags,
    /// The second flags word, which the status apply puts on our mover whole (`0x6eb904`).
    pub(crate) flags2: u16,
    pub(crate) pitch: f32,
    pub(crate) fall_time: u32,
    pub(crate) jump: Option<benilla_protocol::JumpInfo>,
    /// The server's deck-local pose for us. Never re-derive it from the boat's transform, which
    /// [`crate::transport::tick_transports`] holds at the far pose across a map seam.
    pub(crate) transport: Option<benilla_protocol::TransportPose>,
}

/// Our own body's create-block mover state: the create block's movement apply (`0x6f1520`) zeroes
/// the active mover's flags and forces these in, so a login or worldport arriving mid-flight is
/// flying at once.
#[derive(Message, Clone, Copy)]
pub(crate) struct SelfCreateMover {
    pub(crate) flags: MoveFlags,
    /// The create's `ON_TRANSPORT` tail: the deck and our pose in its frame (`0x6f1520`).
    pub(crate) transport: Option<benilla_protocol::TransportPose>,
    /// The second flags word, replacing our mover's whole (`0x6eb904`).
    pub(crate) flags2: u16,
    pub(crate) pitch: f32,
}

/// The UI's control flag (`0xbcfb8c`) the verbs read: set at a game start (`0x52b8a0`) and by our
/// own create (`0x513880`), written by the control update for our own unit (`0x520fe0`).
#[derive(Resource, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct ControlFlag(pub(crate) bool);

impl Default for ControlFlag {
    fn default() -> Self {
        Self(true)
    }
}

/// `SMSG_FORCE_*_SPEED_CHANGE` for any unit; the controller answers the one it moves with
/// [`ClientCommand::ForceSpeedAck`] and its live pose.
#[derive(Message, Clone, Copy, PartialEq, Debug)]
pub(crate) struct SpeedChangeMessage {
    pub(crate) guid: u64,
    pub(crate) kind: SpeedKind,
    pub(crate) counter: u32,
    pub(crate) speed: f32,
    /// Its place among the frame's forced-move packets ([`ForcedMoveArrivals`]).
    pub(crate) arrival: u64,
}

/// An acked mode granted or revoked on a unit: the server's `IsFlagAckOpcode` set. The controller
/// applies and acks those naming the unit it moves, with its live pose.
#[derive(Message, Clone, Copy, PartialEq, Debug)]
pub(crate) struct MoveModeMessage {
    /// The unit's guid, echoed in the ack.
    pub(crate) guid: u64,
    pub(crate) counter: u32,
    pub(crate) mode: MoveMode,
    pub(crate) apply: bool,
    /// Its place among the frame's forced-move packets ([`ForcedMoveArrivals`]).
    pub(crate) arrival: u64,
}

/// The wire order of the acked speed and mode packets, which arrive on two message channels: the
/// reference handles each fully before the next, so each ack carries the state its own packet left.
#[derive(Resource, Default)]
pub(crate) struct ForcedMoveArrivals(u64);

impl ForcedMoveArrivals {
    /// The next packet's place.
    pub(crate) fn next(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

/// `SMSG_MOVE_KNOCK_BACK` at our mover; the controller launches and acks.
#[derive(Message, Clone, Copy)]
pub(crate) struct KnockBackMessage {
    /// Our mover's guid, echoed in the ack as a full u64.
    pub(crate) guid: u64,
    pub(crate) counter: u32,
    /// The launch, in the jump tail's convention (`zspeed` down-positive).
    pub(crate) launch: JumpInfo,
    /// Its place among the frame's forced-move packets ([`ForcedMoveArrivals`]).
    pub(crate) arrival: u64,
}

/// `SMSG_TRANSFER_PENDING` as it arrives. The loading screen raises on it, not on
/// [`PendingTransfer`]: AzerothCore sends `SMSG_NEW_WORLD` right behind it, and the worldport
/// takes the latch in the same drain, before any reader of the resource runs.
#[derive(Message, Clone, Copy)]
pub(crate) struct TransferPendingMessage(pub(crate) PendingTransferInfo);

/// A cross-map worldport: snap, swap the map, ack if required.
#[derive(Message, Clone, Copy)]
pub(crate) struct WorldportMessage {
    pub(crate) map_id: u32,
    /// Boat-local when `transport_entry` is set (vmangos `SendNewWorld` sends
    /// `GetTransportPos()`); world otherwise.
    pub(crate) position: [f32; 3],
    pub(crate) orientation: f32,
    pub(crate) needs_ack: bool,
    /// The transport carrying us, from `SMSG_TRANSFER_PENDING` ([`PendingTransfer`]). `None`
    /// means the server detached us and any ride is stale.
    pub(crate) transport_entry: Option<u32>,
}

/// `SMSG_KICK_REASON`'s reason (`[0xb6af98]`, `0x4d9572`), which every later disconnect reports
/// as `DISCONNECTED_FROM_SERVER`'s argument (`0x4dab0c`); never cleared, as the reference's global.
#[derive(Resource, Default)]
pub(crate) struct KickReason(pub(crate) u8);

/// The `SMSG_TRANSFER_PENDING` latch: whether the coming worldport rides a transport. Cleared
/// on abort and disconnect.
#[derive(Resource, Default)]
pub(crate) struct PendingTransfer(pub(crate) Option<PendingTransferInfo>);

#[derive(Clone, Copy)]
pub(crate) struct PendingTransferInfo {
    pub(crate) map_id: u32,
    pub(crate) transport_entry: Option<u32>,
    /// The map the transport leaves, sent with the entry.
    pub(crate) transport_map: Option<u32>,
}

/// `SMSG_PLAY_SOUND`, `PLAY_MUSIC` or `PLAY_OBJECT_SOUND`: a SoundEntries id. An unstreamed
/// `source` plays 2D.
#[derive(Message, Clone, Copy)]
pub(crate) struct ServerSoundMessage {
    pub(crate) kind: ServerSoundKind,
    pub(crate) sound_id: u32,
    pub(crate) source: Option<Entity>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ServerSoundKind {
    Sound2d,
    Music,
    /// A sound on an object; `pushed` is the server's `SMSG_PLAY_OBJECT_SOUND` itself.
    ObjectSound {
        pushed: bool,
    },
}

/// `SMSG_TEXT_EMOTE` or `SMSG_EMOTE`, for the unit's animation; a text emote's voice follows its
/// chat line instead ([`crate::sound::TextEmoteSound`]).
#[derive(Message, Clone, Copy)]
pub(crate) struct EmoteMessage {
    pub(crate) source: Option<Entity>,
    pub(crate) kind: EmoteKind,
    /// Its `PlaySeq` stamp, in packet order.
    pub(crate) seq: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmoteKind {
    /// An `EmotesText.dbc` id.
    Text { text_id: u32 },
    /// An `Emotes.dbc` id (its `EventSoundID`).
    Anim(u32),
}

/// `SMSG_AI_REACTION`: `hostile` is reaction 2 (each melee start), else 0 (the stealth alert).
/// Audio only in the client.
#[derive(Message, Clone, Copy)]
pub(crate) struct AiReactionMessage {
    pub(crate) unit: Entity,
    pub(crate) hostile: bool,
}

/// `SMSG_PET_ACTION_SOUND`: `talk` is `PET_TALK_ORDER` or `PET_TALK_ATTACK`, resolved through the
/// pet's `CreatureSoundData`. Audio only.
#[derive(Message, Clone, Copy)]
pub(crate) struct PetTalkMessage {
    pub(crate) unit: Entity,
    pub(crate) talk: u32,
}

/// `SMSG_PET_DISMISS_SOUND`: a `CreatureModelData` id and a point in Bevy space; no guid, the
/// pet is already gone.
#[derive(Message, Clone, Copy)]
pub(crate) struct PetDismissSoundMessage {
    pub(crate) model_id: u32,
    pub(crate) pos: Vec3,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clock that has run an hour.
    fn clock_an_hour_in() -> GameTime {
        let mut clock = GameTime::new(10, 0, 100, GameTime::MIN_SPEED);
        clock.carried = 60.0;
        clock
    }

    /// A new speed keeps the time the clock has reached and runs on from there.
    #[test]
    fn a_speed_change_keeps_the_current_time() {
        let mut clock = clock_an_hour_in();
        assert_eq!(clock.minute_of_day(), 11 * 60);
        clock.set_timescale(0.5);
        assert_eq!(clock.timescale(), 0.5);
        assert_eq!(clock.minute_of_day(), 11 * 60);
        assert!((clock.day_continuous() - (100.0 + 660.0 / 1440.0)).abs() < 1e-4);
    }

    /// Every speed lands in 12340's `[1/60, 60]` (`0x76cfa0`).
    #[test]
    fn a_speed_is_clamped_to_the_reference_bounds() {
        assert_eq!(GameTime::new(0, 0, 0, 0.0).timescale(), GameTime::MIN_SPEED);
        let mut clock = GameTime::new(0, 0, 0, 1000.0);
        assert_eq!(clock.timescale(), GameTime::MAX_SPEED);
        clock.set_timescale(-1.0);
        assert_eq!(clock.timescale(), GameTime::MIN_SPEED);
    }

    /// A sync moves a clock forward to the packet, never back (`0x76d9a0`).
    #[test]
    fn a_sync_never_runs_the_clock_back() {
        let clock = GameTime::new(14, 5, 100, GameTime::MIN_SPEED);
        let at = |h, m, day| GameTime::new(h, m, day, GameTime::MIN_SPEED);
        assert_eq!(clock.synced(at(14, 2, 100)).minute_of_day(), 14 * 60 + 5);
        assert_eq!(clock.synced(at(14, 8, 100)).minute_of_day(), 14 * 60 + 8);
        let midnight = GameTime::new(23, 59, 100, GameTime::MIN_SPEED);
        let next = midnight.synced(at(0, 1, 101));
        assert_eq!((next.minute_of_day(), next.base_day), (1, 101));
        let held = GameTime::new(0, 1, 101, GameTime::MIN_SPEED).synced(at(23, 59, 100));
        assert_eq!(held.minute_of_day(), 1);
    }

    /// A clock a sync finds ahead holds at its time until the packet's time has run the lead, then
    /// runs on with it (`0x76dae7`, spent by the frame tick at `0x76d941`-`0x76d954`).
    #[test]
    fn a_clock_ahead_holds_until_the_packets_time_catches_up() {
        let clock = GameTime::new(14, 5, 100, GameTime::MIN_SPEED);
        let mut next = clock.synced(GameTime::new(14, 2, 100, GameTime::MIN_SPEED));
        assert_eq!(next.lead_minutes(), 3);
        let after = |next: &mut GameTime, secs: u64| {
            next.received = Instant::now() - std::time::Duration::from_secs(secs);
            next.minute_of_day()
        };
        // 1/60 of a game minute a second: two minutes in, still held.
        assert_eq!(after(&mut next, 120), 14 * 60 + 5, "held");
        assert_eq!(after(&mut next, 181), 14 * 60 + 5, "caught up");
        assert_eq!(
            after(&mut next, 241),
            14 * 60 + 6,
            "runs on with the packet's time"
        );
    }

    /// A re-create of a live object notifies like a delta.
    #[test]
    fn the_merge_emits_one_edge_per_moved_dword_and_none_for_a_first_create() {
        use benilla_protocol::field::{FIELD_UNIT_HEALTH, FIELD_UNIT_LEVEL};
        use benilla_protocol::messages::ObjectType;

        let mut world = World::new();
        world.init_resource::<Messages<FieldChanged>>();
        let unit = world.spawn(Guid(0xF130_0000_0000_0042)).id();
        let drain = |world: &mut World| -> Vec<FieldChanged> {
            world
                .resource_mut::<Messages<FieldChanged>>()
                .drain()
                .collect()
        };

        apply_fields_for_test(
            &mut world,
            unit,
            ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, 100), (FIELD_UNIT_LEVEL, 9)])
                .into_created(ObjectType::Unit),
        );
        assert!(drain(&mut world).is_empty(), "a create is not an edge");

        // The level re-sent unchanged, the health moved.
        apply_fields_for_test(
            &mut world,
            unit,
            ObjectFields::from_pairs(&[(FIELD_UNIT_LEVEL, 9), (FIELD_UNIT_HEALTH, 0)]),
        );
        assert_eq!(
            drain(&mut world),
            vec![FieldChanged {
                entity: unit,
                guid: 0xF130_0000_0000_0042,
                kind: ObjectType::Unit,
                index: FIELD_UNIT_HEALTH,
                old: 100,
                new: 0,
            }],
            "one edge for the dword that moved, carrying the old value; the resend is silent"
        );

        // A re-create of the live guid: health was already 0, so the level is the only edge.
        apply_fields_for_test(
            &mut world,
            unit,
            ObjectFields::from_pairs(&[(FIELD_UNIT_LEVEL, 10)]).into_created(ObjectType::Unit),
        );
        let edges = drain(&mut world);
        assert_eq!(edges.len(), 1);
        assert!(edges[0].unit_field(FIELD_UNIT_LEVEL) && edges[0].old == 9 && edges[0].new == 10);
        assert_eq!(
            world.get::<ObjectStore>(unit).unwrap().0.unit_level(),
            Some(10)
        );
    }

    /// Login env vars alone do not make a run unattended: a person's launch line sets them too.
    #[test]
    fn a_kick_ends_the_session_unless_the_run_declared_itself_driverless() {
        use crate::local_state::test_env::{EnvGuard, ENV_LOCK};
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

    /// The player speeds, vmangos `baseMoveSpeed`.
    fn vanilla() -> MoveSpeeds {
        MoveSpeeds {
            walk: 2.5,
            run: 7.0,
            run_back: 4.5,
            swim: 4.722,
            swim_back: 2.5,
            turn_rate: std::f32::consts::PI,
            ..Default::default()
        }
    }

    /// The walk arm precedes the backward min.
    #[test]
    fn the_walk_arm_outranks_the_backward_min() {
        use crate::creature_anim::move_flags as f;
        let s = vanilla();
        assert_eq!(current_speed(&s, f::FORWARD), 7.0, "plain run");
        assert_eq!(current_speed(&s, f::BACKWARD), 4.5, "the backward min");
        assert_eq!(current_speed(&s, f::FORWARD | f::WALKING), 2.5, "walk");
        assert_eq!(
            current_speed(&s, f::BACKWARD | f::WALKING),
            2.5,
            "walking backwards is a WALK, not a run-back: the walk arm is taken first"
        );
        // A strafing walker likewise.
        assert_eq!(current_speed(&s, f::STRAFE_LEFT | f::WALKING), 2.5);
    }

    /// The swim arm precedes the walk arm.
    #[test]
    fn swimming_is_tested_first_so_there_is_no_swim_walk() {
        use crate::creature_anim::move_flags as f;
        let s = vanilla();
        assert_eq!(
            current_speed(&s, f::FORWARD | f::SWIMMING | f::WALKING),
            s.swim
        );
        assert_eq!(
            current_speed(&s, f::BACKWARD | f::SWIMMING | f::WALKING),
            2.5,
            "the swim arm's own backward min — reached, and unaffected by the walk bit"
        );
    }

    /// x87 `fcompp`, `test ah,0x41`, `jp`: visible only when a server sets a slow field above a
    /// fast one.
    #[test]
    fn every_arm_that_looks_like_a_select_is_really_a_min() {
        use crate::creature_anim::move_flags as f;
        let s = MoveSpeeds {
            walk: 12.0, // a walk-speed buff above run
            run: 7.0,
            run_back: 9.0, // a run-back above run
            swim: 4.0,
            swim_back: 9.0, // a swim-back above swim
            turn_rate: std::f32::consts::PI,
            ..Default::default()
        };
        assert_eq!(current_speed(&s, f::FORWARD | f::WALKING), 7.0);
        assert_eq!(current_speed(&s, f::BACKWARD), 7.0);
        assert_eq!(current_speed(&s, f::FORWARD | f::SWIMMING), 4.0);
        assert_eq!(current_speed(&s, f::BACKWARD | f::SWIMMING), 4.0);
    }

    /// No direction bit is 0. No zero-`walk` fallback: our own create applies the speed block like
    /// any other.
    #[test]
    fn a_mode_is_not_a_motion_and_a_zero_walk_speed_is_a_zero() {
        use crate::creature_anim::move_flags as f;
        let s = vanilla();
        assert_eq!(current_speed(&s, f::MoveFlags::empty()), 0.0);
        assert_eq!(current_speed(&s, f::WALKING), 0.0, "a mode is not a motion");
        assert_eq!(current_speed(&s, f::LEFT | f::ROOT | f::SWIMMING), 0.0);

        let unfilled = MoveSpeeds {
            run: 7.0,
            ..Default::default()
        };
        assert_eq!(
            current_speed(&unfilled, f::FORWARD | f::WALKING),
            0.0,
            "no fallback: `min(walk, run)` with walk 0 is 0"
        );
        assert_eq!(
            current_speed(&unfilled, f::FORWARD),
            7.0,
            "…and the run arm is untouched by it"
        );
    }
    /// The five lanes `SendAddonMessage` sends on (`0x50062b`-`0x500645`).
    #[test]
    fn addon_distributions_map_to_the_clients_own_five_wire_types() {
        use benilla_ui::script::AddonDistribution as D;
        let lanes: Vec<u32> = [D::Party, D::Raid, D::Guild, D::Battleground, D::Whisper]
            .into_iter()
            .map(addon_wire_chat_type)
            .collect();
        assert_eq!(lanes, [0x02, 0x03, 0x04, 0x2C, 0x07]);
    }

    /// The chat bar's lanes: SAY is 1 (`0x50d1d8`), and the leader lanes the verb picks (`0x50d516`,
    /// `0x50d412`, `0x50d4e9`).
    #[test]
    fn chat_kinds_take_the_clients_own_wire_type() {
        for (kind, want) in [
            (ChatKind::Say, Some(0x01)),
            (ChatKind::Party, Some(0x02)),
            (ChatKind::PartyLeader, Some(0x33)),
            (ChatKind::Raid, Some(0x03)),
            (ChatKind::Guild, Some(0x04)),
            (ChatKind::Officer, Some(0x05)),
            (ChatKind::Yell, Some(0x06)),
            (ChatKind::Whisper, Some(0x07)),
            (ChatKind::Emote, Some(0x0A)),
            (ChatKind::Channel, Some(0x11)),
            (ChatKind::Afk, Some(0x17)),
            (ChatKind::Dnd, Some(0x18)),
            (ChatKind::RaidWarning, Some(0x28)),
            (ChatKind::Battleground, Some(0x2C)),
            (ChatKind::RaidLeader, Some(0x27)),
            (ChatKind::BattlegroundLeader, Some(0x2D)),
            (ChatKind::Bn, Some(0x2F)),
            (ChatKind::BnWhisper, Some(0x35)),
            (ChatKind::BnWhisperInform, Some(0x36)),
            (ChatKind::BnConversation, Some(0x37)),
        ] {
            assert_eq!(kind.chat_type(), want, "{kind:?}");
        }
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
