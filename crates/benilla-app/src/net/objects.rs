//! The bridge's object layer: the streamed world's creates, deltas, moves and destroys, movers'
//! speeds and modes, GameObject templates and anims, and items. Each packet is one handler over
//! [`Scene`] whose commands apply before the next packet's, so a create's store and speeds are
//! live components by the time the next packet reads them.
use crate::units::creature_anim::move_flags::MoveFlags;
use benilla_assets::coords::bevy_to_wow;
use benilla_protocol::{
    guid, EntityKind, MonsterMoveFacing, MoveSpeeds, ObjectFields, SpeedKind, SplineMode,
};
use benilla_protocol::{SessionEvent, SessionEventKind};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::game_world::go_templates::GameObjectTemplates;
use crate::items::Items;
use crate::units::names::NameCache;
use benilla_world::model_fade::DespawnFade;
use benilla_world::vis_chain::VisChainOnly;

use super::motion::body::{self as unit_body, SwimOwed};
use super::motion::UnitBody;
use super::motion::{
    create_spline, gameobject_rotation, monster_move_spline, pose_transform, resolve_facing,
    trace_create_spline, trace_move_snap, wire_yaw, write_pose, SplineStopped, ROOT_APPLY_WIPE,
};
use super::parked::{self, ParkedObjects, ALLOC_EXPIRE, PARK_EXPIRE};
use super::{MoveEventCue, NetHandlerApp, RemoteMotion, Spline, UnitMoveModes};
use crate::units::creature_anim::move_event::Repicks;
use benilla_protocol::{CreateSpline, MoverState, TransportPose};
use benilla_session::net::{
    merge_store_fields, ActiveMover, ChannelChanged, FieldChanged, FreshSpawn, Guid, GuidIndex,
    NetCommands, NetEntity, ObjectStore, SelfGuid, SpeedChangeMessage, UnitSpeeds,
};

/// `SMSG_GAMEOBJECT_DESPAWN_ANIM`: AnimationData 157 on the one-shot channel. vmangos sends
/// `SMSG_DESTROY_OBJECT` in the same tick, so the mark is a component queued now, ahead of the
/// closure [`object_destroyed`] queues, not a message.
fn gameobject_despawn_anim(guid: u64, commands: &mut Commands, index: &GuidIndex) {
    debug!("net: gameobject {guid:#x} despawn anim");
    // A GameObject's alone, a transport's too (`0x70bf13`, type mask `0x20`): AzerothCore also
    // sends it for a DynamicObject, ahead of its destroy.
    let gameobject = guid::is_gameobject(guid) || guid::is_transport(guid);
    if let Some(&e) = index.0.get(&guid).filter(|_| gameobject) {
        commands
            .entity(e)
            .insert(crate::game_world::go_anim::DespawnAnimAnnounced);
    }
}

/// Registers the object layer's handlers.
pub(super) fn register(app: &mut App) {
    use SessionEventKind as K;
    app.init_resource::<crate::windows::honor::PvpCooldown>()
        .init_resource::<crate::windows::arena_team::ArenaTeams>()
        .init_resource::<crate::windows::arena_team::RosterThrottle>();
    app.net_handler(K::ObjectCreate, on_object_create)
        .net_handler(K::ItemCreate, on_item)
        .net_handler(K::ItemTemplate, on_item)
        .net_handler(K::ItemTime, on_item)
        .net_handler(K::ItemEnchantTime, on_item)
        .net_handler(K::ObjectMove, on_object_move)
        .net_handler(K::MoveTimeSkipped, on_move_time_skipped)
        .net_handler(K::UnitMove, on_unit_move)
        .net_handler(K::ObjectValues, on_object_values)
        .net_handler(K::ObjectDestroyed, on_object_destroyed)
        .net_handler(K::ObjectsRemoved, on_objects_removed)
        .net_handler(K::ObjectsNear, on_objects_near)
        .net_handler(K::ObjectUpdateEnd, on_object_update_end)
        .net_handler(K::MonsterMove, on_monster_move)
        .net_handler(K::GameObjectInfo, on_gameobject_info)
        .net_handler(K::GameObjectDespawnAnim, on_gameobject_despawn_anim)
        .net_handler(K::SplineMoveMode, on_spline_move_mode)
        .net_handler(K::ForceSpeedChange, on_speed)
        .net_handler(K::SpeedChanged, on_speed)
        .net_handler(K::FlightSplineSync, on_flight_spline_sync)
        .net_handler(K::Disconnected, on_session_end);
}

/// The streamed world as one parameter: the components, caches, lifecycle hooks and edges the
/// object packets touch.
#[derive(SystemParam)]
pub(crate) struct Scene<'w, 's> {
    commands: Commands<'w, 's>,
    net: Res<'w, NetCommands>,
    index: ResMut<'w, GuidIndex>,
    parked: ResMut<'w, ParkedObjects>,
    self_guid: Res<'w, SelfGuid>,
    active_movers: Query<'w, 's, (), With<ActiveMover>>,
    real: Res<'w, Time<Real>>,
    transforms: Query<'w, 's, &'static mut Transform>,
    stores: Query<'w, 's, &'static mut ObjectStore>,
    countdowns: Query<'w, 's, &'static mut crate::items::Countdowns>,
    remote: Query<'w, 's, &'static mut RemoteMotion>,
    modes: Query<'w, 's, &'static mut UnitMoveModes>,
    riders: Query<'w, 's, &'static mut crate::game_world::transport::TransportRider>,
    /// The seated passengers, whose vehicle holds its mount through a dismount (`0x74046f`).
    seated: Query<'w, 's, &'static crate::units::vehicle::Passenger>,
    speeds: Query<'w, 's, &'static mut UnitSpeeds>,
    /// The server-moved units' movement blocks and paths.
    bodies: Query<'w, 's, &'static mut UnitBody>,
    /// The world the bodies' hover query sweeps.
    facets: benilla_world::terrain_stream::WorldFacets<'w>,
    field_changes: MessageWriter<'w, FieldChanged>,
    channel_changes: MessageWriter<'w, ChannelChanged>,
    speed_changes: MessageWriter<'w, SpeedChangeMessage>,
    self_moves: MessageWriter<'w, benilla_session::net::SelfMoveMessage>,
    /// A monster move on the unit we drive, which the mover builds on its own block.
    driven_moves: MessageWriter<'w, benilla_session::net::DrivenMove>,
    /// The path our own create carries, for the mover's block.
    driven_moves_created: MessageWriter<'w, benilla_session::net::DrivenCreate>,
    /// The unit we drive.
    embodied: Query<'w, 's, (), With<benilla_session::net::Embodied>>,
    /// The units on a path, and those a move ended as it was read.
    walks: Query<'w, 's, (), With<Spline>>,
    stopped: Query<'w, 's, (), With<SplineStopped>>,
    /// The units whose move waits for their vehicle's anim, off a path (`0x6eb741`-`0x6eb75f`).
    waits: Query<'w, 's, (), (With<crate::units::vehicle::TransitWait>, Without<Spline>)>,
    /// The transports whose decks a body may ride in their frame.
    decks: Query<'w, 's, (), With<crate::game_world::transport::Transport>>,
    self_creates: MessageWriter<'w, benilla_session::net::SelfCreateMover>,
    control: ResMut<'w, benilla_session::net::ControlFlag>,
    ui: ResMut<'w, crate::ui_host::script::live::UiEvents>,
    signals: NonSendMut<'w, crate::ui_host::script::live::UniqueSignals>,
    /// The current target, whose aura state the usable update watches (`0x716810`).
    selection: Option<Res<'w, crate::target::Selection>>,
    names: Res<'w, NameCache>,
    /// The pet list whose head the pet number's handler compares (`0x72d041`).
    pets: Option<Res<'w, crate::windows::pet::PetList>>,
    items: ResMut<'w, Items>,
    /// The item records' callbacks, in ask order across every subsystem.
    record_waits: NonSendMut<'w, crate::items::RecordWaits>,
    play_seq: ResMut<'w, crate::units::creature_anim::PlaySeq>,
    go_templates: ResMut<'w, GameObjectTemplates>,
    death_net: ResMut<'w, crate::player::death::DeathNet>,
    death_globals: ResMut<'w, crate::player::death::DeathGlobals>,
    player_init: ResMut<'w, crate::player::death::ActivePlayerInit>,
    arena: crate::windows::arena::ArenaInstance<'w>,
    arena_slots: ResMut<'w, crate::windows::arena::ArenaOpponents>,
    pvp: ResMut<'w, crate::windows::honor::PvpCooldown>,
    arena_teams: ResMut<'w, crate::windows::arena_team::ArenaTeams>,
    roster_throttle: ResMut<'w, crate::windows::arena_team::RosterThrottle>,
    group: ResMut<'w, crate::windows::party::GroupState>,
    auras: Query<'w, 's, &'static crate::units::unit_auras::UnitAuras>,
    /// The templates the item watches test the logged quests' required items against.
    quest_log: Option<Res<'w, crate::windows::quest_log::QuestLog>>,
    /// The log's quest rows the stack watch walks.
    quest_rows: Option<NonSend<'w, crate::windows::quest_log::rows::RebuildMarks>>,
    /// `Item.dbc`'s classes the currency slot leg reads (`0x5d98f2`).
    icons: Option<Res<'w, crate::units::entities::ItemDisplays>>,
    /// The refund records the post-init asks (`0x70ae34`).
    refunds: Option<NonSendMut<'w, crate::windows::socket::RefundRecords>>,
    /// `GlyphProperties.dbc`, which the glyph watch tests both values against (`0x6daadb`).
    glyphs: Option<Res<'w, crate::windows::glyph::Glyphs>>,
    /// The possess spell our pet and far-sight watches look up (`0x6d1ab1`, `0x6e5034`).
    possess: (
        ResMut<'w, crate::windows::pet::possess::PossessSpell>,
        Option<Res<'w, crate::windows::action::Spells>>,
        Option<Res<'w, crate::spell::SummonSlots>>,
    ),
}

/// `DYNAMICOBJECT_BYTES`' type byte of a far-sight focus (`0x705338`).
const FAR_SIGHT_FOCUS: u32 = 2;

fn on_object_create(In(ev): In<SessionEvent>, mut sc: Scene) {
    if let SessionEvent::ObjectCreate {
        guid,
        kind,
        display_id,
        position,
        orientation,
        scale,
        speeds,
        mover,
        transport_progress,
        transport,
        spline,
        fields,
        vehicle: _,
        attack_target,
        spawned,
    } = ev
    {
        sc.parked
            .expire_oldest(std::time::Instant::now(), PARK_EXPIRE);
        crate::player::death::net::note_corpse(
            guid,
            kind,
            &fields,
            &sc.self_guid,
            &mut sc.death_net,
        );
        // A create carries every nonzero field, so its tier is the one the unit's init reads.
        let init_tier = fields.unit_anim_tier();
        // A live object takes the create's fields alone: its movement block is skipped
        // (`0x4d6c4d`) and pass 2 runs only the field handlers (`0x4d64be`).
        if let Some(&e) = sc.index.0.get(&guid) {
            trace_create(guid, "live");
            let own = sc.self_guid.0 == Some(guid);
            let merged = merge_fields(
                &mut sc.commands,
                &mut sc.stores,
                &mut sc.field_changes,
                e,
                guid,
                fields,
                own,
                Some(&sc.seated),
            );
            own_flags_watch(&mut sc, guid, merged);
            return;
        }
        // Our player's construction zeroes the far-sight bit's word (`0x6e6b97`).
        if sc.self_guid.0 == Some(guid) {
            sc.ui.world(crate::player::far_sight::at_construct);
        }
        // A unit's post-init replays the control update deferred for it (`0x7401e6`), ahead of a
        // player's own init (`0x6e82ac`); a parked one takes no post-init (`0x4d64ae`).
        if matches!(kind, EntityKind::Unit | EntityKind::Player) && !sc.parked.contains(guid) {
            // Its post-init first signals `UNIT_PET` to its charmer, then its summoner (`0x7400f8`-`0x740127`).
            for owner in [fields.unit_charmed_by(), fields.unit_summoned_by()]
                .into_iter()
                .flatten()
            {
                sc.ui.unit_signal(owner, "UNIT_PET", Vec::new());
            }
            sc.ui
                .world(move |world| crate::player::replay_deferred_control(world, guid));
        }
        // Our own player's init runs its guild change (`0x6e82c0` -> `0x6df7a0`) before the active player's init (`0x6e8378`).
        if sc.self_guid.0 == Some(guid) && kind == EntityKind::Player {
            sc.ui.fire("TABARD_CANSAVE_CHANGED", Vec::new());
            crate::windows::guild::player_guild_signal(&mut sc.ui, guid);
            // Then the guild-recruitment cascade (`0x6e82c5`).
            sc.ui.world(crate::windows::chat::update_guild_status_step);
        }
        // Our own create's init replays the known-spell buffer into the companion lists and updates them, and files the recipes by line (`0x6e8378` -> `0x6e7f50`), ahead of the control below.
        if sc.self_guid.0 == Some(guid) {
            let me = (
                fields.unit_race().unwrap_or(0),
                fields.unit_class().unwrap_or(0),
                fields.unit_shapeshift_form(),
            );
            sc.ui.world(move |world| {
                if let Err(e) =
                    world.run_system_cached_with(crate::windows::companion::active_player_init, me)
                {
                    warn!("companions: the active player's init did not run: {e}");
                }
            });
        }
        // Our own create gives us control (`0x6e80b6`), firing `PLAYER_CONTROL_GAINED` on the flag's
        // edge (`0x71c9a0` -> `0x520fe0`) before the silent re-seed (`0x6e8160` -> `0x513880`).
        if sc.self_guid.0 == Some(guid) && !std::mem::replace(&mut sc.control.0, true) {
            sc.ui.fire("PLAYER_CONTROL_GAINED", Vec::new());
            // The control change's usable update (`0x521007`).
            sc.ui.world(crate::windows::action::usable_cache::step(
                crate::windows::action::usable_cache::Pass::Full,
            ));
        }
        // The same grant hands our body its control back, a possession in hand aside (`0x6e80b6`).
        if sc.self_guid.0 == Some(guid) {
            sc.ui.world(crate::player::hand_back_control_at_create);
        }
        // The control state's re-seed (`0x6e8160` -> `0x513880`): our guid the active mover and
        // its tail run (`0x717c50` -> `0x747f40`), ahead of the UI's world entry.
        if sc.self_guid.0 == Some(guid) {
            sc.ui
                .world(move |world| crate::units::vehicle::take_own_mover(world, guid));
        }
        // The far-sight toggle on a possessed charm, ahead of the world entry (`0x6e8181`).
        if sc.self_guid.0 == Some(guid) {
            sc.ui.world(crate::player::far_sight::at_active_player_init);
        }
        // The UI's world entry runs inside our create (`0x6e8186`).
        if sc.self_guid.0 == Some(guid) {
            sc.ui
                .world(move |world| crate::net::enter_world_at_create(world, guid));
        }
        // Our own create's init refreshes the dead or alive signal after its world entry
        // (`0x6e818b`).
        if sc.self_guid.0 == Some(guid) {
            sc.player_init.0 = true;
            // Then the session's in-game set, which cancels a logout still pending (`0x6e8199`).
            sc.ui
                .world(|world| crate::windows::logout::set_in_game(world, true));
            // Then the cinematic trigger that waited on the init starts (`0x6e819e`, `0x6e81aa`).
            sc.ui.world(crate::game_world::cinematic::start_waiting);
            // The init's PvP cooldown stamp, after the in-game set (`0x6e8378` -> `0x6e81f2`).
            sc.pvp
                .enter(fields.player_flags(), std::time::Instant::now());
        }
        if let Some(m) = mover.filter(|_| sc.self_guid.0 == Some(guid)) {
            sc.self_creates
                .write(benilla_session::net::SelfCreateMover {
                    flags: m.flags,
                    transport,
                    flags2: m.flags2,
                    pitch: m.pitch,
                });
            // The path our own create carries goes onto the mover's block (`0x6f1240`).
            if let Some(s) = spline.clone() {
                sc.driven_moves_created
                    .write(benilla_session::net::DrivenCreate(s));
            }
        }
        // A parked object revives with its fields replaced and, a unit, its movement and attack
        // target re-applied (`0x4d645d` → `0x73c260`); nothing else re-inits.
        let unit = matches!(kind, EntityKind::Unit | EntityKind::Player);
        let pose = unit.then(|| pose_transform(position, mover_placement(orientation, mover)));
        if sc.parked.contains(guid) {
            let Some(e) = revive(&mut sc, guid, Some(fields), pose) else {
                return;
            };
            trace_create(guid, &format!("revived target={attack_target:?}"));
            if unit {
                if let (Some(m), Some(s)) = (mover, speeds) {
                    apply_mover(
                        e,
                        guid,
                        kind,
                        position,
                        orientation,
                        m,
                        s,
                        transport,
                        spline,
                        Some(init_tier),
                        sc.self_guid.0 == Some(guid),
                        unit_body::now_ms(&sc.real),
                        &mut sc.commands,
                        &mut sc.transforms,
                    );
                }
                seed_attack_target(e, attack_target, &mut sc.commands);
            }
            return;
        }
        trace_create(
            guid,
            &format!(
                "fresh{} kind={kind:?} target={attack_target:?} transport={:?} flags={:?}",
                if spawned { " spawned" } else { "" },
                transport.map(|t| t.guid),
                mover.map(|m| format!("{:#x}", m.flags)),
            ),
        );
        sc.parked.expire_oldest_of(
            parked::park_type_of(kind),
            std::time::Instant::now(),
            ALLOC_EXPIRE,
        );
        let arena_side = (kind == EntityKind::Player && sc.self_guid.0 != Some(guid))
            .then(|| fields.player_arena_faction())
            .flatten();
        let own_pet = {
            let charm = fields.unit_charm().unwrap_or(0);
            if charm != 0 {
                charm
            } else {
                fields.unit_summon().unwrap_or(0)
            }
        };
        // A dynamic object of our own cast that is a far-sight focus (`0x705338`-`0x70534d`).
        let far_sight_focus = kind == EntityKind::DynamicObject
            && fields.dynamicobject_bytes().unwrap_or(0) & 0xff == FAR_SIGHT_FOCUS
            && sc.self_guid.0.is_some()
            && fields.dynamicobject_caster() == sc.self_guid.0;
        let mut body = created_body(
            kind,
            sc.self_guid.0 == Some(guid),
            transport,
            position,
            orientation,
            mover,
            speeds,
            spline.as_ref(),
            Some(init_tier),
            unit_body::now_ms(&sc.real),
        );
        // A revived unit runs no constructor (`0x4d6c44`), so only a new one has yet to take its box.
        // A new player's init decides it again, on its own box (`0x6e8397`).
        if let Some(b) = body.as_mut().filter(|b| b.swim_owed != SwimOwed::None) {
            b.swim_owed = match (kind, mover) {
                (EntityKind::Player, Some(m)) => SwimOwed::CreatePlayer {
                    still: m.flags.bits() & benilla_movement::flags::KEEPS_LISTED == 0,
                },
                _ => SwimOwed::Create,
            };
        }
        object_create(
            guid,
            kind,
            display_id,
            position,
            orientation,
            scale,
            speeds,
            mover,
            transport_progress,
            transport,
            spline,
            body,
            fields,
            &mut sc.commands,
            &mut sc.index,
            &sc.names,
            &sc.go_templates,
            &sc.net,
        );
        let Some(&e) = sc.index.0.get(&guid) else {
            return;
        };
        if kind == EntityKind::GameObject {
            sc.commands.queue(move |world: &mut World| {
                crate::game_world::outdoor_pvp::object_enabled(world, guid)
            });
        }
        if matches!(kind, EntityKind::Unit | EntityKind::Player) {
            seed_attack_target(e, attack_target, &mut sc.commands);
        }
        if let Some(m) = mover.filter(|_| unit && sc.self_guid.0 != Some(guid)) {
            seed_unit_word(e, m, Some(init_tier), &mut sc.commands);
        }
        // Another player's init runs its guild change (`0x6e82c0` -> `0x6df7a0`), then, a party
        // slot's, its enable (`0x6e82f0`).
        if kind == EntityKind::Player && crate::windows::party::net::member_enabled(&sc.group, guid)
        {
            sc.signals.unique_signal("PARTY_MEMBER_ENABLE");
        }
        if kind == EntityKind::Player && sc.self_guid.0 != Some(guid) {
            sc.ui.fire("TABARD_CANSAVE_CHANGED", Vec::new());
            crate::windows::guild::player_guild_signal(&mut sc.ui, guid);
            // Then the guild-recruitment cascade, whoever the player is (`0x6e82c5`).
            sc.ui.world(crate::windows::chat::update_guild_status_step);
        }
        // The focus our `PLAYER_FARSIGHT` already names takes the toggle from its own init
        // (`0x70538e` -> `0x6e4940`).
        if far_sight_focus {
            sc.ui
                .world(move |world| crate::player::far_sight::at_focus_init(world, guid));
        }
        // The bool reaches a creature's stand-state seed and an animated GameObject's Spawn.
        if spawned && matches!(kind, EntityKind::Unit | EntityKind::GameObject) {
            sc.commands.entity(e).insert(FreshSpawn);
        }
        // A player of the other arena side, as its init runs inside an arena (`0x6e8300`).
        if let Some(side) = arena_side {
            let (index, stores) = (&sc.index, &sc.stores);
            let pet_of = |g: u64| {
                if g == guid {
                    return Some(own_pet);
                }
                crate::windows::arena::pet_of_store(stores.get(*index.0.get(&g)?).ok()?)
            };
            sc.arena_slots
                .streamed_player(side, &sc.arena, guid, &pet_of, &mut sc.ui);
        }
    }
}

/// Revives a parked guid (`0x4d6ae0`): its entity back with the state it parked with, `delta`
/// merged into its fields with their edges, and `pose` in place of the parked one. The delta's field
/// handlers run once the block's commands apply (`0x4d64be`, `0x4d715c`).
fn revive(
    sc: &mut Scene,
    guid: u64,
    delta: Option<ObjectFields>,
    pose: Option<Transform>,
) -> Option<Entity> {
    let parked = sc.parked.take(guid)?;
    // A party slot's player re-enabled (`0x6e1d81`).
    if benilla_protocol::guid::is_player(guid)
        && crate::windows::party::net::member_enabled(&sc.group, guid)
    {
        sc.signals.unique_signal("PARTY_MEMBER_ENABLE");
    }
    let mut store = parked.store().clone();
    let e = parked::respawn(guid, parked, pose, &mut sc.commands, &mut sc.index);
    // A re-enabled capture point is listed again (`0x70ed50`).
    sc.commands.queue(move |world: &mut World| {
        crate::game_world::outdoor_pvp::object_enabled(world, guid)
    });
    if let Some(delta) = delta {
        // Our own guid never parks (`0x4d7278`), and a vehicle parks with no passengers.
        let merged = merge_into(
            &mut store,
            &mut sc.field_changes,
            e,
            guid,
            delta,
            false,
            None,
        );
        sc.ui.world(move |world| {
            crate::net::handlers::step(world, revived_watches, (guid, merged));
        });
    }
    // Re-enabled player of the other arena side (`0x6e1dbd`, `0x6e1de7`): re-arms slot & forced refresh.
    let revive_arena = benilla_protocol::guid::is_player(guid)
        .then(|| {
            let side = store.player_arena_faction()?;
            let charm = store.unit_charm().unwrap_or(0);
            let own_pet = if charm != 0 {
                charm
            } else {
                store.unit_summon().unwrap_or(0)
            };
            Some((side, own_pet))
        })
        .flatten();
    sc.commands.entity(e).insert(ObjectStore(store));
    if let Some((side, own_pet)) = revive_arena {
        let (index, stores) = (&sc.index, &sc.stores);
        let pet_of = |g: u64| {
            if g == guid {
                return Some(own_pet);
            }
            crate::windows::arena::pet_of_store(stores.get(*index.0.get(&g)?).ok()?)
        };
        sc.arena_slots
            .streamed_player(side, &sc.arena, guid, &pet_of, &mut sc.ui);
    }
    Some(e)
}

/// A revived object's field handlers, over its live store ([`own_flags_watch`]).
fn revived_watches(In((guid, merged)): In<(u64, Merged)>, mut sc: Scene) {
    own_flags_watch(&mut sc, guid, merged);
}

/// Collect item and container field watches for one merged field edge (`0x707720`-`0x708bd0`, `0x5d9600`).
fn collect_item_watch(merged: &mut Merged, e: &FieldChanged) {
    if !matches!(
        e.kind,
        benilla_protocol::messages::ObjectType::Item
            | benilla_protocol::messages::ObjectType::Container
    ) {
        return;
    }
    use benilla_protocol::field::{FIELD_CONTAINER_SLOT_1, FIELD_ITEM_ENCHANTMENT_1_1};
    merged.item_stack |= e.index == benilla_protocol::field::FIELD_ITEM_STACK_COUNT;
    if e.index == benilla_protocol::field::FIELD_ITEM_FLAGS {
        merged.item_flags = Some((e.old, e.new));
    }
    merged.item_durability |= e.index == benilla_protocol::field::FIELD_ITEM_DURABILITY;
    merged.item_charges |= (benilla_protocol::field::FIELD_ITEM_SPELL_CHARGES
        ..benilla_protocol::field::FIELD_ITEM_SPELL_CHARGES + 5)
        .contains(&e.index);
    if e.index == benilla_protocol::field::FIELD_OBJECT_ENTRY {
        merged.item_entry = Some(e.old);
    }
    merged.item_enchants |=
        (FIELD_ITEM_ENCHANTMENT_1_1..FIELD_ITEM_ENCHANTMENT_1_1 + 36).contains(&e.index);
    if e.kind == benilla_protocol::messages::ObjectType::Container
        && (FIELD_CONTAINER_SLOT_1..FIELD_CONTAINER_SLOT_1 + 72).contains(&e.index)
    {
        let j = ((e.index - FIELD_CONTAINER_SLOT_1) / 2) as u8;
        let high = (e.index - FIELD_CONTAINER_SLOT_1) % 2 == 1;
        if merged.bag_slots.last().map(|&(k, _)| k) != Some(j) {
            merged.bag_slots.push((j, (None, None)));
        }
        if let Some((_, (lo, hi))) = merged.bag_slots.last_mut() {
            if high {
                *hi = Some(e.old);
            } else {
                *lo = Some(e.old);
            }
        }
    }
}

/// Container slot watches register with `alwaysFire = 1` (`0x5d9af8`), so a container re-create
/// fires `0x5d9600` for every slot `0..num_slots` even when unchanged (`0x4d5550` -> `0x4d5150`).
fn fill_container_recreate_slots(merged: &mut Merged, store: &ObjectFields) {
    let num_slots = store.container_num_slots().unwrap_or(0).min(36) as u8;
    for j in 0..num_slots {
        if !merged.bag_slots.iter().any(|&(k, _)| k == j) {
            merged.bag_slots.push((j, (None, None)));
        }
    }
    merged.bag_slots.sort_by_key(|&(k, _)| k);
}

/// `UPDATEFLAG_HAS_TARGET`'s guid is the unit's attack target from init (`0x98e560`), the state
/// `SMSG_ATTACKSTART` sets; none clears it.
fn seed_attack_target(e: Entity, target: Option<u64>, commands: &mut Commands) {
    match target {
        Some(t) => {
            commands
                .entity(e)
                .insert(crate::units::creature_anim::Engaged(t));
        }
        None => {
            commands
                .entity(e)
                .remove::<crate::units::creature_anim::Engaged>();
        }
    }
}

/// A mover's rotation: its flags and pitch tilt a swimmer at once, else the plain yaw.
fn mover_placement(orientation: f32, mover: Option<MoverState>) -> Quat {
    mover.map_or_else(
        || wire_yaw(orientation),
        |m| crate::units::creature_anim::swim_body_rotation(orientation, m.flags, m.pitch),
    )
}

/// A block replaces a unit's kept word, a creature's as a player's (`0x6f1520` zeroes it, then
/// merges): a flyer streamed in keeps its `CAN_FLY` and gravity-off bits for the idle pick.
///
/// `init_tier` is a create's or a revive's anim tier (`UNIT_FIELD_BYTES_1` byte 3): the unit's
/// init then sets `HOVER` exactly when the tier is 2 and clears it otherwise, whatever the block
/// said (`0x73fcc0` -> `0x6e9920`). A movement block alone passes `None` and keeps the block's bit.
/// A later tier write does not touch the bit (`0x7167c0` only stores the tier).
fn seed_unit_word(e: Entity, mover: MoverState, init_tier: Option<u8>, commands: &mut Commands) {
    use crate::units::creature_anim::move_flags::{merge_server_authored, HOVER};
    let mut word =
        crate::net::motion::standing_bits(merge_server_authored(MoveFlags::empty(), mover.flags));
    match init_tier {
        Some(2) => word |= HOVER,
        Some(_) => word &= !HOVER,
        None => {}
    }
    commands.entity(e).insert(UnitMoveModes(word));
}

/// Tells `e`'s cue what `told` ran, behind what this frame's packets told before it.
fn tell(commands: &mut Commands, e: Entity, mut told: Repicks) {
    if let Some(cue) = told.take() {
        commands
            .entity(e)
            .queue_silenced(
                move |mut ent: EntityWorldMut| match ent.get_mut::<MoveEventCue>() {
                    Some(mut held) => held.tell(cue),
                    None => {
                        ent.insert(cue);
                    }
                },
            );
    }
}

/// Tells `e`'s cue one event that re-picks.
fn tell_event(commands: &mut Commands, e: Entity) {
    let mut told = Repicks::default();
    told.event(true);
    tell(commands, e, told);
}

/// The landing of the path a unit still holds, run out or not, as a status over it drops it
/// (`0x6ed9db`, `0x6f15ff`): a parabola's, on the word `flags`.
fn dropped_path(body: Option<&UnitBody>, flags: u32) -> Repicks {
    let mut told = Repicks::default();
    if let Some((body, p)) = body.and_then(|b| Some((b, b.path.as_ref()?))) {
        let mut b = body.block;
        b.flags = flags;
        told.path_stopped(p.flags, &b);
    }
    told
}

/// A mover's whole state from a `LIVING` create or a `MOVEMENT` block (`0x6f1520`): its speeds,
/// the path it walks or none, its transport, and its pose; a relayed extrapolation restarts.
fn apply_mover(
    e: Entity,
    guid: u64,
    kind: EntityKind,
    position: [f32; 3],
    orientation: f32,
    mover: MoverState,
    speeds: MoveSpeeds,
    transport: Option<TransportPose>,
    spline: Option<CreateSpline>,
    init_tier: Option<u8>,
    own: bool,
    now: u32,
    commands: &mut Commands,
    transforms: &mut Query<&mut Transform>,
) {
    commands
        .entity(e)
        .remove::<(RemoteMotion, super::motion::RemoteBody, UnitBody)>()
        .insert(UnitSpeeds(speeds));
    if let Some(b) = created_body(
        kind,
        own,
        transport,
        position,
        orientation,
        Some(mover),
        Some(speeds),
        spline.as_ref(),
        init_tier,
        now,
    ) {
        commands.entity(e).insert(b);
    }
    seed_unit_word(e, mover, init_tier, commands);
    // A movement block's transport change (`0x6ea1d0`) carries no cue.
    let ride = unit_rider(kind, transport);
    commands.queue(move |world: &mut World| crate::units::vehicle::set_ride(world, e, ride, false));
    trace_create_spline(guid, spline.as_ref());
    match spline.and_then(create_spline) {
        Some(s) => {
            commands.entity(e).insert(s);
        }
        None => {
            commands.entity(e).remove::<Spline>();
        }
    }
    write_pose(
        commands,
        transforms,
        e,
        position,
        mover_placement(orientation, Some(mover)),
    );
}

/// The movement body a create or movement block gives a server-moved unit (`0x6f1520`): any
/// creature and any other player, whose block 12340 builds and decides as it does a creature's
/// (`0x6eb9a6`, `0x6e8397`) until a relayed move takes it over; never our own, a rider, or a block
/// with no mover. A create's init then sets the hover from the anim tier (`0x6e9920` ->
/// `0x987460`).
#[allow(clippy::too_many_arguments)]
fn created_body(
    kind: EntityKind,
    own: bool,
    transport: Option<TransportPose>,
    position: [f32; 3],
    orientation: f32,
    mover: Option<MoverState>,
    speeds: Option<MoveSpeeds>,
    spline: Option<&CreateSpline>,
    init_tier: Option<u8>,
    now: u32,
) -> Option<UnitBody> {
    let takes = matches!(kind, EntityKind::Unit | EntityKind::Player);
    if !takes || own || transport.is_some() {
        return None;
    }
    let (m, s) = (mover?, speeds?);
    let mut body = UnitBody::created(
        position,
        orientation,
        m.flags.bits(),
        m.flags2,
        m.pitch,
        &s,
        spline,
        now,
    );
    unit_body::init_hover(&mut body, init_tier);
    body.swim_owed = SwimOwed::Status;
    Some(body)
}

/// A unit's rider pose on its transport, `compose_riders`' input.
fn unit_rider(
    kind: EntityKind,
    transport: Option<TransportPose>,
) -> Option<crate::game_world::transport::TransportRider> {
    matches!(kind, EntityKind::Unit | EntityKind::Player)
        .then_some(transport)
        .flatten()
        .map(|t| crate::game_world::transport::TransportRider {
            transport_guid: t.guid,
            local_pos: [t.pos.x, t.pos.y, t.pos.z],
            local_orientation: t.orientation,
            seat: t.seat,
        })
}

/// The `ucr` trace tag: which path a create block took (fresh, revived, or a live object's
/// fields only).
fn trace_create(guid: u64, path: &str) {
    if benilla_assets::trace::enabled_for("ucr") {
        benilla_assets::trace::line("ucr", &format!("{guid:#x} {path}"));
    }
}

/// Items: a descriptor-only create, `SMSG_ITEM_QUERY_SINGLE_RESPONSE` (a miss is cached as `None`
/// and never re-asked), and the lifetime and enchant countdowns, written into the item's own
/// [`crate::items::Countdowns`].
fn on_item(In(ev): In<SessionEvent>, mut sc: Scene) {
    match ev {
        SessionEvent::ItemCreate {
            guid,
            container,
            fields,
        } => {
            sc.parked
                .expire_oldest(std::time::Instant::now(), PARK_EXPIRE);
            // A held item takes the fields alone; a new one runs its post-init (`0x70af80`), a re-enabled one at the update's end (`0x70afb0`).
            let fresh = !sc.index.0.contains_key(&guid);
            let post_init = (fields.object_entry().unwrap_or(0), fields.item_owner());
            if fresh && sc.parked.contains(guid) {
                revive(&mut sc, guid, Some(fields), None);
                return;
            }
            let merged = item_create(
                guid,
                container,
                fields,
                &mut sc.commands,
                &mut sc.index,
                &mut sc.stores,
                &mut sc.field_changes,
                &mut sc.items,
            );
            // A held item's create skips its movement block (`0x4d6c4d`) and runs the field handlers on its fields (`0x4d64be` -> `0x4d5550`): the item and bag watches in field order.
            if let Some(merged) = merged {
                own_flags_watch(&mut sc, guid, merged);
            }
            if fresh {
                item_post_init(&mut sc, guid, post_init);
            }
        }
        SessionEvent::ItemTemplate { entry, info } => {
            let info = info.map(|b| *b);
            debug!("net: item template {entry} → {info:?}");
            let landed = info.is_some();
            sc.items.insert_template(entry, info);
            // The record's callbacks, in ask order across every subsystem that asked (`0x67ca30`); an item's needs it held and the record found (`0x70aeb6`, `0x70aebc`; `0x7078e7`).
            for wait in sc.record_waits.take(entry) {
                record_callback(&mut sc, entry, landed, wait);
            }
        }
        // The reference's item-time handler has two arms that share the item lookup
        // (`TYPEMASK_ITEM`) and differ on a miss.
        SessionEvent::ItemTime { item_guid, seconds } => {
            // An unheld item drops the update, with no queue (`0x1EA`'s arm returns), so an item
            // created after the login re-send (`Player::SendItemDurations`) waits for the next.
            match sc.index.0.get(&item_guid).copied() {
                Some(e) if sc.countdowns.contains(e) => {
                    if let Ok(mut c) = sc.countdowns.get_mut(e) {
                        c.set_lifetime(seconds);
                    }
                    debug!("item duration: item {item_guid:#x} → {seconds}s");
                }
                _ => debug!("item duration: {item_guid:#x} names an item we do not hold — dropped"),
            }
        }
        SessionEvent::ItemEnchantTime {
            item_guid,
            slot,
            seconds,
        } => match sc.index.0.get(&item_guid).copied() {
            Some(e) if sc.countdowns.contains(e) => {
                if let Ok(mut c) = sc.countdowns.get_mut(e) {
                    if c.set_enchant(slot, seconds) {
                        debug!("enchant timer: item {item_guid:#x} slot {slot} → {seconds}s");
                    } else {
                        debug!("enchant timer: item {item_guid:#x} slot {slot} is past the seventh — refused");
                    }
                }
            }
            // `0x1EB`'s miss arm queues on a resolving player's list, and only the active player's
            // is replayed. vmangos names the owner, us (`Player.cpp:11883`, `:12077`), so it queues
            // on the active player.
            _ if sc.self_guid.0.is_some_and(|g| sc.index.0.contains_key(&g)) => {
                sc.items.queue_enchant_time(item_guid, slot, seconds)
            }
            _ => debug!("enchant timer: {item_guid:#x} unheld and no player to queue on — dropped"),
        },
        _ => {}
    }
}

/// One callback on `entry`'s record, answered or denied (`landed`).
fn record_callback(sc: &mut Scene, entry: u32, landed: bool, wait: crate::items::RecordWait) {
    use crate::items::RecordWait;
    match wait {
        RecordWait::PostInit(item) | RecordWait::Entry(item) => {
            let Some(fields) = sc.index.0.get(&item).and_then(|&e| sc.stores.get(e).ok()) else {
                return;
            };
            let owner = fields.0.item_owner();
            if sc.items.template_cached(entry).is_none() {
                return;
            }
            if wait == RecordWait::PostInit(item) {
                item_record_watch(sc, item, (entry, owner));
            } else {
                sc.ui.world(move |world| {
                    crate::windows::items::watch::entry_record(world, item);
                });
            }
        }
        // The quest log's queues `QUEST_LOG_UPDATE` on a found record (`0x5dea43`, `0x5dea49`).
        RecordWait::QuestLog => {
            if landed {
                sc.signals.unique_signal("QUEST_LOG_UPDATE");
            }
        }
        RecordWait::QuestReward(count) => {
            let info = sc.items.template_cached(entry);
            crate::windows::quest::lines::reward_landed(&mut sc.ui, entry, info, count);
        }
        RecordWait::GuildBank(callback) => sc
            .ui
            .world(move |world| crate::windows::guild_bank::record_callback(world, callback)),
        RecordWait::ItemText(item) => sc.ui.world(move |world| {
            crate::windows::item_text::item_record_callback(world, item, landed)
        }),
        RecordWait::Merchant => sc.ui.world(crate::windows::merchant::record_callback),
        RecordWait::Loot(generation) => sc
            .ui
            .world(move |world| crate::windows::loot::record_callback(world, entry, generation)),
        RecordWait::GroupRollStart(roll_id) => sc.ui.world(move |world| {
            crate::windows::loot_roll::start_callback(world, roll_id, entry, landed)
        }),
        RecordWait::GroupRollLine(line_id) => sc.ui.world(move |world| {
            crate::windows::loot_roll::line_record_callback(world, line_id, landed)
        }),
        RecordWait::ItemPush => sc
            .ui
            .world(move |world| crate::windows::loot::push_callback(world, entry, landed)),
        RecordWait::CombatLog(wait) => sc
            .ui
            .world(move |world| crate::spell::combat_log::record_landed(world, wait)),
        // Found or not, the line reads the record again (`0x6cfff0`).
        RecordWait::Inebriation { player, threshold } => sc.ui.world(move |world| {
            crate::windows::notices::inebriation_record_landed(world, entry, player, threshold);
        }),
        // A found record queues `MAIL_INBOX_UPDATE` with the frame's unique signals (`0x56d4be`);
        // an auction notice's subject reads its name at the call.
        RecordWait::MailInbox => {
            if landed {
                sc.signals.unique_signal("MAIL_INBOX_UPDATE");
            }
        }
        // Found or not, one fewer in flight (`0x571520`).
        RecordWait::MailStationery => sc.ui.world(crate::windows::mail::stationery_callback),
        RecordWait::DressUp(pane) => sc.ui.world(move |world| {
            crate::windows::dressup::record_callback(world, entry, landed, pane)
        }),
        RecordWait::Buyback => sc
            .ui
            .world(crate::windows::merchant::buyback_record_callback),
        // The trainer's callback fires on a found record (`0x593ca0`).
        RecordWait::Trainer => {
            if landed {
                sc.ui.fire("TRAINER_DESCRIPTION_UPDATE", Vec::new());
            }
        }
        // The list's product callback counts down whatever the answer (`0x5d9f80`).
        RecordWait::TradeSkillList => sc
            .ui
            .world(crate::windows::tradeskill::list_record_callback),
        // A reagent's or tool's rebuilds on a found record (`0x5de103`).
        RecordWait::TradeSkillItem => sc
            .ui
            .world(move |world| crate::windows::tradeskill::item_record_callback(world, landed)),
        // The petition vendor's callback fires on a found record (`0x5a1f30`).
        RecordWait::PetitionVendor => {
            if landed {
                sc.ui.fire("PETITION_VENDOR_UPDATE", Vec::new());
            }
        }
        RecordWait::Ui(wait) => sc
            .ui
            .write(move |script| script.item_record_callback(entry, landed, wait)),
        // A found record runs the bar's item update.
        RecordWait::ActionBar => {
            if landed {
                sc.ui
                    .world(move |world| crate::windows::action::slots::record_landed(world, entry));
            }
        }
        // An unknown item names "UNKNOWN".
        RecordWait::CastFailure(fail) => sc.ui.world(move |world| {
            crate::windows::action::show_refusal(world, fail);
        }),
        RecordWait::Auction(callback) => sc.ui.world(move |world| {
            crate::windows::auction::record_callback(world, entry, landed, callback);
        }),
        // A found record composes the line again with the player read now; a missing one shows
        // nothing (`0x4fb977`, `0x4fb957`).
        RecordWait::TradeskillLine(caster) => {
            if landed {
                crate::spell::combat_log::chat::tradeskill_create(
                    &mut sc.ui,
                    sc.self_guid.0,
                    caster,
                    entry,
                );
            }
        }
        RecordWait::FeedPetLine(caster) => {
            if landed {
                crate::spell::combat_log::chat::feed_pet(&mut sc.ui, sc.self_guid.0, caster, entry);
            }
        }
    }
}

/// The disconnect: the asks in flight died with the socket, their callbacks with them.
fn on_session_end(In(_): In<SessionEvent>, mut waits: NonSendMut<crate::items::RecordWaits>) {
    waits.clear();
}

/// An `SMSG_UPDATE_OBJECT` movement block: ignored for the mover we control (`0x4d6de5`), else
/// applied whole to the unit (`0x4d6e5c`), a parked one revived first.
fn on_object_move(In(ev): In<SessionEvent>, mut sc: Scene) {
    if let SessionEvent::ObjectMove {
        guid,
        position,
        orientation,
        mover,
        speeds,
        transport,
        spline,
    } = ev
    {
        sc.parked
            .expire_oldest(std::time::Instant::now(), PARK_EXPIRE);
        let live = sc.index.0.get(&guid).copied();
        if sc.self_guid.0 == Some(guid) || live.is_some_and(|e| sc.active_movers.contains(e)) {
            return;
        }
        let pose = pose_transform(position, mover_placement(orientation, Some(mover)));
        let Some(e) = live.or_else(|| revive(&mut sc, guid, None, Some(pose))) else {
            return;
        };
        // A block with no path drops the one held, over the word cleared (`0x6f1584`).
        if spline.is_none() {
            let told = dropped_path(sc.bodies.get(e).ok(), 0);
            tell(&mut sc.commands, e, told);
        }
        apply_mover(
            e,
            guid,
            EntityKind::Unit,
            position,
            orientation,
            mover,
            speeds,
            transport,
            spline,
            // Only a create block runs the unit's init (`0x4d63b0` -> `0x73fcc0`).
            None,
            false,
            unit_body::now_ms(&sc.real),
            &mut sc.commands,
            &mut sc.transforms,
        );
    }
}

/// An observed mover skipped time: only its relay chain moves, as the reference's handler does
/// (`0x71cab0`, `[mover+0xac] += lag`); an unknown guid is dropped, as there.
fn on_move_time_skipped(In(ev): In<SessionEvent>, mut sc: Scene) {
    if let SessionEvent::MoveTimeSkipped { guid, lag_ms } = ev {
        if let Some(mut m) = sc
            .index
            .0
            .get(&guid)
            .and_then(|&e| sc.remote.get_mut(e).ok())
        {
            m.relay.skip_time(lag_ms);
        }
    }
}

fn on_unit_move(In(ev): In<SessionEvent>, mut sc: Scene) {
    if let SessionEvent::UnitMove {
        guid,
        position,
        orientation,
        flags,
        pitch,
        time,
        verb,
        fall_time,
        jump,
        transport,
        flags2,
        spline_elevation,
    } = ev
    {
        let now_ms = sc.real.elapsed_secs_f64() * 1000.0;
        let ours = sc.self_guid.0 == Some(guid);
        let driven = drives(
            sc.index
                .0
                .get(&guid)
                .is_some_and(|&e| sc.active_movers.contains(e)),
            ours,
            sc.active_movers.is_empty(),
        );
        // The active mover takes a speed or height relay's value alone (`0x7406da`-`0x7406ef`); our
        // own body under another mover re-picks as any unit does (`0x7409e8`), its pose unwritten.
        if matches!(verb, benilla_protocol::RelayVerb::Value(_)) && (driven || ours) {
            if let Some(&e) = sc.index.0.get(&guid).filter(|_| !driven) {
                tell_event(&mut sc.commands, e);
            }
            return;
        }
        // Nothing runs on a unit that waits for its vehicle's anim (`0x6ef8b5`), and a status
        // received then is queued for a time no one sets (`0x6eb768`, `0x6eda4d`;
        // docs/DEVIATIONS.md).
        if (sc.index.0.get(&guid)).is_some_and(|&e| sc.waits.contains(e)) {
            return;
        }
        if let Some(&e) = sc.index.0.get(&guid).filter(|_| !driven && !ours) {
            relay_takes_word(e, &sc.remote, &mut sc.modes);
        }
        // Whether its unit has a path (`+0xbc`), over or not, until a status drops it (`0x6edab2`).
        let on_path = sc.index.0.get(&guid).is_some_and(|&e| {
            sc.remote.get(e).map_or_else(
                |_| {
                    let path = sc.bodies.get(e).is_ok_and(|b| b.path.is_some());
                    path || sc.walks.contains(e) || sc.stopped.contains(e)
                },
                |rm| rm.relay.on_path,
            )
        });
        unit_move(
            guid,
            crate::net::motion::RelayMove {
                wire_ms: time,
                position,
                orientation,
                flags,
                pitch,
                fall_time,
                jump,
                transport,
                verb,
                speed: None,
                flags2,
                spline_elevation,
            },
            now_ms,
            on_path,
            &mut sc.commands,
            &sc.index,
            &sc.self_guid,
            &mut sc.remote,
            &sc.bodies,
            &mut sc.transforms,
            &mut sc.self_moves,
        );
    }
}

/// A relay seeding a unit's dead-reckoning merges over its kept word (`0x6eb730`).
fn relay_takes_word(
    e: Entity,
    remote: &Query<&mut RemoteMotion>,
    modes: &mut Query<&mut UnitMoveModes>,
) {
    if remote.contains(e) {
        return;
    }
    if let Ok(mut word) = modes.get_mut(e) {
        word.0 &= !crate::units::creature_anim::move_flags::SERVER_AUTHORED;
    }
}

/// A path keeps a relayed unit's standing word: its install (`0x6eb680`) writes the direction.
fn path_keeps_word(
    e: Entity,
    remote: &Query<&mut RemoteMotion>,
    modes: &mut Query<&mut UnitMoveModes>,
    commands: &mut Commands,
) {
    let Ok(rm) = remote.get(e) else {
        return;
    };
    let kept = crate::net::motion::standing_bits(rm.flags);
    match modes.get_mut(e) {
        Ok(mut word) => word.0 |= kept,
        Err(_) => {
            commands.entity(e).insert(UnitMoveModes(kept));
        }
    }
}

/// Our corpse's `CORPSE_FIELD_FLAGS` can flip to BONES under a live guid; the reclaim latch is
/// re-asked on that edge, as the reference's `FLAGS` handler does.
fn on_object_values(In(ev): In<SessionEvent>, mut sc: Scene) {
    if let SessionEvent::ObjectValues { guid, fields } = ev {
        crate::player::death::net::recheck_corpse(guid, &fields, &sc.self_guid, &mut sc.death_net);
        sc.parked
            .expire_oldest(std::time::Instant::now(), PARK_EXPIRE);
        match sc.index.0.get(&guid).copied() {
            Some(e) => {
                let own = sc.self_guid.0 == Some(guid);
                let merged = merge_fields(
                    &mut sc.commands,
                    &mut sc.stores,
                    &mut sc.field_changes,
                    e,
                    guid,
                    fields,
                    own,
                    Some(&sc.seated),
                );
                // Our own unit's watch syncs the force-move bit in its field order; a mover that
                // is another unit syncs on it too (`0x73c7eb`-`0x73c817`).
                if !own && merged.force_moved {
                    sc.ui.world(move |world| {
                        let mover = world.get_resource::<crate::units::vehicle::MoverGlobal>();
                        if mover.is_some_and(|m| m.0 == guid) {
                            crate::player::mover_sync::sync_at_site(world, true);
                        }
                    });
                }
                own_flags_watch(&mut sc, guid, merged);
            }
            // A parked object revives with the delta (`0x4d6e80`); an unknown guid drops.
            None => {
                revive(&mut sc, guid, Some(fields), None);
            }
        }
    }
}

/// The party hook runs first: the reference's deactivate reads the descriptor about to go.
fn on_object_destroyed(In(ev): In<SessionEvent>, mut sc: Scene) {
    if let SessionEvent::ObjectDestroyed(guid) = ev {
        item_disable_watch(&mut sc, guid);
        sc.ui
            .world(move |world| crate::windows::item_text::item_disabled(world, guid));
        // An item leaves our trade offer (`0x70b0df`).
        if benilla_protocol::guid::is_item(guid) {
            sc.ui.write(move |script| script.trade_item_destroyed(guid));
        }
        // The item's lock goes with its object.
        sc.ui.world(move |world| {
            if let Some(mut locks) =
                world.get_resource_mut::<crate::items::pending_item_ops::PendingItemOps>()
            {
                locks.forget(guid);
            }
        });
        crate::player::death::net::forget_corpse(guid, &mut sc.death_net);
        // The unit's disable clears its threat list (`0x73509e` -> `0x7345c0`), then releases its
        // plate (`0x7350a3`-`0x7350e1`).
        sc.ui
            .world(move |world| crate::windows::threat::unit_disabled(world, guid));
        sc.ui.write(move |script| script.release_nameplate(guid));
        let held = crate::windows::party::net::held_member(&sc.index, &sc.stores, &sc.auras, guid);
        if crate::windows::party::net::member_deactivated(guid, &mut sc.group, held, &sc.net) {
            sc.signals.unique_signal("PARTY_MEMBER_DISABLE");
        }
        object_destroyed(guid, &mut sc.commands, &mut sc.index);
    }
}

/// OUT_OF_RANGE takes the same deactivate as DESTROY in the reference, so a member walking out of
/// range also gets the snapshot and `CMSG_REQUEST_PARTY_MEMBER_STATS`. Our own guid is skipped in
/// both of its loops (`0x4d7278`, `0x4d733b`).
fn on_objects_removed(In(ev): In<SessionEvent>, mut sc: Scene) {
    if let SessionEvent::ObjectsRemoved(mut guids) = ev {
        sc.parked
            .expire_oldest(std::time::Instant::now(), PARK_EXPIRE);
        guids.retain(|&g| sc.self_guid.0 != Some(g));
        // The exits their vehicles' leaving causes wait for the last object (`0x4d7230`).
        sc.commands.queue(crate::units::vehicle::begin_removals);
        let mut held_for_unseen = Vec::new();
        for &guid in &guids {
            // `0x4d72ce` -> `0x54abf0`: arena out-of-range `"unseen"` before object deactivation,
            // for an object the manager holds (`0x4d72b1`). The object leaves the manager only
            // after it (`0x4d72d6`-`0x4d7305`), so its removal is a later step of this handler.
            if sc.arena.active() && sc.index.0.contains_key(&guid) {
                let (index, stores) = (&sc.index, &sc.stores);
                let pet_of = |g: u64| {
                    crate::windows::arena::pet_of_store(stores.get(*index.0.get(&g)?).ok()?)
                };
                sc.arena_slots
                    .mark_left_view(guid, &sc.arena, &pet_of, &mut sc.ui);
                held_for_unseen.push(guid);
            }
            item_disable_watch(&mut sc, guid);
            sc.ui
                .world(move |world| crate::windows::item_text::item_disabled(world, guid));
            // The unit's disable clears its threat list (`0x73509e` -> `0x7345c0`), then releases
            // its plate (`0x7350a3`-`0x7350e1`).
            sc.ui
                .world(move |world| crate::windows::threat::unit_disabled(world, guid));
            sc.ui.write(move |script| script.release_nameplate(guid));
            let held =
                crate::windows::party::net::held_member(&sc.index, &sc.stores, &sc.auras, guid);
            if crate::windows::party::net::member_deactivated(guid, &mut sc.group, held, &sc.net) {
                sc.signals.unique_signal("PARTY_MEMBER_DISABLE");
            }
            if held_for_unseen.contains(&guid) {
                sc.ui.world(move |world| object_left_range(world, guid));
            }
        }
        guids.retain(|g| !held_for_unseen.contains(g));
        objects_removed(guids, &mut sc.commands, &mut sc.index);
        // Behind the removals above (`0x4d7391`).
        sc.commands.queue(crate::units::vehicle::end_removals);
    }
}

/// [`objects_removed`] for one guid as a step of its own, inside the handler's run.
fn object_left_range(world: &mut bevy::ecs::world::World, guid: u64) {
    let Some(e) = world
        .get_resource_mut::<GuidIndex>()
        .and_then(|mut index| index.0.remove(&guid))
    else {
        return;
    };
    if world
        .get::<crate::game_world::transport::Transport>(e)
        .is_none()
    {
        parked::park_entity(world, guid, e, std::time::Instant::now());
    }
    if let Ok(ent) = world.get_entity_mut(e) {
        tear_down(ent);
    }
}

/// `NEAR_OBJECTS`: each parked guid but ours revives as it parked (`0x4d6f40`).
fn on_objects_near(In(ev): In<SessionEvent>, mut sc: Scene) {
    if let SessionEvent::ObjectsNear(guids) = ev {
        sc.parked
            .expire_oldest(std::time::Instant::now(), PARK_EXPIRE);
        for guid in guids {
            if sc.self_guid.0 != Some(guid) && !sc.index.0.contains_key(&guid) {
                revive(&mut sc, guid, None, None);
            }
        }
    }
}

/// The update's end: each object it revived, in revive order, runs its re-enable handler
/// (`0x4d7190`-`0x4d7202`); a unit's replays the control update deferred for it (`0x74039f`), an
/// item's is its post-init (`0x70afb0`).
fn on_object_update_end(In(ev): In<SessionEvent>, mut sc: Scene) {
    let SessionEvent::ObjectUpdateEnd = ev else {
        return;
    };
    for guid in sc.parked.take_reenabled() {
        if guid::is_item(guid) {
            let item = sc.index.0.get(&guid).and_then(|&e| sc.stores.get(e).ok());
            if let Some(s) = item {
                let post_init = (s.0.object_entry().unwrap_or(0), s.0.item_owner());
                item_post_init(&mut sc, guid, post_init);
            }
            continue;
        }
        sc.ui
            .world(move |world| crate::player::replay_deferred_control(world, guid));
    }
}

/// A monster move (`0x73f590`) on a held unit: its voluntary-exit byte first, then the move, now
/// or held whole for the seat anim of the vehicle it boards or leaves.
fn on_monster_move(In(ev): In<SessionEvent>, world: &mut World) {
    let SessionEvent::MonsterMove {
        guid,
        transport,
        seat,
        exit_voluntary,
        ..
    } = ev
    else {
        return;
    };
    let Some(&e) = world.resource::<GuidIndex>().0.get(&guid) else {
        return;
    };
    // A walk over has faced its unit as it ended (`0x6eb0b0`), before this move does.
    if world.get::<super::motion::WalkEndFacing>(e).is_some() {
        let _ = world.run_system_cached(super::motion::apply_walk_end_facing);
    }
    crate::units::vehicle::set_exit_voluntary(world, e, exit_voluntary);
    if !crate::units::vehicle::hold_move(world, e, transport, seat, &ev) {
        // One run at its wait's end flushes nothing (`0x7479bd`).
        crate::player::flush_for_move(world, guid);
        let cue = super::motion::flush_relay(world, e, true);
        run_monster_move(world, ev, cue);
    }
}

/// The GameObject flag of a transport (`0x712f20`).
const GO_FLAG_TRANSPORT: u32 = 0x8;

/// Runs a monster move whole (`0x73c8e0`), at its receipt or at the end of its wait (`0x747990`),
/// its events fired as a handler's are.
pub(crate) fn run_monster_move(world: &mut World, ev: SessionEvent, cue: bool) {
    if let Err(e) = world.run_system_cached_with(take_monster_move, (ev, cue)) {
        error!("net: a monster move did not run: {e}");
    }
    crate::ui_host::script::live::fire_handler_events(world);
}

fn take_monster_move(
    In((ev, cue)): In<(SessionEvent, bool)>,
    mut sc: Scene,
    player: Option<Res<crate::player::Player>>,
) {
    if let SessionEvent::MonsterMove {
        guid,
        transport,
        seat,
        exit_voluntary: _,
        start,
        spline_id,
        path,
        facing,
        stop,
        duration_ms,
        flying,
        run_mode: _,
        arc,
        facing_fixed,
        falling,
        animation,
        cycle,
        spline_flags,
        waypoints,
    } = ev
    {
        // A move onto a transport not held, or onto an object that is none, is dropped whole
        // (`0x6ec43d`, `0x73c93b`-`0x73c949`), but not one on the ride already held (`0x6ec414`).
        let rides = sc
            .index
            .0
            .get(&guid)
            .and_then(|&e| sc.riders.get(e).ok())
            .map(|r| (r.transport_guid, r.seat));
        let boards = |t: u64| {
            rides == Some((t, seat))
                || sc.index.0.get(&t).is_some_and(|&te| {
                    sc.decks.contains(te)
                        || sc.stores.get(te).is_ok_and(|s| {
                            s.is_unit() || s.0.gameobject_flags() & GO_FLAG_TRANSPORT != 0
                        })
                })
        };
        if transport.is_some_and(|t| !boards(t)) {
            debug!("net: a monster move of {guid:#x} names no transport held: {transport:#x?}");
            return;
        }
        let entity = sc.index.0.get(&guid).copied();
        if let Some(e) = entity {
            // An applied monster move re-picks the base (`0x73c8e0` ends in `0x73ac30` at
            // `0x73d28c`), path, snap or stop alike.
            sc.commands
                .entity(e)
                .insert(crate::net::MonsterMoveCue::next());
        }
        // The unit we drive builds the path on its own block, on the ground or on a deck; a seat's
        // path on a vehicle stays the rider's.
        let deck = |t: u64| sc.index.0.get(&t).is_some_and(|&te| sc.decks.contains(te));
        let driven = entity
            .filter(|&e| {
                drives(
                    sc.embodied.contains(e),
                    sc.self_guid.0 == Some(guid),
                    sc.embodied.is_empty(),
                )
            })
            .filter(|_| transport.is_none_or(deck));
        // The movement layer moves any unit by its path but ours, and a deck path stays the
        // rider's.
        let bodied = entity.filter(|&e| {
            transport.is_none() && sc.self_guid.0 != Some(guid) && !sc.active_movers.contains(e)
        });
        // Our own body away from the mover we drive keeps its root in its own modes; a seat's
        // path stays the rider's.
        let aside = entity.is_some_and(|e| !sc.embodied.contains(e)) && !sc.embodied.is_empty();
        let own_root = player
            .as_ref()
            .filter(|_| aside && sc.self_guid.0 == Some(guid) && transport.is_none_or(deck))
            .map(|p| p.body_rooted());
        // A rooted unit takes no path; one with no body keeps its relay state.
        let rooted = root_refuses_path(
            own_root.unwrap_or_else(|| modes_of(guid, &sc.index, &sc.modes).rooted()),
            falling,
            arc.is_some(),
        );
        if let Some(e) = entity.filter(|_| bodied.is_some() || !rooted || transport.is_some()) {
            path_keeps_word(e, &sc.remote, &mut sc.modes, &mut sc.commands);
        }
        // A falling path's install (`0x98c770`) ends the flight the word holds; a stop or a snap
        // installs none. Queued behind the word the line above may only now insert.
        let installs = !stop
            && duration_ms != 0
            && path.len() >= 2
            && spline_flags & benilla_movement::spline::SNAPS == 0;
        if let Some(e) = entity.filter(|_| falling && installs) {
            sc.commands
                .entity(e)
                .entry::<UnitMoveModes>()
                .and_modify(|mut word| word.stop_flying());
        }
        // Every move drops an owed tier change (`0x73c8e0` clears the in-transition flag); a path
        // carrying `SPLINEFLAG_ANIMATION` owes its own (`0x6e9780`), which a body's path starts.
        if let Some(e) = entity {
            let mut ec = sc.commands.entity(e);
            ec.remove::<crate::units::creature_anim::PendingSplineTier>();
            // Parabolic (`0x800`) takes precedence over animation (`0x200000`) in `0x73c8e0`.
            let starts = !rooted && !stop && duration_ms != 0 && path.len() >= 2 && arc.is_none();
            if let Some(a) = animation.filter(|_| starts && bodied.is_none()) {
                ec.insert(crate::units::creature_anim::PendingSplineTier::new(
                    a.tier,
                    a.effect_start_ms,
                    duration_ms,
                ));
            }
        }
        if let Some(e) = driven {
            driven_move(
                &mut sc,
                e,
                transport,
                start,
                spline_id,
                path,
                facing,
                stop,
                duration_ms,
                flying,
                arc,
                facing_fixed,
                falling,
                cycle,
                spline_flags,
                waypoints,
            );
            return;
        }
        // Our own body off the mover flushes its own queue and takes the move on its own path
        // (`0x73c8e0`, `0x73c90b`); a seat's stays on the legacy walk too.
        if aside && sc.self_guid.0 == Some(guid) {
            let seat = transport.is_some_and(|t| !deck(t));
            let target = facing_target(&sc, facing);
            let m = benilla_session::net::DrivenMove {
                transport,
                start,
                spline_id,
                stop,
                flags: spline_flags,
                duration_ms,
                waypoints: waypoints.clone(),
                facing,
                target,
                arc: arc.map(|a| (a.vertical_acceleration, a.effect_start_ms)),
            };
            sc.ui
                .world(move |world| crate::player::our_body_move_at_receipt(world, m, seat));
        }
        // Where the unit was drawn before the move, for the trace and a falling path's start.
        let drawn_at = entity
            .and_then(|e| sc.transforms.get(e).ok())
            .map(|t| bevy_to_wow(t.translation));
        // Its movement facing in the world: on a transport through that (`0x98c730`), a relayed one's
        // its body's.
        let faces = entity.and_then(|e| {
            let drawn = super::motion::yaw_of(sc.transforms.get(e).ok()?.rotation);
            let Ok(ride) = sc.riders.get(e) else {
                let rm = sc.remote.get(e).ok().filter(|_| !sc.walks.contains(e));
                return Some(rm.map_or(drawn, |rm| rm.orientation));
            };
            let carrier = sc.index.0.get(&ride.transport_guid);
            let yaw = |t: &Transform| super::motion::yaw_of(t.rotation) + ride.local_orientation;
            Some(
                carrier
                    .and_then(|&t| sc.transforms.get(t).ok())
                    .map_or(drawn, yaw),
            )
        });
        // The move takes the unit off its transport first (`0x73c926` -> `0x98c730`): it stands in the
        // world where that carried it.
        let off = bodied.filter(|&e| sc.riders.contains(e)).and_then(|e| {
            let own = sc.transforms.get(e).ok()?;
            Some(own.translation).zip(faces)
        });
        let took = bodied.map(|e| {
            let now = unit_body::now_ms(&sc.real);
            let mut seeded = None;
            let body = match sc.bodies.get_mut(e) {
                Ok(b) => b.into_inner(),
                Err(_) => seeded.insert(seed_body(
                    e,
                    drawn_at,
                    sc.walks.contains(e),
                    &sc.remote,
                    &sc.speeds,
                    &sc.transforms,
                )),
            };
            if let Some((at, yaw)) = off {
                body.off_transport(at, yaw);
            }
            let index = &sc.index;
            let transforms = &sc.transforms;
            let target = |g: u64| {
                index
                    .0
                    .get(&g)
                    .and_then(|&te| transforms.get(te).ok())
                    .map(|t| {
                        let [x, y, z] = bevy_to_wow(t.translation);
                        benilla_movement::math::Vec3::new(x, y, z)
                    })
            };
            unit_body::monster_move(
                body,
                start,
                spline_id,
                stop,
                spline_flags,
                duration_ms,
                &waypoints,
                facing,
                arc.map(|a| (a.vertical_acceleration, a.effect_start_ms)),
                animation.map(|a| (a.tier, a.effect_start_ms)),
                now,
                target,
                &mut sc.facets.source(),
            );
            let live = body
                .path
                .as_ref()
                .is_some_and(benilla_movement::spline::Path::live);
            let faced = body.block.facing;
            if let Some(b) = seeded {
                sc.commands.entity(e).insert(b);
            }
            (live, faced)
        });
        monster_move(
            guid,
            transport,
            seat,
            start,
            spline_id,
            path,
            facing,
            stop,
            duration_ms,
            flying,
            arc,
            facing_fixed,
            falling,
            cycle,
            spline_flags,
            rooted,
            took.map(|(live, _)| live),
            drawn_at,
            faces,
            cue,
            &mut sc.commands,
            &sc.index,
            &mut sc.transforms,
            &sc.riders,
        );
        // A relayed unit left with no path stands on its body, level at that facing.
        if let Some((e, (false, faced))) = bodied.filter(|&e| sc.remote.contains(e)).zip(took) {
            sc.commands
                .entity(e)
                .remove::<(RemoteMotion, super::motion::RemoteBody)>();
            if let Ok(mut t) = sc.transforms.get_mut(e) {
                t.rotation = Quat::from_rotation_y(faced);
            }
        }
        // A seat's path on the unit we drive is on it, or over, from its receipt (`0x73c8e0`).
        if entity.is_some_and(|e| sc.embodied.contains(e)) {
            sc.ui
                .world(move |world| crate::player::seat_ride_at_receipt(world, guid));
        }
    }
}

/// Whether a path names the unit we drive: the embodied one, or our own before anything is
/// embodied, since our create's init makes us the mover ahead of the next packet (`0x717c50`) and
/// the server resumes a taxi in the packet after it.
fn drives(embodied: bool, ours: bool, none_embodied: bool) -> bool {
    embodied || (ours && none_embodied)
}

/// A monster move on the unit we drive: the mover builds it on its own block at receipt
/// ([`DrivenMove`]); the walk beside it only tells the animation, and the un-nock tail runs as on
/// every path.
#[allow(clippy::too_many_arguments)]
fn driven_move(
    sc: &mut Scene,
    e: Entity,
    transport: Option<u64>,
    start: [f32; 3],
    spline_id: u32,
    path: Vec<[f32; 3]>,
    facing: MonsterMoveFacing,
    stop: bool,
    duration_ms: u32,
    flying: bool,
    arc: Option<benilla_protocol::SplineArc>,
    facing_fixed: bool,
    falling: bool,
    cycle: Option<benilla_protocol::SplineCycle>,
    spline_flags: u32,
    waypoints: Vec<[f32; 3]>,
) {
    let target = facing_target(sc, facing);
    let walk = monster_move_spline(
        path,
        spline_id,
        stop,
        duration_ms,
        flying,
        None,
        arc,
        facing_fixed,
        falling.then_some(start[2]),
        facing,
        cycle,
        spline_flags & benilla_movement::spline::BACKWARD_PATH != 0,
    );
    // The packet's transport on our own unit too, which takes it off a seat (`0x73c926`).
    sc.commands
        .queue(move |world: &mut World| crate::units::vehicle::leave_seat(world, e, transport));
    let mut ec = sc.commands.entity(e);
    ec.remove::<(
        crate::units::creature_anim::NockLatch,
        crate::units::creature_anim::RangedHold,
        SplineStopped,
    )>();
    match walk {
        Some(s) => {
            ec.insert(s);
        }
        None => {
            ec.remove::<Spline>();
        }
    }
    sc.driven_moves.write(benilla_session::net::DrivenMove {
        transport,
        start,
        spline_id,
        stop,
        flags: spline_flags,
        duration_ms,
        waypoints,
        facing,
        target,
        arc: arc.map(|a| (a.vertical_acceleration, a.effect_start_ms)),
    });
    // Built on the block at receipt, before the next packet is handled (`0x73c8e0`).
    sc.ui.world(crate::player::build_ride_at_receipt);
}

/// Where the unit a move's facing names stands, WoW axes.
fn facing_target(sc: &Scene, facing: MonsterMoveFacing) -> Option<[f32; 3]> {
    let MonsterMoveFacing::Target(g) = facing else {
        return None;
    };
    sc.index
        .0
        .get(&g)
        .and_then(|&te| sc.transforms.get(te).ok())
        .map(|t| bevy_to_wow(t.translation))
}

/// A body for a unit a path reaches with none: where it is drawn, with its relayed flags and
/// speeds. One that `walks` a path is where that has it, on from its last relayed pose.
fn seed_body(
    e: Entity,
    at: Option<[f32; 3]>,
    walks: bool,
    remote: &Query<&mut RemoteMotion>,
    speeds: &Query<&mut UnitSpeeds>,
    transforms: &Query<&mut Transform>,
) -> UnitBody {
    let rm = remote.get(e).ok();
    let posed = rm.filter(|_| !walks);
    let position = posed.map(|r| r.wow_pos).or(at).unwrap_or_default();
    let facing = posed.map_or_else(
        || {
            transforms
                .get(e)
                .map_or(0.0, |t| super::motion::yaw_of(t.rotation))
        },
        |r| r.orientation,
    );
    let flags = rm.map_or(0, |r| r.flags.bits());
    let mut body = UnitBody::created(
        position,
        facing,
        flags,
        0,
        rm.map_or(0.0, |r| r.pitch),
        &speeds.get(e).map(|s| s.0).unwrap_or_default(),
        None,
        0,
    );
    // Only a create lists a still unit for its fall.
    body.listed = false;
    body.block.flags &= !benilla_movement::flags::FALLING;
    body
}

/// Whether a root refuses a path: the path wrapper lets a fall or a jump arc through one
/// (`0x6eb6a1`-`0x6eb6b0`), and the install holds the root off as PENDING_ROOT for it
/// (`0x98c825`), which refuses the same later paths the kept ROOT does.
fn root_refuses_path(rooted: bool, falling: bool, arc: bool) -> bool {
    rooted && !falling && !arc
}

fn on_gameobject_info(In(ev): In<SessionEvent>, mut sc: Scene) {
    if let SessionEvent::GameObjectInfo {
        entry,
        type_id,
        display_id,
        name,
        open_text,
        close_text,
        data,
        size,
        quest_items,
    } = ev
    {
        gameobject_info(
            entry,
            type_id,
            display_id,
            name,
            open_text,
            close_text,
            &data,
            size,
            quest_items,
            &mut sc.go_templates,
        );
        sc.commands.queue(move |world: &mut World| {
            crate::game_world::outdoor_pvp::template_landed(world, entry)
        });
        sc.ui
            .world(move |world| crate::windows::item_text::go_template_landed(world, entry));
        // The combat log's callbacks on the template (`0x74fe90`), after the item text's by module (#1487).
        sc.ui.world(move |world| {
            crate::spell::combat_log::gameobject_landed(world, entry);
        });
    }
}

fn on_gameobject_despawn_anim(In(ev): In<SessionEvent>, mut sc: Scene) {
    if let SessionEvent::GameObjectDespawnAnim { guid } = ev {
        gameobject_despawn_anim(guid, &mut sc.commands, &sc.index);
    }
}

/// `SMSG_FLIGHT_SPLINE_SYNC` (`0x716940`): the modifier a cyclic spline adopts at its next wrap.
fn on_flight_spline_sync(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    mut splines: Query<&mut super::motion::Spline>,
    mut bodies: Query<&mut UnitBody>,
) {
    let SessionEvent::FlightSplineSync { guid, progress } = ev else {
        return;
    };
    if let Some(mut body) = index.0.get(&guid).and_then(|&e| bodies.get_mut(e).ok()) {
        unit_body::sync_next_lap(&mut body, progress);
    }
    if let Some(mut spline) = index.0.get(&guid).and_then(|&e| splines.get_mut(e).ok()) {
        spline.sync_next_lap(progress, std::time::Instant::now());
    }
}

/// The observer movement-mode family: no ack.
fn on_spline_move_mode(In(ev): In<SessionEvent>, mut sc: Scene) {
    if let SessionEvent::SplineMoveMode { guid, mode, apply } = ev {
        spline_move_mode(
            guid,
            mode,
            apply,
            &mut sc.commands,
            &sc.index,
            &mut sc.modes,
            &mut sc.remote,
        );
        let Some(&e) = sc.index.0.get(&guid) else {
            return;
        };
        // The same verb on a server-moved unit's movement block (`0x740ba0`).
        let mut told = Repicks::default();
        if let Ok(mut body) = sc.bodies.get_mut(e) {
            unit_body::spline_mode(&mut body, mode, apply, &mut sc.facets.source());
            told = std::mem::take(&mut body.repick);
        }
        // `0x740ba0` ends in `0x73ac30` at `0x740cc5` for every valid effect on a known unit, past
        // the landing its verb ran.
        told.event(true);
        tell(&mut sc.commands, e, told);
    }
}

fn on_speed(
    In(ev): In<SessionEvent>,
    mut sc: Scene,
    mut arrivals: ResMut<benilla_session::net::ForcedMoveArrivals>,
) {
    match ev {
        SessionEvent::ForceSpeedChange {
            guid,
            kind,
            counter,
            speed,
        } => force_speed_change(
            guid,
            kind,
            counter,
            speed,
            &sc.index,
            &mut sc.speeds,
            &sc.self_guid,
            &mut sc.speed_changes,
            arrivals.next_place(),
            &mut sc.commands,
        ),
        SessionEvent::SpeedChanged {
            guid,
            kind,
            speed,
            from_spline,
        } => {
            // A move speed whose relay is queued waits there with it (`0x6eda3a`).
            if from_spline || !queue_speed(guid, kind, speed, &sc.index, &mut sc.remote) {
                speed_changed(guid, kind, speed, &sc.index, &mut sc.speeds);
            }
            // A spline speed re-picks any unit (`0x740b73`); a move speed's relay raises its own.
            if from_spline {
                if let Some(&e) = sc.index.0.get(&guid) {
                    tell_event(&mut sc.commands, e);
                }
            }
        }
        _ => {}
    }
}

/// A fresh `SMSG_UPDATE_OBJECT` create block: spawns the entity, warms the ask-once caches and
/// seeds its descriptor store.
fn object_create(
    guid: u64,
    kind: EntityKind,
    display_id: Option<u32>,
    position: [f32; 3],
    orientation: f32,
    scale: f32,
    speeds: Option<MoveSpeeds>,
    mover: Option<MoverState>,
    transport_progress: Option<u32>,
    transport: Option<TransportPose>,
    spline: Option<CreateSpline>,
    body: Option<UnitBody>,
    fields: ObjectFields,
    commands: &mut Commands,
    index: &mut GuidIndex,
    names: &NameCache,
    go_templates: &GameObjectTemplates,
    net_commands: &NetCommands,
) {
    let net = NetEntity {
        kind,
        display_id,
        scale,
    };
    // A transport's cycle anchor: the create block's `UPDATE_FLAG_TRANSPORT` u32 and when it
    // landed. The reference's per-frame tick runs types 15 (boats, a
    // path-progress clock) and 11 (lifts, `time-since-create % period`, `GameObject.cpp:246`).
    let go_type = (kind == EntityKind::GameObject).then(|| fields.gameobject_type_id());
    let transport_anchor = matches!(go_type, Some(11 | 15))
        .then_some(transport_progress)
        .flatten()
        .map(
            |progress_ms| crate::game_world::transport::TransportAnchor {
                progress_ms,
                at: std::time::Instant::now(),
            },
        );
    // The placement, and on a type-11 lift the basis its keyframe offsets rotate through.
    let go_quat = (kind == EntityKind::GameObject)
        .then(|| fields.gameobject_rotation())
        .flatten();
    // A type-11 lift's seed: keyframes keyed by the entry, rotated by the quat, based at the
    // create position. One whose create carried no progress u32 has no clock and stays frozen.
    let elevator_seed = (matches!(go_type, Some(11)) && transport_anchor.is_some())
        .then(|| fields.object_entry())
        .flatten()
        .map(|entry| crate::game_world::transport::ElevatorSeed {
            entry,
            base_pos: position,
            yaw: orientation,
            quat: go_quat,
            parent: fields.gameobject_parent_rotation(),
        });
    // A GameObject is placed by its quaternion. A mover's create block also seeds its flags (merge
    // mask `0x77e03dff`) and pitch before the model is built, so a swimmer that streams in
    // nose-down is drawn nose-down from the first frame.
    let placement = match kind {
        EntityKind::GameObject => gameobject_rotation(go_quat, orientation),
        _ => mover_placement(orientation, mover),
    };
    // A unit created on a transport: the living block's rider tail is its local pose, which
    // `compose_riders` carries through the boat each frame; the world `position` is the fallback.
    let rider = unit_rider(kind, transport);
    // Any other object created on a transport rides it from its `POSITION` block's local pose; a
    // GameObject keeps its own rotation in the deck's frame (`0x714250`).
    let deck = transport.filter(|_| rider.is_none()).map(|t| {
        crate::game_world::transport::DeckPassenger {
            transport_guid: t.guid,
            local_pos: [t.pos.x, t.pos.y, t.pos.z],
            local_rotation: match kind {
                EntityKind::GameObject => gameobject_rotation(go_quat, t.orientation),
                _ => wire_yaw(t.orientation),
            },
        }
    });
    // Warm the name cache as a unit streams in, the reference's timing: its create path queries
    // every creature, whose name is the record's field 0. Its `CreatureCache.wdb` answers without
    // the wire; ours lasts a session.
    if matches!(kind, EntityKind::Unit | EntityKind::Player) {
        let _ = names.resolve(guid, net_commands);
        // A pet guid carries a pet number, so `resolve` asks the pet-name query; the template is
        // asked by the descriptor's entry as well, the reference's cache key (`[[unit+8]+0xc]`).
        if let Some(entry) = fields.object_entry().filter(|&e| e != 0) {
            let _ = names.resolve_creature(entry, guid, net_commands);
        }
    }
    // Warm the template cache as a GameObject streams in: only the query carries its lockId,
    // which decides use-vs-cast on a right-click.
    if matches!(kind, EntityKind::GameObject) {
        go_templates.request(guid, fields.object_entry(), net_commands);
        // Where and how big, under `RUST_LOG=benilla_app::net::objects=debug`.
        debug!(
            "gameobject spawn: entry {:?} display {display_id:?} type {go_type:?} \
             pos [{:.2}, {:.2}, {:.2}] scale {scale}",
            fields.object_entry(),
            position[0],
            position[1],
            position[2],
        );
    }
    // The walk this unit is already on, joined at the server's progress. Traced first, so a
    // `WOW_CREATE_SPLINE=off` run still records what the wire offered.
    trace_create_spline(guid, spline.as_ref());
    let walk = spline.and_then(create_spline);
    // A transport spawns hidden: its create pose is the spawn point, not where it is in its
    // cycle; the transport tick unhides it at the first sampled pose.
    let visibility = if transport_anchor.is_some() {
        Visibility::Hidden
    } else {
        Visibility::default()
    };
    let mut entity = commands.spawn((
        Guid(guid),
        net,
        pose_transform(position, placement),
        visibility,
    ));
    // Chain-only visibility: the root renders nothing itself, and culling flips its
    // `Visibility` through `Mut` writes, which do not re-add the sweep row.
    entity.vis_chain_only();
    if matches!(kind, EntityKind::Unit | EntityKind::Player) {
        // The unit's mount animation starts at Mount (91) (`0x73f660`).
        entity.insert(crate::units::entities::mount::MountAnim::default());
    }
    crate::game_world::go_difficulty::tag(
        &mut entity,
        kind,
        fields.gameobject_type_id(),
        fields.gameobject_dynamic_flags(),
    );
    crate::units::entities::destructible::tag(&mut entity, kind, fields.gameobject_type_id());
    crate::game_world::facet_objects::tag_moved(&mut entity, kind, fields.gameobject_type_id());
    if let Some(s) = speeds {
        entity.insert(UnitSpeeds(s));
    }
    if let Some(anchor) = transport_anchor {
        entity.insert(anchor);
    }
    if let Some(seed) = elevator_seed {
        entity.insert(seed);
    }
    if let Some(r) = rider {
        entity.insert(r);
    }
    if let Some(d) = deck {
        entity.insert(d);
    }
    // The create position and facing, where the facet query places a static GameObject
    // (`0x70cbe0`, `0x7bf120`).
    if kind == EntityKind::GameObject {
        entity.insert(crate::game_world::facet_objects::WirePosition::next(
            position,
            orientation,
        ));
    }
    if let Some(s) = walk {
        entity.insert(s);
    }
    if let Some(b) = body {
        entity.insert(b);
    }
    // The seed is not merged: the reference does not notify on create.
    entity.insert(ObjectStore(fields));
    index.0.insert(guid, entity.id());
}

/// A descriptor-only item or container create: an indexed entity with a store and no pose or
/// model; a re-create merges like a values delta and returns the merge for its watches.
fn item_create(
    guid: u64,
    container: bool,
    fields: ObjectFields,
    commands: &mut Commands,
    index: &mut GuidIndex,
    stores: &mut Query<&mut ObjectStore>,
    edges: &mut MessageWriter<FieldChanged>,
    items: &mut Items,
) -> Option<Merged> {
    debug!("net: item create {guid:#x} (container: {container})");
    if let Some(&e) = index.0.get(&guid) {
        let mut merged = merge_fields(commands, stores, edges, e, guid, fields, false, None);
        if container {
            if let Ok(s) = stores.get(e) {
                fill_container_recreate_slots(&mut merged, &s.0);
            }
        }
        return Some(merged);
    }
    let e = crate::items::spawn_item(commands, index, guid, fields, container);
    // Replay the enchant times queued while it was not held, as of now.
    let queued = items.take_enchant_times(guid);
    if !queued.is_empty() {
        let mut countdowns = crate::items::Countdowns::default();
        for (slot, seconds) in queued {
            if !countdowns.set_enchant(slot, seconds) {
                debug!(
                    "enchant timer: queued slot {slot} for {guid:#x} is past the seventh — refused"
                );
            }
        }
        commands.entity(e).insert(countdowns);
    }
    None
}

/// A relayed `MSG_MOVE_*`. The mover's replay chain gives the packet a fire-time and the move
/// waits in the unit's queue for the movement update, which takes it at that time
/// (`move_remote_units`); the unit's first move places it at once, and with a path (`on_path`) so
/// does each until one drops that (`0x6eb775`).
#[allow(clippy::too_many_arguments)]
fn unit_move(
    guid: u64,
    mv: crate::net::motion::RelayMove,
    now_ms: f64,
    on_path: bool,
    commands: &mut Commands,
    index: &GuidIndex,
    self_guid: &SelfGuid,
    remote_motion: &mut Query<&mut RemoteMotion>,
    bodies: &Query<&mut UnitBody>,
    transforms: &mut Query<&mut Transform>,
    self_moves: &mut MessageWriter<benilla_session::net::SelfMoveMessage>,
) {
    use crate::net::motion::{apply_move, trace_relay, PendingMove, RelayOutcome, RemoteBody};
    // Our own guid: the server writing our pose (`SetAsServerSide`, `ctime = 0`), which the
    // reference applies with no mover gate; it goes to `player::wire_in`.
    if self_guid.0 == Some(guid) {
        // A server-authored move for our own unit goes through `0x740d30` like any other
        // (`0x741096` re-picks) and applies at arrival here.
        if let Some(&e) = index.0.get(&guid) {
            tell_event(commands, e);
        }
        trace_relay(
            guid,
            &mv,
            &Default::default(),
            now_ms,
            0,
            RelayOutcome::SelfMover,
        );
        self_moves.write(benilla_session::net::SelfMoveMessage {
            position: mv.position,
            orientation: mv.orientation,
            flags: mv.flags,
            flags2: mv.flags2,
            pitch: mv.pitch,
            fall_time: mv.fall_time,
            jump: mv.jump,
            transport: mv.transport,
        });
        return;
    }
    let Some(&e) = index.0.get(&guid) else {
        // No entity: traced, since a mover running on while these pile up is a streaming bug.
        trace_relay(
            guid,
            &mv,
            &Default::default(),
            now_ms,
            0,
            RelayOutcome::Unknown,
        );
        return;
    };
    // A relayed status drops the unit's spline only without spline-enabled (`0x6eda60`).
    let kept = mv
        .flags
        .intersects(crate::units::creature_anim::move_flags::SPLINE_ENABLED);
    if !kept {
        commands.entity(e).remove::<Spline>();
    }
    if let Some(mut rm) = remote_motion.get_mut(e).ok().filter(|_| !on_path) {
        // The chain reads the state before this move applies, as the reference times the
        // packet off the live `[esi+0x44]`/`[esi+0x140]`.
        let (flags, queue_empty) = (rm.flags, rm.pending.is_empty());
        let fire_ms = rm.relay.schedule(mv.wire_ms, now_ms, flags, queue_empty);
        trace_relay(
            guid,
            &mv,
            &rm.relay,
            now_ms,
            rm.pending.len(),
            RelayOutcome::Queued,
        );
        // Fire-times are monotone per unit, so the queue stays ordered.
        rm.pending.push_back(PendingMove {
            fire_ms,
            mv,
            armed: false,
        });
    } else {
        // The first move seeds the chain and places the unit; the insert is deferred, so the
        // update sees it next frame.
        let mut rm = RemoteMotion::seeded(&mv, now_ms);
        // The relay now moves the unit, not a path, which lands dropped (`0x6ed9be`-`0x6ed9db`), and
        // from here, not where an earlier relay had it.
        let held = bodies.get(e).ok().filter(|_| !kept);
        let mut told = dropped_path(held, mv.flags.bits());
        commands
            .entity(e)
            .remove::<(UnitBody, RemoteMotion, RemoteBody)>();
        let fire_ms = rm
            .relay
            .schedule(mv.wire_ms, now_ms, MoveFlags::empty(), true);
        debug_assert_eq!(fire_ms, now_ms, "a seeding packet fires at arrival");
        trace_relay(guid, &mv, &rm.relay, now_ms, 0, RelayOutcome::Seed);
        rm.relay.on_path = on_path && kept;
        // Its fire time is its receipt's, past the last update, so the queue runs it (`0x6eb8e0`);
        // with a path it is taken as it arrives (`0x6eb775`).
        apply_move(e, &mv, &mut rm, now_ms, commands, None, !on_path);
        write_pose(
            commands,
            transforms,
            e,
            mv.position,
            wire_yaw(mv.orientation),
        );
        let mut body = RemoteBody::seeded(&mv, now_ms as u32);
        body.wrote = Some(benilla_assets::coords::wow_to_bevy(mv.position));
        // Applied at receipt, so it re-picks whatever its opcode (`0x741096`, `0x7409e8`).
        told.event(true);
        commands.entity(e).insert((rm, body));
        tell(commands, e, told);
    }
}

/// `SMSG_DESTROY_OBJECT`: corpse decay ahead of respawn, or a despawn.
fn object_destroyed(guid: u64, commands: &mut Commands, index: &mut GuidIndex) {
    // The object is freed now and its model fades out, as the reference's object deactivation (on
    // DESTROY and OUT_OF_RANGE alike) hands the model to its model fade-out scheduler. The guid
    // leaves the index at once ([`tear_down`]).
    //
    // A pinned object only gets its pending-destroy bit and is freed when the last pin drops. Our
    // one pin is an announced `SMSG_GAMEOBJECT_DESPAWN_ANIM`, whose end runs the deferred teardown
    // ([`crate::game_world::go_anim::release_despawn_pin`]).
    if let Some(e) = index.0.remove(&guid) {
        // An item has no model to fade, so it goes now with its countdown cells.
        if guid::is_item(guid) {
            commands.entity(e).despawn();
            return;
        }
        commands.queue(move |world: &mut bevy::ecs::world::World| {
            if world
                .get::<crate::game_world::go_anim::DespawnAnimAnnounced>(e)
                .is_some()
            {
                if let Ok(mut ent) = world.get_entity_mut(e) {
                    ent.insert(crate::game_world::go_anim::PendingDestroy);
                }
            } else if !crate::units::entities::dest_fx::hold_for_decay(world, e) {
                if let Ok(ent) = world.get_entity_mut(e) {
                    tear_down(ent);
                }
            }
        });
    }
}

/// The `OutOfRange` block: each object is disabled, its model faded out as DESTROY's is
/// ([`tear_down`]), and parked for a revive (`0x4d7305`, `0x4d737f`). A transport is torn down
/// unparked: its cycle clock lives on components a revive does not rebuild.
fn objects_removed(guids: Vec<u64>, commands: &mut Commands, index: &mut GuidIndex) {
    let now = std::time::Instant::now();
    for g in guids {
        if let Some(e) = index.0.remove(&g) {
            commands.queue(move |world: &mut bevy::ecs::world::World| {
                if world
                    .get::<crate::game_world::transport::Transport>(e)
                    .is_none()
                {
                    parked::park_entity(world, g, e, now);
                }
                if let Ok(ent) = world.get_entity_mut(e) {
                    tear_down(ent);
                }
            });
        }
    }
}

/// An object's teardown, as in the reference: the object is freed and its detached model fades out
/// ([`DespawnFade`]); its deactivation clears the selection and sends `CMSG_SET_SELECTION 0` at
/// once.
///
/// The model stays on the same entity, so removing its [`Guid`] is what ends the object for every
/// consumer; the [`NetEntity`] and [`ObjectStore`] stay so the model draws out (a decaying corpse
/// stays lying down). The caller has already removed the guid from the [`GuidIndex`], so a
/// same-tick re-create spawns a fresh object beside the fading model.
pub(crate) fn tear_down(mut ent: EntityWorldMut) {
    // The disable destroys the totem slot the unit holds (`0x73574a`).
    if let Some(&Guid(guid)) = ent.get::<Guid>() {
        ent.world_scope(|world| crate::windows::totem::unit_disabled(world, guid));
        // A capture point's disable unlists it and clears its world state (`0x70ca30`).
        ent.world_scope(|world| crate::game_world::outdoor_pvp::object_disabled(world, guid));
        // The disable removes the unit's chat bubble (`0x7350e3`).
        ent.world_scope(|world| crate::units::chat_bubble::unit_disabled(world, guid));
        // The active mover's disable zeroes the mover global, and runs no tail (`0x7351c8`).
        ent.world_scope(|world| crate::units::vehicle::mover_disabled(world, guid));
        // A vehicle's disable takes its passengers off (`0x7576e0`).
        if ent.contains::<crate::units::vehicle::Vehicle>() {
            let e = ent.id();
            ent.world_scope(|world| crate::units::vehicle::vehicle_disabled(world, guid, e));
        }
    }
    ent.remove::<Guid>();
    // The movement disable (`0x6ec390` at `0x735198`) deletes the spline and frees the move queue.
    ent.remove::<(
        Spline,
        super::motion::WalkEndFacing,
        RemoteMotion,
        super::motion::RemoteBody,
    )>();
    ent.insert(DespawnFade::default());
    // A unit its destroy killed plays its death as it fades (`0x4d7682`); the driver reads health.
    if ent.contains::<crate::player::death::DestroyedDying>() {
        if let Some(mut store) = ent.get_mut::<ObjectStore>() {
            store.0.merge(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_HEALTH,
                0,
            )]));
        }
    }
    // The disable releases the effect list, so nothing the object wore fades out with it
    // (`0x7355a7`); it fades out the unit's body loop and greeting (`0x735068`, `0x735630`).
    let entity = ent.id();
    ent.world_scope(|world| {
        crate::sound::stop_voices(world, entity, false);
        use crate::units::creature_anim::{EffectListClear, UnitEffectClear};
        if world.contains_resource::<bevy::ecs::message::Messages<UnitEffectClear>>() {
            world.write_message(UnitEffectClear {
                entity,
                mode: EffectListClear::Release,
            });
        }
    });
}

/// `SMSG_MONSTER_MOVE` or `SMSG_MONSTER_MOVE_TRANSPORT`: settles transport membership, snaps the
/// facing, then attaches or clears the spline. With a `transport`, `start`, the path and an
/// `Angle` or `Spot` facing are deck-local and the unit rides as a [`TransportRider`]; without one,
/// a riding unit leaves the deck, as vmangos drops it (`MoveSplineInit.cpp:156-159`). `faces` is the
/// unit's movement facing in the world, and `cue` animates its change of seat (`0x74b840`).
fn monster_move(
    guid: u64,
    transport: Option<u64>,
    seat: i8,
    start: [f32; 3],
    spline_id: u32,
    path: Vec<[f32; 3]>,
    facing: MonsterMoveFacing,
    stop: bool,
    duration_ms: u32,
    flying: bool,
    arc: Option<benilla_protocol::SplineArc>,
    facing_fixed: bool,
    falling: bool,
    cycle: Option<benilla_protocol::SplineCycle>,
    spline_flags: u32,
    rooted: bool,
    body: Option<bool>,
    drawn_at: Option<[f32; 3]>,
    faces: Option<f32>,
    cue: bool,
    commands: &mut Commands,
    index: &GuidIndex,
    transforms: &mut Query<&mut Transform>,
    riders: &Query<&mut crate::game_world::transport::TransportRider>,
) {
    if let Some(&e) = index.0.get(&guid) {
        // Where we draw the unit, in the packet's frame: a deck packet's `start` is deck-local.
        let drawn = match transport {
            Some(_) => riders.get(e).ok().map(|r| r.local_pos),
            None => drawn_at.or_else(|| transforms.get(e).ok().map(|t| bevy_to_wow(t.translation))),
        };
        // The desync readout: the gap between where we draw the unit and where its path begins.
        trace_move_snap(
            guid,
            drawn,
            start,
            stop,
            duration_ms,
            arc,
            facing_fixed,
            falling,
        );
        // Transport membership, settled before any pose is read, and above the root gate, which
        // refuses only the path. An `Angle` or a `Spot` facing is deck-local (`0x4f42a0`,
        // `0x4f4460`); a `Target` is a unit in the world, rebased by the deck's yaw.
        let deck_yaw = |t: u64| {
            index
                .0
                .get(&t)
                .and_then(|&te| transforms.get(te).ok())
                .map(|tf| tf.rotation.to_euler(EulerRot::YXZ).0)
        };
        // The final facing (moveType 2/3/4), a deck packet's apart: that is the rider's
        // `local_orientation`.
        let faced = Some(facing)
            .filter(|f| transport.is_none() && !matches!(f, MonsterMoveFacing::None))
            .and_then(|facing| {
                resolve_facing(facing, start, |g: u64| {
                    index
                        .0
                        .get(&g)
                        .and_then(|&te| transforms.get(te).ok())
                        .map(|t| bevy_to_wow(t.translation))
                })
            });
        // A move that takes no path, a seat's enter or a root's, leaves the unit at the path's end:
        // forced there (`0x6f11e9`), else only from 3 yd off (`0x6e9470`).
        let forced = spline_flags & benilla_movement::spline::SNAPS != 0;
        if let Some(t) = transport {
            let stood = || match riders.get(e) {
                Ok(r) if r.transport_guid == t => Some(r.local_pos),
                _ => {
                    let deck = transforms.get(*index.0.get(&t)?).ok()?;
                    let at = transforms.get(e).ok()?.translation - deck.translation;
                    Some(bevy_to_wow(deck.rotation.inverse() * at))
                }
            };
            let local_facing = match facing {
                MonsterMoveFacing::None => None,
                MonsterMoveFacing::Angle(a) => Some(a),
                // Both in the deck's frame.
                MonsterMoveFacing::Spot(_) => {
                    stood().and_then(|p| resolve_facing(facing, p, |_| None))
                }
                other => {
                    let target_pos = |g: u64| {
                        index
                            .0
                            .get(&g)
                            .and_then(|&te| transforms.get(te).ok())
                            .map(|tf| bevy_to_wow(tf.translation))
                    };
                    // The world position anchors the bearing to the target.
                    let world_pos = transforms.get(e).ok().map(|tf| bevy_to_wow(tf.translation));
                    world_pos
                        .and_then(|p| resolve_facing(other, p, target_pos))
                        .zip(deck_yaw(t))
                        .map(|(world, yaw)| world - yaw)
                }
            };
            // Boarding, its facing is taken into the transport's frame (`0x6ec400`).
            let held = match riders.get(e) {
                Ok(r) if r.transport_guid == t => r.local_orientation,
                _ => faces.zip(deck_yaw(t)).map_or(0.0, |(own, deck)| own - deck),
            };
            let end = path.last().copied().unwrap_or(start);
            let near = |p: &[f32; 3]| Vec3::from(*p).distance_squared(Vec3::from(end)) < 9.0;
            let local_pos = match (forced, rooted) {
                (true, _) => end,
                (false, true) => stood().filter(near).unwrap_or(end),
                (false, false) => start,
            };
            let ride = crate::game_world::transport::TransportRider {
                transport_guid: t,
                local_pos,
                local_orientation: local_facing.unwrap_or(held),
                seat,
            };
            // Its transport change animates a vehicle seat's enter (`0x73c8ee`), but behind a teleport
            // its flush ran (`0x6ecfc5`).
            commands.queue(move |world: &mut World| {
                crate::units::vehicle::set_ride(world, e, Some(ride), cue);
            });
        } else if riders.contains(e) {
            commands.queue(move |world: &mut World| {
                crate::units::vehicle::set_ride(world, e, None, cue);
            });
        }
        // Its final facing, set off the transport (`0x73d218`, after `0x73c926`). A following path
        // overrides it with the tangent each frame, so it sticks only on a stop.
        if let Some(yaw) = faced {
            commands.queue(move |world: &mut World| crate::net::motion::face(world, e, yaw));
        }
        // Every spline move un-nocks and drops the weapon hold here. The handler (opcodes 0xDD,
        // 0x2AE) ends through (clear `0x400`) and (un-nock) on every path but one: a stop within 3
        // yd of the stop point jumps past both.
        commands.entity(e).remove::<(
            crate::units::creature_anim::NockLatch,
            crate::units::creature_anim::RangedHold,
        )>();
        // A body's path is the movement layer's; the walk beside it only tells the animation.
        if let Some(live) = body {
            let walk = live
                .then(|| {
                    monster_move_spline(
                        path,
                        spline_id,
                        stop,
                        duration_ms,
                        flying,
                        None,
                        arc,
                        facing_fixed,
                        falling.then(|| drawn.map_or(start[2], |p| p[2])),
                        facing,
                        cycle,
                        spline_flags & benilla_movement::spline::BACKWARD_PATH != 0,
                    )
                })
                .flatten();
            match walk {
                Some(spline) => {
                    commands
                        .entity(e)
                        .remove::<(RemoteMotion, super::motion::RemoteBody, SplineStopped)>()
                        .insert(spline);
                }
                None => {
                    commands.entity(e).remove::<Spline>();
                }
            }
            return;
        }
        // A rooted unit takes no path but a fall or an arc: the only route into the spline
        // installer returns on ROOT for any other (`0x6eb6a1`-`0x6eb6b0`), and on a forced end for
        // all (`0x6eb688`). The move then ends where it is (`0x73d199`, `0x6f11b0` at `0x73d233`),
        // which the mover tells the server (`0x6eaecb`).
        if transport.is_some() && (rooted || forced) {
            let mut ec = commands.entity(e);
            ec.remove::<(Spline, RemoteMotion, super::motion::RemoteBody)>()
                .insert(SplineStopped(spline_id));
            return;
        }
        if rooted {
            return;
        }
        // The spline supersedes the relay stream: a splined player (charge, taxi) would otherwise
        // keep stale flags that outrank the spline in the anim selector.
        commands
            .entity(e)
            .remove::<(RemoteMotion, super::motion::RemoteBody)>();
        match monster_move_spline(
            path,
            spline_id,
            stop,
            duration_ms,
            flying,
            transport,
            arc,
            facing_fixed,
            // The unit's own Z; 12340 keeps an older fall start (`0x98838a`, DEVIATIONS.md).
            falling.then(|| drawn.map_or(start[2], |p| p[2])),
            facing,
            cycle,
            spline_flags & benilla_movement::spline::BACKWARD_PATH != 0,
        ) {
            Some(spline) => {
                commands.entity(e).insert(spline).remove::<SplineStopped>();
            }
            // A stop keeps the id, which the server awaits back for a player-driven unit.
            None => {
                commands
                    .entity(e)
                    .remove::<Spline>()
                    .insert(SplineStopped(spline_id));
            }
        }
    }
}

/// This unit's granted modes; no component means all bits clear.
fn modes_of(guid: u64, index: &GuidIndex, modes: &Query<&mut UnitMoveModes>) -> UnitMoveModes {
    index
        .0
        .get(&guid)
        .and_then(|&e| modes.get(e).ok().copied())
        .unwrap_or_default()
}

/// `SMSG_SPLINE_MOVE_*`: a mode on a unit we do not control, with no ack. An unknown guid is
/// dropped, as the reference's handler does; our own guid is not special-cased, as vmangos never
/// sends it for a player's mover.
fn spline_move_mode(
    guid: u64,
    mode: SplineMode,
    apply: bool,
    commands: &mut Commands,
    index: &GuidIndex,
    modes: &mut Query<&mut UnitMoveModes>,
    remote: &mut Query<&mut RemoteMotion>,
) {
    let Some(&e) = index.0.get(&guid) else {
        return; // the reference drops it too
    };
    // Flight and gravity write the one flags word (`0x740ba0`), which for a unit we do not
    // control is the pose's: the flight start takes only on a unit that may fly (`0x989890`).
    // The toggle starts or stops flight (`0x6ebe50`).
    if mode == SplineMode::Flying {
        if let Ok(mut rm) = remote.get_mut(e) {
            use crate::units::creature_anim::move_flags as f;
            let granted = modes_of(guid, index, modes).0;
            if apply && (rm.flags | granted).intersects(f::CAN_FLY) {
                rm.flags &= !(f::FALLING | f::FALLING_FAR | f::SWIMMING | f::SPLINE_ELEVATION);
                rm.flags |= f::FLYING;
                rm.vertical_velocity = 0.0;
                rm.fall_start_z = None;
            } else if !apply {
                // The flight stop (`0x98c240`): the pitch and the flight bits go.
                rm.flags &= !(f::PITCHES | f::ASCENDING | f::DESCENDING | f::FLYING);
            }
            return;
        }
    }
    let mut word = modes_of(guid, index, modes);
    if mode == SplineMode::Flying {
        // With no relay state the kept word is the unit's whole word.
        use crate::units::creature_anim::move_flags as f;
        if apply && word.0.intersects(f::CAN_FLY) {
            word.0 &= !(f::FALLING | f::FALLING_FAR | f::SWIMMING | f::SPLINE_ELEVATION);
            word.0 |= f::FLYING;
        } else if !apply {
            word.0 &= !(f::PITCHES | f::ASCENDING | f::DESCENDING | f::FLYING);
        }
    } else {
        word.set(mode, apply);
    }
    if let Ok(mut live) = modes.get_mut(e) {
        *live = word;
    } else {
        commands.entity(e).insert(word);
    }

    // Gravity off stops a fall where it is (`0x6ebc20`, `0x6eba60`).
    if mode == SplineMode::DisableGravity && apply {
        if let Ok(mut rm) = remote.get_mut(e) {
            use crate::units::creature_anim::move_flags;
            rm.flags &= !(move_flags::FALLING | move_flags::FALLING_FAR);
            rm.vertical_velocity = 0.0;
            rm.fall_start_z = None;
        }
    }

    // The root apply's one-shot wipe: it clears `0xff303f00`'s complement and stops the fall, so
    // the unit fails the integration gate and a relayed player stops dead. A creature has no
    // direction bits; `monster_move` refuses its path instead.
    if mode == SplineMode::Root && apply {
        if let Ok(mut rm) = remote.get_mut(e) {
            use crate::units::creature_anim::move_flags;
            rm.flags &= ROOT_APPLY_WIPE & !(move_flags::FALLING | move_flags::FALLING_FAR);
            rm.speed = 0.0;
            rm.base_speed = None;
            rm.vertical_velocity = 0.0;
            rm.jump_xy_vel = [0.0; 2];
            rm.fall_start_z = None;
        }
    }
}

/// `SMSG_GAMEOBJECT_QUERY_RESPONSE`: cached, with the lockId resolved from its type's `data[]`
/// slot for use-vs-cast.
fn gameobject_info(
    entry: u32,
    type_id: u32,
    display_id: u32,
    name: String,
    open_text: String,
    close_text: String,
    data: &[i32; 24],
    size: f32,
    quest_items: [u32; 6],
    go_templates: &mut GameObjectTemplates,
) {
    debug!("net: gameobject template {entry} type {type_id} display {display_id} {name:?}");
    go_templates.insert_with_texts(
        entry,
        type_id,
        display_id,
        name,
        open_text,
        close_text,
        data,
        size,
        quest_items,
    );
}

/// The dead stand state, `UNIT_FIELD_BYTES_1` byte 0 (`0x73f0e8`).
pub(crate) const STAND_STATE_DEAD: u32 = 7;

/// A field watch on any object, run in the values walk's field order (`0x4d5620`-`0x4d56d7`).
#[derive(Clone, Copy)]
enum FieldWatch {
    /// `UNIT_FIELD_HEALTH` moved: a plate's watcher (`0x61bf10`).
    Health,
    /// A GameObject's `GAMEOBJECT_BYTES_1` byte 3 moved: a plate's watcher (`0x61bf80`).
    ObjectHealth,
    /// The unit's script watch on the field (`0x614190` -> `0x60c240`): its event to every token
    /// naming the unit (`0x60bf10`), once per watch.
    Signal(u16, &'static str),
    /// The reaction update's `UNIT_FACTION` (`0x71f8f0` -> `0x71f92e`), from a type handler on the field.
    Reaction(u16),
    /// A player's chosen title or `PLAYER_BYTES_3` byte 2 moved: the unit-name update (`0x6cdd80`).
    NameUpdate(u16),
    /// `UNIT_FIELD_FLAGS` `0x800` moved to set or clear: the flags callback's pet arm (`0x73c503`).
    Attack(bool),
    /// `UNIT_FLAG_SKINNABLE` moved: the flags callback's tooltip update (`0x73c545`).
    Skinnable,
    /// A change to `0x8000000` queues the unit's unique `UNIT_AURA` (`0x73c567`).
    Aura,
    /// `UNIT_FLAG_NOT_SELECTABLE` rose: the flags callback's unselectable break (`0x73c5b4`).
    Unselectable,
    /// `UNIT_FIELD_PET_NAME_TIMESTAMP` moved: the name watcher's callback on offset `0x218`.
    Renamed,
    /// `UNIT_FIELD_PETNUMBER` moved: its field handler (`0x72cff0`, registered on offset `0x114` at `0x741f66`).
    Number,
    /// Another player's `PLAYER_GUILDID` moved: its guild id watch (`0x6e1bb0`, offset `0xc`, `0x6e4689`).
    Guild,
    /// Another player's `PLAYER_GUILDRANK` moved: its guild rank watch (`0x6d1ae0`).
    GuildRank,
    /// Another player's `PLAYER_GUILD_TIMESTAMP` moved to this stamp: its timestamp watch (`0x6e1c60`).
    GuildStamp(u32),
    /// Another player's visible entry on this field moved: its entry watch (`0x6e1e10`).
    VisibleEntry(u16),
    /// Another player's visible slot range, on its first moved field: the inventory script watch (`0x614190` on `+0x21c`).
    Inventory(u16),
    /// Another unit's `UNIT_FIELD_BYTES_1` stand state changed to dead: its handler's target leg (`0x73f4a0` -> `0x73f127`).
    StandDead,
    /// Another unit's `UNIT_FIELD_LEVEL` moved: its level handler's plate refresh (`0x72e3a0` -> `0x98ef10`).
    Level,
}

impl FieldWatch {
    /// The field the watch sits on, its place in the values walk.
    fn field(self) -> u16 {
        use benilla_protocol::field::{
            FIELD_GAMEOBJECT_BYTES_1, FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH, FIELD_UNIT_PETNUMBER,
            FIELD_UNIT_PET_NAME_TIMESTAMP,
        };
        match self {
            Self::Health => FIELD_UNIT_HEALTH,
            Self::ObjectHealth => FIELD_GAMEOBJECT_BYTES_1,
            Self::Signal(index, _)
            | Self::Reaction(index)
            | Self::NameUpdate(index)
            | Self::VisibleEntry(index)
            | Self::Inventory(index) => index,
            Self::Guild => benilla_protocol::field::FIELD_PLAYER_GUILDID,
            Self::GuildRank => benilla_protocol::field::FIELD_PLAYER_GUILDRANK,
            Self::GuildStamp(_) => benilla_protocol::field::FIELD_PLAYER_GUILD_TIMESTAMP,
            Self::Attack(_) | Self::Skinnable | Self::Aura | Self::Unselectable => FIELD_UNIT_FLAGS,
            Self::Renamed => FIELD_UNIT_PET_NAME_TIMESTAMP,
            Self::Number => FIELD_UNIT_PETNUMBER,
            Self::StandDead => benilla_protocol::field::FIELD_UNIT_BYTES_1,
            Self::Level => benilla_protocol::field::FIELD_UNIT_LEVEL,
        }
    }
}

/// A pet field's own handler: the pet number's (`0x72cff0`) and the name watcher's on its timestamp.
fn pet_signal(e: &FieldChanged) -> Option<FieldWatch> {
    use benilla_protocol::field::{FIELD_UNIT_PETNUMBER, FIELD_UNIT_PET_NAME_TIMESTAMP};
    if e.unit_field(FIELD_UNIT_PETNUMBER) {
        Some(FieldWatch::Number)
    } else if e.unit_field(FIELD_UNIT_PET_NAME_TIMESTAMP) {
        Some(FieldWatch::Renamed)
    } else {
        None
    }
}

/// The unit script watch's event for a moved unit field and the first field of its watch
/// (`0x614190`): one watch per field whose index less 6 is a named event slot, 8 bytes at slots 0,
/// 2 and 12 and 28 at 125 and 132 (`0x6141c6`-`0x6141d4`), so a watch fires once on its first
/// moved field. The slots are named from `0x608880` on.
fn unit_watch_event(e: &FieldChanged) -> Option<(u16, &'static str)> {
    if !e.is_unit() {
        return None;
    }
    let slot = e.index.checked_sub(benilla_protocol::field::OBJECT_END)?;
    let (start, event) = match slot {
        0 | 1 => (0, "UNIT_PET"),
        2 | 3 => (2, "UNIT_PET"),
        12 | 13 => (12, "UNIT_TARGET"),
        17 => (17, "UNIT_DISPLAYPOWER"),
        18 => (18, "UNIT_HEALTH"),
        19 => (19, "UNIT_MANA"),
        20 => (20, "UNIT_RAGE"),
        21 => (21, "UNIT_FOCUS"),
        22 => (22, "UNIT_ENERGY"),
        23 => (23, "UNIT_HAPPINESS"),
        25 => (25, "UNIT_RUNIC_POWER"),
        26 => (26, "UNIT_MAXHEALTH"),
        27 => (27, "UNIT_MAXMANA"),
        28 => (28, "UNIT_MAXRAGE"),
        29 => (29, "UNIT_MAXFOCUS"),
        30 => (30, "UNIT_MAXENERGY"),
        31 => (31, "UNIT_MAXHAPPINESS"),
        33 => (33, "UNIT_MAXRUNIC_POWER"),
        48 => (48, "UNIT_LEVEL"),
        49 => (49, "UNIT_FACTION"),
        53 | 54 => (slot, "UNIT_FLAGS"),
        56 | 57 => (slot, "UNIT_ATTACK_SPEED"),
        58 | 123 | 124 => (slot, "UNIT_RANGEDDAMAGE"),
        64..=67 => (slot, "UNIT_DAMAGE"),
        71 | 72 => (slot, "UNIT_PET_EXPERIENCE"),
        73 => (73, "UNIT_DYNAMIC_FLAGS"),
        78..=82 | 139 => (slot, "UNIT_STATS"),
        93..=113 => (slot, "UNIT_RESISTANCES"),
        117..=119 => (slot, "UNIT_ATTACK_POWER"),
        120..=122 => (slot, "UNIT_RANGED_ATTACK_POWER"),
        125..=131 => (125, "UNIT_MANA"),
        132..=138 => (132, "UNIT_MANA"),
        _ => return None,
    };
    Some((start + benilla_protocol::field::OBJECT_END, event))
}

/// Another player's watches past the unit block: the quest log window's script watch
/// `UNIT_QUEST_LOG_CHANGED` (`0x614254` -> `0x60c280`), once over the window, and the
/// player flags type handler's `PLAYER_FLAGS_CHANGED` (`0x6e1c20` -> `0x6e0fd0` -> `0x6e107a`),
/// which no registration gates. Ours run in [`own_flags_watch`]'s order.
fn player_watch_event(e: &FieldChanged) -> Option<(u16, &'static str)> {
    if e.kind != benilla_protocol::messages::ObjectType::Player {
        return None;
    }
    if QUEST_LOG_FIELDS.contains(&e.index) {
        return Some((QUEST_LOG_FIELDS.start, "UNIT_QUEST_LOG_CHANGED"));
    }
    (e.index == benilla_protocol::field::FIELD_PLAYER_FLAGS)
        .then_some((e.index, "PLAYER_FLAGS_CHANGED"))
}

/// The charmer handler's range (`0x728d60`, registered at unit offset `0x18` for `0x10` bytes,
/// `0x741ea3`-`0x741ea9`): `UNIT_FIELD_CHARMEDBY` and `UNIT_FIELD_SUMMONEDBY`, run once a block.
const CHARMER_FIELDS: std::ops::Range<u16> = benilla_protocol::field::FIELD_UNIT_CHARMEDBY
    ..benilla_protocol::field::FIELD_UNIT_CHARMEDBY + 4;

/// A type handler on the field that runs the reaction update (`0x71f8f0`): the flags callback on
/// bits `0x180` (`0x73c4f2`), the faction template's (`0x723680`), the PvP byte's on byte 1 moved
/// (`0x724d90`) and the charmer's on its range (`0x728daf`).
fn reaction_watch(e: &FieldChanged) -> bool {
    use benilla_protocol::field::{
        FIELD_UNIT_BYTES_2, FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_FLAGS,
    };
    let moved = e.old ^ e.new;
    (e.unit_field(FIELD_UNIT_FLAGS) && moved & 0x180 != 0)
        || e.unit_field(FIELD_UNIT_FACTIONTEMPLATE)
        || (e.unit_field(FIELD_UNIT_BYTES_2) && (moved >> 8) & 0xff != 0)
        || (e.is_unit() && CHARMER_FIELDS.contains(&e.index))
}

/// The field watches on any object within `fields`, in the values walk's field order (`0x4d5620`-`0x4d56d7`): the
/// pet-change handler on the charm and summon halves (`0x6d1970`, registered on the unit's first
/// four fields at `0x6e4676`), a plate's health watchers (`0x61bf10` on `UNIT_FIELD_HEALTH`,
/// `0x61bf80` on `GAMEOBJECT_BYTES_1`), then the pet signals and the flags callback's arms in field
/// order. The pet signals name the unit the `"pet"` token names, our charm else our summon, with
/// that token (`0x60bb70`); the flags callback's pet arm (`0x73c503`-`0x73c53d`) fires
/// `PET_ATTACK_START`/`STOP` for a unit whose charmer, else summoner, is us (`0x5d30a0`), ahead of
/// its tooltip update (`0x73c545`) and unselectable break (`0x73c5b4`).
fn field_watches(
    sc: &mut Scene,
    guid: u64,
    merged: &Merged,
    fields: impl std::ops::RangeBounds<u16>,
) {
    if !merged.pet_edges.is_empty() && fields.contains(&benilla_protocol::field::FIELD_UNIT_CHARM) {
        crate::windows::focus::pet_watch(&mut sc.ui, guid, merged.pet_edges.clone());
    }
    let mut steps: Vec<u16> = merged
        .watches
        .iter()
        .map(|w| w.field())
        .filter(|f| fields.contains(f))
        .collect();
    steps.sort_unstable();
    steps.dedup();
    for field in steps {
        run_watches(sc, guid, merged, field..=field);
    }
}

/// Our own unit's fields in `range`, field by field: each field's type handlers, then its script
/// watch's signal (`0x4d5661`, `0x4d567b`).
fn own_field_steps(
    sc: &mut Scene,
    guid: u64,
    merged: &Merged,
    range: impl std::ops::RangeBounds<u16>,
) {
    let mut fields: Vec<u16> = merged
        .watches
        .iter()
        .map(|w| w.field())
        .chain(merged.signals.iter().map(|&(index, _)| index))
        .filter(|f| range.contains(f))
        .collect();
    fields.sort_unstable();
    fields.dedup();
    for field in fields {
        run_watches(sc, guid, merged, field..=field);
        own_stat_signals(sc, guid, &merged.signals, field..=field);
    }
}

/// [`field_watches`]' handlers on the fields in `fields`, in the order the delta queued them.
fn run_watches(
    sc: &mut Scene,
    guid: u64,
    merged: &Merged,
    fields: impl std::ops::RangeBounds<u16>,
) {
    if !merged.watches.iter().any(|w| fields.contains(&w.field())) {
        return;
    }
    let ours = sc
        .index
        .0
        .get(&guid)
        .and_then(|&e| sc.stores.get(e).ok())
        .is_some_and(|s| {
            sc.self_guid.0.is_some()
                && crate::windows::pet::pet_combat_flag(s, sc.self_guid.0).is_some()
        });
    for &event in merged
        .watches
        .iter()
        .filter(|w| fields.contains(&w.field()))
    {
        match event {
            FieldWatch::Health | FieldWatch::ObjectHealth => {
                let Some(store) = sc.index.0.get(&guid).and_then(|&e| sc.stores.get(e).ok()) else {
                    continue;
                };
                if matches!(event, FieldWatch::Health) {
                    crate::windows::tooltip::health_watch(&mut sc.ui, guid, store);
                } else {
                    crate::windows::tooltip::object_health_watch(&mut sc.ui, guid, store);
                }
            }
            // The player flags type handler (`0x6e1c20`, set for every player at `0x6e46ba`) signals
            // with no registration test (`0x6e0fd0` -> `0x6e107a`).
            FieldWatch::Signal(index, event)
                if index == benilla_protocol::field::FIELD_PLAYER_FLAGS =>
            {
                sc.ui.unit_signal(guid, event, Vec::new());
            }
            // The unit's script watch, present only while the unit is registered (`0x614190`).
            FieldWatch::Signal(_, event) => sc.ui.watch_signal(guid, event),
            FieldWatch::Reaction(_) => reaction_update(sc, guid),
            FieldWatch::NameUpdate(_) => {
                crate::windows::tooltip::unit_name_update(&mut sc.ui, guid)
            }
            // The signal, then the pet-attacking global (`0x5d30b2` then `0x5d30ba`, `0x5d30c8` then `0x5d30d0`): a handler of the event reads the old value.
            FieldWatch::Attack(on) if ours => {
                sc.ui.fire(
                    if on {
                        "PET_ATTACK_START"
                    } else {
                        "PET_ATTACK_STOP"
                    },
                    Vec::new(),
                );
                sc.ui.world(move |world| {
                    if let Some(mut bar) = world.get_resource_mut::<crate::windows::pet::PetBar>() {
                        bar.attacking = on;
                    }
                });
            }
            FieldWatch::Skinnable => crate::windows::tooltip::skinnable_watch(&mut sc.ui, guid),
            FieldWatch::Aura => sc.signals.unique_unit_signal(guid, "UNIT_AURA"),
            FieldWatch::Unselectable => crate::windows::focus::unselectable_watch(&mut sc.ui, guid),
            FieldWatch::Renamed => crate::windows::pet::pet_renamed(guid, ours, &mut sc.ui),
            FieldWatch::Number => pet_number_watch(sc, guid),
            FieldWatch::StandDead => sc
                .ui
                .world(move |world| crate::windows::focus::stand_state_died(world, guid)),
            FieldWatch::Level => sc
                .ui
                .world(move |world| crate::units::vplates::level_watch(world, guid)),
            // The guild change's event, then its unit signal (`0x6e1bd9` -> `0x6df7a0`, `0x6df7d2`).
            FieldWatch::Guild => {
                sc.ui.fire("TABARD_CANSAVE_CHANGED", Vec::new());
                crate::windows::guild::player_guild_signal(&mut sc.ui, guid);
            }
            // A bare `PLAYER_GUILD_UPDATE` (`0x6d1b02`).
            FieldWatch::GuildRank => sc.ui.fire("PLAYER_GUILD_UPDATE", Vec::new()),
            FieldWatch::GuildStamp(stamp) => guild_stamp_watch(sc, guid, stamp),
            // The trade-skill list's refresh in place (`0x6e1e9c`), the alert recompute (`0x6e1ea4`), the rest ours alone (`0x6e1eb6`).
            FieldWatch::VisibleEntry(_) => {
                sc.ui.world(crate::windows::tradeskill::refresh_in_place);
                sc.ui.world(crate::windows::char::update_inventory_alerts);
            }
            // `UNIT_INVENTORY_CHANGED` to every token naming the player (`0x4d567b` -> `0x60c260` -> `0x60bf10`), ungated until #1670.
            FieldWatch::Inventory(_) => sc.ui.write(move |script| {
                script.fire_unit_event(guid, "UNIT_INVENTORY_CHANGED", Vec::new())
            }),
            _ => {}
        }
    }
}

/// The reaction update's signals (`0x71f8f0`): nameplate bar colour (`0x71f915` -> `0x98ee30`),
/// then `UNIT_FACTION` to every token naming the unit (`0x71f92e`); for our own unit, then the
/// questgivers' sweep (`0x71f94b`) and every other visible unit we do not own by charmer, else
/// creator (`0x71f957` -> `0x718e50`, `0x718ed2`); for any other unit, its owned pets (`0x71f974`
/// -> `0x718f00`, `0x718f7f`), then its interact refresh (`0x71f983`).
fn reaction_update(sc: &mut Scene, guid: u64) {
    sc.ui
        .world(move |world| crate::units::vplates::colour_watch(world, guid));
    sc.ui.unit_signal(guid, "UNIT_FACTION", Vec::new());
    if sc.self_guid.0 == Some(guid) {
        sc.ui.world(crate::units::quest_markers::sweep);
        let me = guid;
        let mut others: Vec<u64> = sc
            .index
            .0
            .iter()
            .filter(|&(&g, _)| g != me)
            .filter_map(|(&g, &e)| Some((g, sc.stores.get(e).ok()?)))
            .filter(|(_, s)| {
                s.0.is_unit()
                    && s.0
                        .unit_owner(benilla_protocol::messages::OwnerFallback::CreatedBy)
                        != Some(me)
            })
            .map(|(g, _)| g)
            .collect();
        others.sort_unstable();
        for other in others {
            sc.ui
                .world(move |world| crate::units::vplates::colour_watch(world, other));
            sc.ui.unit_signal(other, "UNIT_FACTION", Vec::new());
        }
        return;
    }
    let mut pets: Vec<u64> = sc
        .index
        .0
        .iter()
        .filter(|&(&g, _)| g != guid)
        .filter_map(|(&g, &e)| Some((g, sc.stores.get(e).ok()?)))
        .filter(|(_, s)| {
            s.0.is_unit()
                && s.0
                    .unit_owner(benilla_protocol::messages::OwnerFallback::CreatedBy)
                    == Some(guid)
                // `0x718f51`-`0x718f63`: skip pets with `UNIT_FIELD_FLAGS` bit `0x100`.
                && s.0.unit_flags() & 0x100 == 0
        })
        .map(|(g, _)| g)
        .collect();
    pets.sort_unstable();
    for pet in pets {
        sc.ui
            .world(move |world| crate::units::vplates::colour_watch(world, pet));
        sc.ui.unit_signal(pet, "UNIT_FACTION", Vec::new());
    }
    sc.ui
        .world(move |world| crate::units::quest_markers::refresh(world, guid));
}

/// The pet number's field handler (`0x72cff0`): a held unit's name re-read, asking on a miss (`0x72d01c`), its scale restamped by `entities::model_scale`'s store watch (`0x72d025`) and its nameplate released (`0x72d02c`); then `UNIT_CLASSIFICATION_CHANGED` to every token naming the guid (`0x72d034` -> `0x60bf10`), and `PET_UI_UPDATE` when it is the pet list's head (`0x72d041`, `0x72d05f`).
fn pet_number_watch(sc: &mut Scene, guid: u64) {
    if let Some(store) = sc.index.0.get(&guid).and_then(|&e| sc.stores.get(e).ok()) {
        let _ = sc.names.resolve_unit(guid, Some(store), &sc.net);
        sc.ui.write(move |script| script.release_nameplate(guid));
    }
    sc.ui.write(move |script| {
        script.fire_unit_event(guid, "UNIT_CLASSIFICATION_CHANGED", Vec::new());
    });
    if sc.pets.as_ref().and_then(|l| l.head()) == Some(guid) {
        sc.ui.fire("PET_UI_UPDATE", Vec::new());
    }
}

/// The entry watch (`0x72ceb0`): the unit's creature record re-read under its new
/// `OBJECT_FIELD_ENTRY`, asking on a miss, whose answer runs the record callback
/// ([`crate::windows::tooltip::creature_landed`], `0x72cde0`). With the record cached: the
/// nameplate released (`0x72cf01`), the unit-name update and `UNIT_CLASSIFICATION_CHANGED` to every
/// token naming the guid (`0x72cf10`, `0x72cf1e`), then the totem slot it holds renamed
/// (`0x72cf2b`). A script's entry swap reaches this: Svala Sorrowgrave turns from a normal unit
/// into an elite Val'kyr in Utgarde Pinnacle.
fn entry_watch(sc: &mut Scene, guid: u64) {
    let store = sc.index.0.get(&guid).and_then(|&e| sc.stores.get(e).ok());
    let entry = store.and_then(|s| s.0.object_entry()).filter(|&e| e != 0);
    let Some(entry) = entry else {
        return;
    };
    let _ = sc.names.resolve_creature(entry, guid, &sc.net);
    if sc.names.creature_record(entry).is_none() {
        return;
    }
    sc.ui.write(move |script| script.release_nameplate(guid));
    crate::windows::tooltip::unit_name_update(&mut sc.ui, guid);
    sc.ui
        .unit_signal(guid, "UNIT_CLASSIFICATION_CHANGED", Vec::new());
    sc.ui
        .world(move |world| crate::windows::totem::entry_changed(world, guid));
}

/// Our own unit's watches in field order (`0x4d5550`): critter (`0x6cf6c0`), health (`0x73f330`), flags (`0x60c240`), dynamic and player flags (`0x6e103a`, `0x6e10fb`), honor.
/// `UNIT_FIELD_FLAGS` bit `0x100000`, taxi flight.
const UNIT_FLAG_TAXI_FLIGHT: u32 = 0x10_0000;
/// `UNIT_FIELD_FLAGS_2` bit `0x1`, feign death.
pub(crate) const UNIT_FLAG2_FEIGN_DEATH: u32 = 0x1;
/// `UNIT_FIELD_FLAGS_2` bit `0x40`, force movement.
const UNIT_FLAG2_FORCE_MOVEMENT: u32 = 0x40;

/// Stamps any unit's base re-picks of one values update in its turn among the packets' plays.
fn stamp_repicks(sc: &mut Scene, guid: u64, repicks: crate::units::creature_anim::RepickBy) {
    if let Some(&e) = sc.index.0.get(&guid).filter(|_| repicks.any()) {
        let seq = sc.play_seq.next();
        sc.commands
            .queue(move |world: &mut World| repicks.stamp_at(world, e, seq));
    }
}

fn own_flags_watch(sc: &mut Scene, guid: u64, mut merged: Merged) {
    use benilla_protocol::field::{
        FIELD_PLAYER_FARSIGHT, FIELD_PLAYER_FLAGS, FIELD_UNIT_BYTES_2, FIELD_UNIT_DISPLAYID,
        FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_FLAGS,
    };
    if sc.parked.is_reenabled(guid) {
        merged.keep_type_handlers();
    }
    stamp_repicks(sc, guid, merged.repicks);
    if let Some(channel) = merged.channel {
        sc.channel_changes.write(channel);
    }
    // The entry watch (`0x707960`), the count watch (`0x707720`), the charges watch (`0x707880`), then the enchant watch (`0x708bd0`), each its own handler in field order.
    if let Some(old) = merged.item_entry {
        item_entry_watch(sc, guid, old);
    }
    // The count watch's quest log and currency legs sit in its own handler, past its container and character page legs (`0x707820`, `0x70782c`).
    if merged.item_stack {
        sc.ui
            .world(move |world| crate::windows::items::watch::stack_changed(world, guid));
        item_quest_watch(sc, guid);
        // Its tail: an `INVTYPE_AMMO` item runs the alert recompute (`0x707837`-`0x707864`).
        sc.ui
            .world(move |world| crate::windows::items::watch::stack_alerts(world, guid));
    }
    // The charges watch (`0x707880`), between the count's and the enchants' in field order.
    if merged.item_charges {
        sc.ui
            .world(move |world| crate::windows::items::watch::charges_changed(world, guid));
    }
    // The flags watch (`0x707a30`): the moved `0x10` bit on our worn item runs the alert recompute (`0x707a66`-`0x707ac6`).
    if let Some((old, new)) = merged.item_flags {
        if (old ^ new) & 0x10 != 0 {
            sc.ui
                .world(move |world| crate::windows::items::watch::flags_changed(world, guid));
        }
    }
    if merged.item_enchants {
        sc.ui
            .world(move |world| crate::windows::items::watch::enchants_changed(world, guid));
    }
    // The durability watch ends in the alert recompute whatever the item (`0x707c08`).
    if merged.item_durability {
        sc.ui.world(crate::windows::char::update_inventory_alerts);
    }
    // The bag's slot watch (`0x5d9600`), once per slot field that moved, only on a bag the UI watches.
    for (j, old) in merged.bag_slots.clone() {
        sc.ui.world(move |world| {
            crate::windows::items::watch::bag_slot_changed(world, guid, j, old)
        });
    }
    // Another unit's death logs its `UNIT_DIED` and cries in its death anim (`0x72929d` ->
    // `0x7561ed`), once per watch that ran it, behind the anim's seated gate
    // (`0x729277`-`0x729299`); our own logs in the player's death (`crate::player::death`).
    let anim = merged.deaths > 0
        && crate::player::death::runs_death_anim(
            unit_seated(sc, guid),
            sc.index
                .0
                .get(&guid)
                .and_then(|&e| sc.stores.get(e).ok())
                .map_or(0, |s| s.0.unit_flags2()),
        );
    let own_unit = sc.self_guid.0 == Some(guid);
    let logs = !own_unit && anim;
    // One death run: the combat log's `UNIT_DIED`, then the interact target cleared with its guid,
    // ungated (`0x7293bf` -> `0x512e60`): the window on it closes.
    let death = |sc: &mut Scene| {
        // The player half first (`0x72923a` -> `0x6dc0f0`): a party member's line.
        if !own_unit {
            sc.ui
                .world(move |world| crate::player::death::party_member_died(world, guid));
        }
        // Every unit's death zeroes its attack-sent guid (`0x729241`); our own clears in the
        // player's death ([`crate::player::death`]).
        if !own_unit {
            sc.ui.world(move |world| {
                let e = world
                    .resource::<benilla_session::net::GuidIndex>()
                    .0
                    .get(&guid)
                    .copied();
                if let Some(mut e) = e.and_then(|e| world.get_entity_mut(e).ok()) {
                    e.remove::<crate::units::creature_anim::Engaged>();
                }
            });
        }
        if logs {
            sc.ui
                .world(move |world| crate::player::death::death_anim(world, guid));
        }
        // Then our casts at it and our target (`0x7292e7`, `0x7292f1`).
        crate::windows::focus::unit_died(&mut sc.ui, guid);
        sc.ui
            .world(move |world| crate::windows::session::clear_interact_target(world, guid));
    };
    // The entry watch (`0x72ceb0`, a type handler on field 3, `0x741d53`), first in field order.
    if merged.unit_entry {
        entry_watch(sc, guid);
    }
    use benilla_protocol::field::{FIELD_UNIT_HEALTH, FIELD_UNIT_NPC_FLAGS};
    // Our own unit's watches run field by field with its own handlers below ([`own_field_steps`]).
    let own = sc.self_guid.0 == Some(guid);
    if !own {
        field_watches(sc, guid, &merged, ..FIELD_UNIT_HEALTH);
    }
    // A field's type handlers are linked ahead of its object's own (`0x4d5661`, `0x4d567b`): health's
    // type handler (`0x73f330`, `0x741d5e`) before a plate's watcher on the same field. A fall
    // reddens the unit's plate (`0x73f3bb`) ahead of its death leg.
    if merged.health_fell {
        sc.ui
            .write(move |script| script.nameplate_damage_feedback(guid));
    }
    for _ in 0..merged.deaths - u8::from(merged.flag_died) {
        death(sc);
    }
    if !own {
        field_watches(
            sc,
            guid,
            &merged,
            FIELD_UNIT_HEALTH..FIELD_UNIT_DYNAMIC_FLAGS,
        );
    }
    // The dynamic flags watch (`0x740570`): Looting (`0x7405af`), then on the dead bit's move
    // `UNIT_HEALTH` and the shown power's event (`0x7405e0`, `0x740605`) ahead of its death
    // (`0x740623`), then on the tapped bit's `UNIT_FACTION` (`0x740686`).
    if !own {
        dynamic_flags_head(sc, guid, &merged);
    }
    if merged.flag_died {
        death(sc);
    }
    if !own {
        dynamic_flags_tail(sc, guid, &merged);
        field_watches(
            sc,
            guid,
            &merged,
            FIELD_UNIT_DYNAMIC_FLAGS..FIELD_UNIT_NPC_FLAGS,
        );
    }
    // The NPC-flag watch's quest leg (`0x71a104`-`0x71a133`): the questgiver bit lost on the open window's giver closes it through the giver's close, nothing owed.
    if let Some((old, new)) = merged.npc_flags {
        if old & NPC_FLAG_QUESTGIVER != 0 && new & NPC_FLAG_QUESTGIVER == 0 {
            sc.ui.world(move |world| {
                let open = world
                    .get_non_send_resource::<crate::windows::quest::QuestGiver>()
                    .is_some_and(|q| q.npc == Some(guid));
                if open {
                    crate::windows::quest::giver_finished(world, false, 0, false);
                }
            });
        }
        // Its taxi leg (`0x71a13b`-`0x71a16d`): the flight master bit lost on the open map's flight master.
        if old & NPC_FLAG_FLIGHTMASTER != 0 && new & NPC_FLAG_FLIGHTMASTER == 0 {
            sc.ui.world(move |world| {
                let open = world
                    .get_resource::<crate::windows::taxi::TaxiState>()
                    .is_some_and(|t| t.unit == Some(guid));
                if open {
                    crate::windows::taxi::close_map(world);
                }
            });
        }
        // Its trainer leg (`0x71a172`-`0x71a1a0`): the trainer bit lost on the open trainer.
        if old & NPC_FLAG_TRAINER != 0 && new & NPC_FLAG_TRAINER == 0 {
            sc.ui.world(move |world| {
                let open = world
                    .get_resource::<crate::windows::trainer::TrainerOpen>()
                    .is_some_and(|t| t.trainer == Some(guid));
                if open {
                    crate::windows::trainer::set_none(world);
                }
            });
        }
        // Its bank leg (`0x71a1a8`-`0x71a1db`): the banker bit lost on the open bank's banker.
        if old & NPC_FLAG_BANKER != 0 && new & NPC_FLAG_BANKER == 0 {
            sc.ui.world(move |world| {
                let open = world
                    .get_non_send_resource::<crate::windows::bank::BankOpen>()
                    .is_some_and(|b| b.banker == Some(guid));
                if open {
                    crate::windows::bank::set_banker_none(world);
                }
            });
        }
        // Its guild bank leg (`0x71a1eb`-`0x71a216`): the guild banker bit lost on the open guild banker.
        if old & NPC_FLAG_GUILD_BANKER != 0 && new & NPC_FLAG_GUILD_BANKER == 0 {
            sc.ui.world(move |world| {
                let open = world
                    .get_non_send_resource::<crate::windows::guild_bank::GuildBankState>()
                    .is_some_and(|b| b.banker() == Some(guid));
                if let (true, Some(mut ui)) = (
                    open,
                    world.get_resource_mut::<crate::ui_host::script::live::UiEvents>(),
                ) {
                    crate::windows::guild_bank::set_guild_banker_none(&mut ui);
                }
            });
        }
    }
    // Another player's watches past the NPC flags, field by field: its flags, guild id, rank, title byte, guild timestamp, quest log, visible slots and chosen title (`0x4d5620`-`0x4d56d7`); ours run in index order in [`own_player_watches`].
    if !own {
        field_watches(sc, guid, &merged, FIELD_UNIT_NPC_FLAGS..);
    }
    // The target's aura state (`0x716810`), and our pet's power, its predicted copy re-seeded
    // (`0x722c50` -> `0x53d1b0`).
    let target = sc.selection.as_deref().and_then(|s| s.guid);
    if sc.self_guid.0 != Some(guid) {
        if merged.aura_state_moved && target == Some(guid) {
            aura_state_watch(sc);
        }
        let our_pet = sc
            .self_guid
            .0
            .and_then(|me| sc.index.0.get(&me))
            .and_then(|&e| sc.stores.get(e).ok())
            .and_then(|s| s.0.unit_pet_guid());
        if merged.power_moved && our_pet == Some(guid) {
            sc.ui.world(crate::windows::action::usable_cache::step(
                crate::windows::action::usable_cache::Pass::Power,
            ));
        }
        return;
    }
    use benilla_protocol::field::{
        FIELD_UNIT_AURASTATE, FIELD_UNIT_CRITTER, FIELD_UNIT_POWER_REGEN_FLAT_MODIFIER,
    };
    // The pet-change handler on our charm and summon halves (`0x6d1970`).
    if !merged.pet_edges.is_empty() {
        crate::windows::focus::pet_watch(&mut sc.ui, guid, merged.pet_edges.clone());
    }
    if merged.pet_moved {
        possess_lookup(sc, guid);
    }
    // Our charm and summon fields' script watches, event slots 0 and 2: `UNIT_PET`, whose `"pet"` resolves at the call.
    own_field_steps(sc, guid, &merged, ..FIELD_UNIT_CRITTER);
    if merged.critter_moved {
        // The bar's companion update for the old critter, then the new (`0x6cf6fc`, `0x6cf71b`).
        let new = sc
            .index
            .0
            .get(&guid)
            .and_then(|&e| sc.stores.get(e).ok())
            .and_then(|s| s.0.unit_critter())
            .unwrap_or(0);
        let (lo, hi) = merged.critter_old;
        let old = (u64::from(hi.unwrap_or((new >> 32) as u32)) << 32)
            | u64::from(lo.unwrap_or(new as u32));
        for critter in [old, new] {
            let entry = crate::windows::companion::critter_entry(critter);
            sc.ui
                .world(move |world| crate::windows::action::slots::critter_changed(world, entry));
        }
        crate::windows::companion::critter_update(&mut sc.ui);
    }
    let split = merged
        .death
        .partition_point(|&(index, ..)| index < FIELD_UNIT_FLAGS);
    let (before, after) = merged.death.split_at(split);
    own_field_steps(sc, guid, &merged, FIELD_UNIT_CRITTER..FIELD_UNIT_HEALTH);
    // Health's death, a type handler, ahead of its script watch (`0x4d5661`, `0x4d567b`).
    own_death_fields(sc, guid, before);
    own_field_steps(
        sc,
        guid,
        &merged,
        FIELD_UNIT_HEALTH..FIELD_UNIT_POWER_REGEN_FLAT_MODIFIER,
    );
    // Our power regen modifiers' watch, between health and level in field order: `PLAYER_DAMAGE_DONE_MODS` with `"player"` (`0x6e57f0` -> `0x6cddd0`).
    if merged.regen_mods_moved {
        sc.ui.fire(
            "PLAYER_DAMAGE_DONE_MODS",
            vec![benilla_ui::script::ScriptValue::Str("player".into())],
        );
    }
    // Our level's watch, a type handler ahead of the field's script watch: the book update, no
    // re-sort (`0x6d66fd`), the trainer's re-evaluation (`0x6d6702`), the plates' levels flag set
    // for the next walk (`0x6d6709` -> `0x7153a0`), then its battleground event (`0x6d6715`).
    if merged.level_moved {
        sc.ui.fire("SPELLS_CHANGED", Vec::new());
        sc.ui.world(crate::windows::trainer::refresh);
        sc.ui.write(|script| script.set_nameplate_levels(true));
        sc.ui.fire("PVPQUEUE_ANYWHERE_UPDATE_AVAILABLE", Vec::new());
    }
    own_field_steps(
        sc,
        guid,
        &merged,
        FIELD_UNIT_POWER_REGEN_FLAT_MODIFIER..FIELD_UNIT_FLAGS,
    );
    // The flags callback runs the active player's flags arm first (`0x73c36f` -> `0x728f70`): on
    // the combat bit (`0x728fa3`) the usable update, counted in `usable_updates`, then the regen
    // edge (`0x728fc5` -> `0x524600`); a landing's zone update (`0x728ff9`-`0x729002`); then the
    // callback's reaction and pet arms, then the field's script watch.
    // Its stun arm first: the mover sync (`0x728f78`, `0x728f91`).
    if merged.stun_moved {
        sc.ui
            .world(|world| crate::player::mover_sync::sync_at_site(world, true));
    }
    if let Some(in_combat) = merged.combat_moved {
        sc.ui
            .write(move |script| script.set_regen_enabled(!in_combat));
        // `0x524600` updates combat binding mode 1 (`0x5206e0`) on combat state edges.
        sc.ui
            .world(crate::host::bindings::refresh_combat_binding_layer);
    }
    if merged.taxi_landed {
        sc.ui.world(crate::windows::chat::zone_update_on_landing);
    }
    own_field_steps(sc, guid, &merged, FIELD_UNIT_FLAGS..=FIELD_UNIT_FLAGS);
    // The flags 2 watch on our player: feign death set stops the mover, a sync that may neither
    // move nor turn (`0x73c5f3`, `0x73c620`); the comprehend bit moved, the language update
    // (`0x73c66a`); its last arm, the force-move bit moved, syncs again (`0x73c7eb`, `0x73c817`).
    let feigned = merged
        .flags2
        .is_some_and(|(old, new)| (old ^ new) & new & UNIT_FLAG2_FEIGN_DEATH != 0);
    if feigned {
        sc.ui
            .world(|world| crate::player::mover_sync::sync_at_site(world, false));
    }
    if merged.comprehend_moved {
        sc.ui.fire("LANGUAGE_LIST_CHANGED", Vec::new());
    }
    let forced = merged
        .flags2
        .is_some_and(|(old, new)| (old ^ new) & UNIT_FLAG2_FORCE_MOVEMENT != 0);
    if forced {
        sc.ui
            .world(|world| crate::player::mover_sync::sync_at_site(world, true));
    }
    own_field_steps(
        sc,
        guid,
        &merged,
        FIELD_UNIT_FLAGS + 1..FIELD_UNIT_AURASTATE,
    );
    let split = after.partition_point(|&(index, ..)| index < FIELD_PLAYER_FLAGS);
    let (unit, player) = after.split_at(split);
    let split = unit.partition_point(|&(index, ..)| index < FIELD_UNIT_DISPLAYID);
    let (unit, past_display) = unit.split_at(split);
    own_death_fields(sc, guid, unit);
    own_field_steps(
        sc,
        guid,
        &merged,
        FIELD_UNIT_AURASTATE..FIELD_UNIT_DISPLAYID,
    );
    // Our display id's watch (`0x716860`) closes an open barber shop, in field order.
    if merged.display_moved {
        sc.ui.world(crate::windows::barber::display_changed);
    }
    own_field_steps(
        sc,
        guid,
        &merged,
        FIELD_UNIT_DISPLAYID..FIELD_UNIT_DYNAMIC_FLAGS,
    );
    // The dynamic flags watch, a type handler ahead of the field's script watch.
    dynamic_flags_head(sc, guid, &merged);
    own_death_fields(sc, guid, past_display);
    dynamic_flags_tail(sc, guid, &merged);
    own_field_steps(
        sc,
        guid,
        &merged,
        FIELD_UNIT_DYNAMIC_FLAGS..FIELD_UNIT_BYTES_2,
    );
    // The PvP byte's watch runs the reaction update (`0x728d20` -> `0x724d90` -> `0x724dad`), then
    // triggers PvP for the active player (`0x724dd6`), ahead of the form byte's in byte order.
    own_field_steps(sc, guid, &merged, FIELD_UNIT_BYTES_2..=FIELD_UNIT_BYTES_2);
    if merged.pvp_byte_set {
        crate::windows::tutorial::queue_trigger(
            &mut sc.ui,
            crate::windows::tutorial::id::PVP_COMBAT,
        );
    }
    if let Some((old_form, form)) = merged.form {
        sc.ui
            .world(move |world| crate::windows::bank::form_entered(world, form));
        // The form watch (`0x6da130`): a form entered with nothing tracked casts the first tracking
        // spell the form admits, or a druid form left sounds (`0x6da377`), then the usable update,
        // the selection update (`0x6da389`), the form's preset bar and the bonus update
        // (`0x6da38e`) and `UPDATE_SHAPESHIFT_FORM`.
        if form != 0 {
            sc.ui.world(move |world| track_in_form(world, form));
        }
        sc.ui
            .world(move |world| crate::sound::form_moved(world, old_form, form));
        sc.ui.world(crate::windows::action::usable_cache::step(
            crate::windows::action::usable_cache::Pass::Full,
        ));
        crate::windows::action::signals::selection(&mut sc.ui);
        sc.ui.world(crate::windows::action::bonus::form_changed);
        sc.ui.fire("UPDATE_SHAPESHIFT_FORM", Vec::new());
    }
    own_field_steps(
        sc,
        guid,
        &merged,
        FIELD_UNIT_BYTES_2 + 1..benilla_protocol::field::UNIT_END,
    );
    // Our own fields' usable updates, then the aura state's (`0x716810`), not yet at their fields (#1660).
    for _ in 0..merged.usable_updates {
        sc.ui.world(crate::windows::action::usable_cache::step(
            crate::windows::action::usable_cache::Pass::Full,
        ));
    }
    if merged.aura_state_moved {
        aura_state_watch(sc);
    }
    if merged.power_moved {
        sc.ui.world(crate::windows::action::usable_cache::step(
            crate::windows::action::usable_cache::Pass::Power,
        ));
    }
    use benilla_protocol::field::{
        FIELD_PLAYER_BYTES_3, FIELD_PLAYER_CHOSEN_TITLE, FIELD_PLAYER_FIELD_BYTES2,
    };
    // The player block, field by field (`0x4d5620`-`0x4d56d7`): `PLAYER_FLAGS` first.
    if let Some((old, new)) = merged.pvp_flags {
        // The player-flags watch's AFK mirror write (`0x6e1026`), ahead of its PvP stamp (`0x6e102c`).
        sc.ui
            .world(move |world| crate::windows::chat::away::flags_watch(world, old, new));
        sc.pvp.watch(old, new, std::time::Instant::now());
        // Then the watcher's unit signal, any bit (`0x6e107a` -> `0x60bf10`).
        sc.ui.unit_signal(guid, "PLAYER_FLAGS_CHANGED", Vec::new());
    }
    // `PLAYER_FLAGS` is the one player field among the death edges: its own arms follow its signal.
    let split = player.partition_point(|&(index, ..)| index < FIELD_PLAYER_FARSIGHT);
    let (player, past_farsight) = player.split_at(split);
    own_death_fields(sc, guid, player);
    let watched_in = |range: std::ops::Range<u16>| -> Vec<(u16, u32, u32)> {
        merged
            .watched
            .iter()
            .copied()
            .filter(|(index, ..)| range.contains(index))
            .collect()
    };
    // `PLAYER_BYTES_2`'s rest state among the fields ahead of `PLAYER_BYTES_3`'s title byte.
    own_player_watches(sc, guid, &watched_in(0..FIELD_PLAYER_BYTES_3));
    if merged.inebriation_moved {
        // `0x6da6b0`: our inebriation or fake inebriation moved -> refresh plate levels (`0x7153a0`).
        sc.ui.write(|script| script.set_nameplate_levels(true));
    }
    own_field_steps(
        sc,
        guid,
        &merged,
        FIELD_PLAYER_BYTES_3..=FIELD_PLAYER_BYTES_3,
    );
    own_player_watches(
        sc,
        guid,
        &watched_in(FIELD_PLAYER_BYTES_3..QUEST_LOG_FIELDS.start),
    );
    // The log window's watch (`0x60c280`), then each moved slot's watch (`0x6df370`) in slot order.
    if !merged.quest_slots.is_empty() {
        sc.ui
            .unit_signal(guid, "UNIT_QUEST_LOG_CHANGED", Vec::new());
        if let Some(store) = sc.index.0.get(&guid).and_then(|&e| sc.stores.get(e).ok()) {
            let edges = quest_slot_edges(&merged.quest_slots, &store.0);
            sc.ui
                .world(move |world| crate::windows::quest_log::rows::slot_watch(world, edges));
        }
    }
    own_player_watches(
        sc,
        guid,
        &watched_in(QUEST_LOG_FIELDS.start..FIELD_PLAYER_CHOSEN_TITLE),
    );
    own_field_steps(
        sc,
        guid,
        &merged,
        FIELD_PLAYER_CHOSEN_TITLE..=FIELD_PLAYER_CHOSEN_TITLE,
    );
    own_player_watches(
        sc,
        guid,
        &watched_in(FIELD_PLAYER_CHOSEN_TITLE..FIELD_PLAYER_FARSIGHT),
    );
    if merged.farsight_moved {
        farsight_possess(sc, guid);
        // The far-sight callback's temporary bar update (`0x6e504a`), then its event whatever the
        // subject (`0x6e5056`), then at or below 0 health the active-player refresh (`0x6e5064`).
        sc.ui.world(crate::windows::pet::update_pet_temp_bar_step);
        sc.ui.fire("PLAYER_FARSIGHT_FOCUS_CHANGED", Vec::new());
        let health = sc
            .index
            .0
            .get(&guid)
            .and_then(|&e| sc.stores.get(e).ok())
            .and_then(|s| s.0.unit_health())
            .unwrap_or(0);
        if (health as i32) < 1 {
            crate::player::death::refresh_active_player(health, &mut sc.ui);
        }
    }
    own_death_fields(sc, guid, past_farsight);
    own_player_watches(
        sc,
        guid,
        &watched_in(FIELD_PLAYER_FARSIGHT..FIELD_PLAYER_FIELD_BYTES2),
    );
    // `PLAYER_FIELD_BYTES2`: the override-spell watch's selection update after its usable update
    // (`0x6d1c58`), then the override bar and the bonus update (`0x6d1c5d`, `0x6d1c62`).
    if merged.override_moved {
        crate::windows::action::signals::selection(&mut sc.ui);
        sc.ui.world(crate::windows::action::bonus::override_changed);
    }
    // The aura vision watch walks every visible unit with the moved bits (`0x6da7ba`).
    let vision = merged.aura_vision;
    if vision != 0 {
        sc.ui
            .world(move |world| crate::windows::aura::aura_vision_moved(world, vision));
    }
    own_player_watches(sc, guid, &watched_in(FIELD_PLAYER_FIELD_BYTES2..u16::MAX));
}

/// The dynamic flags watch's head (`0x740570`): Looting (`0x7405af`), then on the dead bit's move
/// `UNIT_HEALTH` and the shown power's event (`0x7405e0`, `0x740605`), ahead of its death (`0x740623`).
fn dynamic_flags_head(sc: &mut Scene, guid: u64, merged: &Merged) {
    if merged.looting {
        crate::windows::tutorial::queue_trigger(&mut sc.ui, crate::windows::tutorial::id::LOOTING);
    }
    if merged.dead_bit_moved {
        sc.ui
            .world(move |world| crate::units::vplates::colour_watch(world, guid));
        sc.ui.unit_signal(guid, "UNIT_HEALTH", Vec::new());
        let power = sc
            .index
            .0
            .get(&guid)
            .and_then(|&e| sc.stores.get(e).ok())
            .map_or(0, |s| s.0.unit_power_type());
        if let Some(event) = crate::windows::unit::power_event(power) {
            sc.ui.unit_signal(guid, event, Vec::new());
        }
    }
}

/// The dynamic flags watch's tail, after its death: the tapped bit's `UNIT_FACTION` (`0x740686`).
fn dynamic_flags_tail(sc: &mut Scene, guid: u64, merged: &Merged) {
    if merged.tapped_moved {
        sc.ui.unit_signal(guid, "UNIT_FACTION", Vec::new());
    }
}

/// Our unit watches' events for the moved fields in `range` (`0x614190` registers `0x60c240` on every field with an event slot, the active player registered at `0x7209a4` -> `0x720ab9`), each to every token naming us (`0x60bf10`), one per moved field in field order.
fn own_stat_signals(
    sc: &mut Scene,
    guid: u64,
    signals: &[(u16, &'static str)],
    range: impl std::ops::RangeBounds<u16>,
) {
    for &(_, event) in signals.iter().filter(|(index, _)| range.contains(index)) {
        sc.ui
            .write(move |script| script.fire_unit_event(guid, event, Vec::new()));
    }
}

/// A visible-item field's slot (0..19) and whether it is the slot's entry word, the visible entry watch's own (`0x6e464c`, 8 bytes a slot from `0x21c`).
fn visible_item_field(index: u16) -> Option<(u8, bool)> {
    let r = index.checked_sub(benilla_protocol::field::FIELD_PLAYER_VISIBLE_ITEM_1_ENTRYID)?;
    (r < 38).then_some(((r / 2) as u8, r % 2 == 0))
}

/// Our visible entry watch on `slot` (`0x6e1e10`), the entry moved by magnitude or sign (`0x6e1e56`-`0x6e1e7e`): the alert recompute (`0x6e1ea4`), then ours alone, the bar's usable update and its item updates for the old then the new entry (`0x6e1ec2`, `0x6e1ed2`, `0x6e1ee2`); the main hand's `UNIT_ATTACK` then its book update (`0x6e1f2c`, `0x6e1f37`), the off hand's `UNIT_ATTACK` (`0x6e1f21`), the ranged slot's `UNIT_RANGED_ATTACK_POWER` then its book update (`0x6e1f08`, `0x6e1f13`); the trade-skill list's refresh in place ahead of the alerts (`0x6e1e9c`).
fn visible_entry_watch(sc: &mut Scene, slot: u8, old: u32, new: u32) {
    let (old, new) = (old as i32, new as i32);
    if old.unsigned_abs() == new.unsigned_abs() && (old > 0) == (new > 0) {
        return;
    }
    sc.ui.world(crate::windows::tradeskill::refresh_in_place);
    sc.ui.world(crate::windows::char::update_inventory_alerts);
    sc.ui.world(crate::windows::action::usable_cache::step(
        crate::windows::action::usable_cache::Pass::Bar,
    ));
    for entry in [old.unsigned_abs(), new.unsigned_abs()] {
        sc.ui
            .world(move |world| crate::windows::action::slots::update_item(world, entry));
    }
    let player = || vec![benilla_ui::script::ScriptValue::Str("player".into())];
    match slot {
        15 => {
            sc.ui.fire("UNIT_ATTACK", player());
            sc.ui.fire("SPELLS_CHANGED", Vec::new());
        }
        16 => sc.ui.fire("UNIT_ATTACK", player()),
        17 => {
            sc.ui.fire("UNIT_RANGED_ATTACK_POWER", player());
            sc.ui.fire("SPELLS_CHANGED", Vec::new());
        }
        _ => {}
    }
}

/// The aura state's watch for us or the target (`0x716810`): the full usable update, then `PET_BAR_UPDATE_USABLE` (`0x716836`, `0x716842`).
fn aura_state_watch(sc: &mut Scene) {
    sc.ui.world(crate::windows::action::usable_cache::step(
        crate::windows::action::usable_cache::Pass::Full,
    ));
    sc.ui.fire("PET_BAR_UPDATE_USABLE", Vec::new());
}

/// The guild timestamp's watch (`0x6e1c60`): a stamp new for the player's guild drops its record and asks it again with the walk as its callback (`0x6e1d5f` -> `0x6e1b90`).
fn guild_stamp_watch(sc: &mut Scene, guid: u64, stamp: u32) {
    let Some(guild_id) = sc
        .index
        .0
        .get(&guid)
        .and_then(|&e| sc.stores.get(e).ok())
        .map(|s| s.0.player_guild_id())
    else {
        return;
    };
    let net = NetCommands(sc.net.0.clone());
    sc.ui
        .world(move |world| crate::windows::guild::stamp_changed(world, guild_id, stamp, &net));
}

/// The possess lookup (`0x5d62a0`) over our held fields, auras and transport.
fn possess_lookup(sc: &mut Scene, guid: u64) {
    let Some(&e) = sc.index.0.get(&guid) else {
        return;
    };
    let Ok(store) = sc.stores.get(e) else {
        return;
    };
    let riding = sc.riders.get(e).ok().map(|r| r.transport_guid);
    let (held, spells, summons) = &mut sc.possess;
    let catalogs = spells
        .as_deref()
        .map(|s| &s.catalog)
        .zip(summons.as_deref().map(|s| &s.0));
    crate::windows::pet::possess::find_possessed(
        &store.0,
        sc.auras.get(e).ok(),
        riding,
        catalogs,
        held,
        &mut sc.ui,
    );
}

/// Our far-sight watch: a subject held as an object takes the toggle and looks the spell up (`0x6e502f`, `0x6e5034`), any other the immediate clear and clears it (`0x6e503b`, `0x6e5042`).
fn farsight_possess(sc: &mut Scene, guid: u64) {
    let subject = sc
        .index
        .0
        .get(&guid)
        .and_then(|&e| sc.stores.get(e).ok())
        .and_then(|s| s.0.player_farsight());
    debug!("far-sight: PLAYER_FARSIGHT now {subject:?}");
    if subject.is_some_and(|g| sc.index.0.contains_key(&g)) {
        // The toggle with the object (`0x6e502f`).
        sc.ui.world(|world| {
            crate::player::far_sight::switch_view(world, true);
        });
        possess_lookup(sc, guid);
    } else {
        // The immediate clear (`0x6e503b`).
        sc.ui.world(crate::player::far_sight::release_if_engaged);
        crate::windows::pet::possess::set_possess_spell(&mut sc.possess.0, 0, &mut sc.ui);
    }
}

/// Our currency watches: the backpack, keyring and token slots' guids (`0x5d9c5b`, `0x5d9cb9`, `0x5d9ce8`) and the known-currencies pair (`0x6e5401`).
fn is_currency_watch(index: u16) -> bool {
    use benilla_protocol::field::{player_slot_of_field, FIELD_PLAYER_KNOWN_CURRENCIES};
    (FIELD_PLAYER_KNOWN_CURRENCIES..FIELD_PLAYER_KNOWN_CURRENCIES + 2).contains(&index)
        || player_slot_of_field(index)
            .is_some_and(|(slot, _)| crate::windows::currency::watched_slot(slot))
}

/// The buyback prices and stamps, the one range `0x585f80` watches.
fn is_buyback_watch(index: u16) -> bool {
    let first = benilla_protocol::field::FIELD_PLAYER_BUYBACK_PRICE_1;
    (first..first + 24).contains(&index)
}

/// A skill slot's second or third word, whose halves the skill watches cover (`0x6e5426`, `0x6e5450`, `0x6e546a`, `0x6e548c`).
fn is_skill_watch(index: u16) -> bool {
    let first = benilla_protocol::field::FIELD_PLAYER_SKILL_INFO_1_1;
    index.checked_sub(first).is_some_and(|r| {
        r < 3 * u16::from(benilla_protocol::messages::PLAYER_SKILL_SLOTS) && r % 3 != 0
    })
}

/// A moved skill word's watches in registration order (`0x6e5426`, `0x6e5450`, `0x6e546a`, `0x6e548c`), each its own handler step: the second word's value half (`0x6da4a0`) then max half (`0x6cddb0`), the third word's permanent-bonus half (`0x6cddb0`) then temporary-bonus half (`0x6d1bc0`).
fn skill_watches(sc: &mut Scene, index: u16, old: u32, new: u32) {
    let first = benilla_protocol::field::FIELD_PLAYER_SKILL_INFO_1_1;
    let slot = ((index - first) / 3) as u8;
    let low = old as u16 != new as u16;
    let high = old >> 16 != new >> 16;
    if (index - first) % 3 == 1 {
        if low {
            let old_value = old as u16;
            sc.ui.world(move |world| {
                crate::windows::char::skill_value_watch(world, slot, old_value);
            });
        }
        if high {
            sc.ui.world(crate::windows::char::skill_max_watch);
        }
    } else {
        if high {
            sc.ui.world(crate::windows::char::skill_max_watch);
        }
        if low {
            sc.ui.world(crate::windows::char::skill_temp_watch);
        }
    }
}

/// The `PLAYER_DAMAGE_DONE_MODS` range an edge at `index` belongs to, registered on the player block (`0x6e556a`, `0x6e5590`, `0x6e55b9`, `0x6e55df`, `0x6e57ca`, `0x6e586e`); `None` off them.
fn damage_mods_watch(index: u16) -> Option<u16> {
    use benilla_protocol::field::UNIT_END;
    // (first word past the player block's start, words), from each registration's byte range.
    const RANGES: [(u16, u16); 6] = [
        (0x3ff, 7),
        (0x406, 7),
        (0x40d, 7),
        (0x414, 1),
        (0x36c, 13),
        (0x418, 1),
    ];
    let at = index.checked_sub(UNIT_END)?;
    RANGES
        .iter()
        .find(|&&(first, n)| (first..first + n).contains(&at))
        .map(|&(first, _)| first)
}

/// The `COMBAT_RATING_UPDATE` range an edge at `index` belongs to: the 25 ratings (`0x6e577e`), the shield block (`0x6e57a1`) and the target resistance (`0x6e5894`); `None` off them.
fn rating_watch(index: u16) -> Option<u16> {
    use benilla_protocol::field::UNIT_END;
    const RANGES: [(u16, u16); 3] = [(0x43b, 25), (0x37b, 1), (0x417, 1)];
    let at = index.checked_sub(UNIT_END)?;
    RANGES
        .iter()
        .find(|&&(first, n)| (first..first + n).contains(&at))
        .map(|&(first, _)| first)
}

/// Our power regen modifiers, the unit block's run `PLAYER_DAMAGE_DONE_MODS` watches (`0x6e57f0`).
pub(super) fn is_regen_mods_watch(index: u16) -> bool {
    let first = benilla_protocol::field::FIELD_UNIT_POWER_REGEN_FLAT_MODIFIER;
    (first..first + 14).contains(&index)
}

/// Our slot fields' watches, the inventory watch's (`0x6e51c5`-`0x6e52c3`) and the containers' (`0x5d9c20`): every slot but the buyback's.
fn is_slot_watch(index: u16) -> bool {
    benilla_protocol::field::player_slot_of_field(index)
        .is_some_and(|(slot, _)| !(74..=85).contains(&slot))
}

/// One slot field's watches at `at` in `edges`, the field's handlers once: the containers' first (`0x5d98e3`), then the currency's (`0x5d991f`).
fn own_slot_watches(sc: &mut Scene, guid: u64, edges: &[(u16, u32, u32)], at: usize) {
    use benilla_protocol::field::player_slot_of_field;
    let (index, ..) = edges[at];
    let pair = index & !1;
    if index & 1 == 1 && at > 0 && edges[at - 1].0 == pair {
        return;
    }
    if let Some((slot, old, new)) = slot_edge(sc, guid, edges, at) {
        sc.ui.world(move |world| {
            crate::windows::items::watch::inv_slot_changed(world, slot, old, new)
        });
    }
    if is_currency_watch(index) || player_slot_of_field(index).is_none() {
        own_currency_watch(sc, guid, edges, at);
    }
}

/// The slot field at `at` in `edges`: its slot, old guid and new guid.
fn slot_edge(
    sc: &Scene,
    guid: u64,
    edges: &[(u16, u32, u32)],
    at: usize,
) -> Option<(u8, u64, u64)> {
    use benilla_protocol::field::player_slot_of_field;
    let (index, ..) = edges[at];
    let pair = index & !1;
    let (slot, _) = player_slot_of_field(index)?;
    let new = sc
        .index
        .0
        .get(&guid)
        .and_then(|&e| sc.stores.get(e).ok())
        .and_then(|s| s.0.player_slot(slot))?;
    let word = |i: u16, now: u32| {
        edges
            .iter()
            .find(|&&(at, ..)| at == i)
            .map_or(now, |&(_, old, _)| old)
    };
    let (lo_index, hi_index) = if player_slot_of_field(pair) == Some((slot, false)) {
        (pair, pair + 1)
    } else {
        (pair + 1, pair)
    };
    let old =
        u64::from(word(lo_index, new as u32)) | u64::from(word(hi_index, (new >> 32) as u32)) << 32;
    Some((slot, old, new))
}

/// Our currency watches' edges at `at` in `edges`, each 8-byte field's handler once (`0x4d5a80`'s size 8): the known pair's, or a slot's with its old and new guid.
fn own_currency_watch(sc: &mut Scene, guid: u64, edges: &[(u16, u32, u32)], at: usize) {
    use benilla_protocol::field::{player_slot_of_field, FIELD_PLAYER_KNOWN_CURRENCIES};
    let (index, ..) = edges[at];
    let pair = index & !1;
    // The field's low word when it moved, else its high word: the handler runs once per field.
    if index & 1 == 1 && at > 0 && edges[at - 1].0 == pair {
        return;
    }
    if (FIELD_PLAYER_KNOWN_CURRENCIES..FIELD_PLAYER_KNOWN_CURRENCIES + 2).contains(&index) {
        crate::windows::currency::known_update(&mut sc.ui);
        return;
    }
    let Some((slot, _)) = player_slot_of_field(index) else {
        return;
    };
    let Some(new) = sc
        .index
        .0
        .get(&guid)
        .and_then(|&e| sc.stores.get(e).ok())
        .and_then(|s| s.0.player_slot(slot))
    else {
        return;
    };
    let word = |i: u16, now: u32| {
        edges
            .iter()
            .find(|&&(at, ..)| at == i)
            .map_or(now, |&(_, old, _)| old)
    };
    let (lo_index, hi_index) = if player_slot_of_field(pair) == Some((slot, false)) {
        (pair, pair + 1)
    } else {
        (pair + 1, pair)
    };
    let old =
        u64::from(word(lo_index, new as u32)) | u64::from(word(hi_index, (new >> 32) as u32)) << 32;
    // Both items' classes read inside the field's handler, as the update stands now (`0x5d97fd`, `0x5d9813`).
    let class_of = |guid: u64| {
        let entry = sc
            .index
            .0
            .get(&guid)
            .and_then(|&e| sc.stores.get(e).ok())?
            .0
            .object_entry()?;
        let row = sc.icons.as_deref()?.item_dbc.get(&entry)?;
        Some(u32::from(row.class))
    };
    if crate::windows::currency::slot_fires(slot, old, new, class_of) {
        crate::windows::currency::display_update(&mut sc.ui);
    }
}

/// Whether `index` is one of our 25 daily-quest slots (`0x6e52fd`-`0x6e532d`).
fn is_daily_quest_watch(index: u16) -> bool {
    let first = benilla_protocol::field::FIELD_PLAYER_DAILY_QUESTS_1;
    (first..first + 25).contains(&index)
}

/// Whether `index` is one of our 128 explored words, the range the world map's watch covers (`0x547120`).
fn is_explored_watch(index: u16) -> bool {
    let first = benilla_protocol::field::FIELD_PLAYER_EXPLORED_ZONES_1;
    (first..first + benilla_protocol::messages::PLAYER_EXPLORED_ZONES_SLOTS).contains(&index)
}

/// Our player watches past the flags in field order: the bank's slot byte, honor, the currency watches, then the arena-team words once per update (`0x6cdda0`).
fn own_player_watches(sc: &mut Scene, guid: u64, edges: &[(u16, u32, u32)]) {
    let mut teams_done = false;
    let mut buyback_done = false;
    let mut inventory_signalled = false;
    let mut explored_done = false;
    for (at, &(index, old, new)) in edges.iter().enumerate() {
        // The explored words' watch, one handler over the 128, once per update (`0x5470d0`): the map set again over its cells against the bits as they stand (`0x546310`).
        if is_explored_watch(index) {
            if !std::mem::replace(&mut explored_done, true) {
                let watched = sc
                    .index
                    .0
                    .get(&guid)
                    .is_some_and(|&e| sc.stores.get(e).is_ok());
                if watched {
                    sc.ui.write(|script| script.world_map_explored_moved());
                }
            }
            continue;
        }
        // A visible slot's words: its entry watch first (the type's list, `0x4d5661`), then on the range's first moved word our unit's inventory watch (our list, `0x4d567b`; `0x614223` -> `0x60c260`), `UNIT_INVENTORY_CHANGED` to every token naming us (`0x60c26c`).
        if let Some((slot, entry)) = visible_item_field(index) {
            if entry {
                visible_entry_watch(sc, slot, old, new);
            }
            if !std::mem::replace(&mut inventory_signalled, true) {
                sc.ui.write(move |script| {
                    script.fire_unit_event(guid, "UNIT_INVENTORY_CHANGED", Vec::new())
                });
            }
            continue;
        }
        // The ammo watch (`0x5e84a2` -> `0x5e83e0`): the bar's usable update (`0x5e8413`), then `UNIT_INVENTORY_CHANGED` with `"player"` (`0x5e8427`).
        if index == benilla_protocol::field::FIELD_PLAYER_AMMO_ID {
            sc.ui.world(crate::windows::action::usable_cache::step(
                crate::windows::action::usable_cache::Pass::Bar,
            ));
            sc.ui.fire(
                "UNIT_INVENTORY_CHANGED",
                vec![benilla_ui::script::ScriptValue::Str("player".into())],
            );
            continue;
        }
        // The coinage watch (`0x6da070`): the trainer's re-evaluation (`0x6da085`), then `PLAYER_MONEY` (`0x6da091`), then an offer past the new purse trimmed to it (`0x6da104`); its coin sound plays from [`crate::sound`].
        if index == benilla_protocol::field::FIELD_PLAYER_FIELD_COINAGE {
            sc.ui.world(crate::windows::trainer::refresh);
            sc.ui.fire("PLAYER_MONEY", Vec::new());
            // The givers' status (`0x6da0b7`).
            sc.ui.world(crate::units::quest_markers::ask_all);
            sc.ui.write(move |script| script.trim_trade_offer(new));
            continue;
        }
        // The daily-quest slots, each its own watch (`0x6e5310`).
        if is_daily_quest_watch(index) {
            sc.ui.world(crate::windows::quest::daily::slot_watch);
            continue;
        }
        // The skill slots' halves, each its own watch (`0x6e5426`-`0x6e548c`).
        if is_skill_watch(index) {
            skill_watches(sc, index, old, new);
            continue;
        }
        // `PLAYER_DAMAGE_DONE_MODS` with `"player"`, once per moved range (`0x6cddd0`).
        if let Some(range) = damage_mods_watch(index) {
            if at == 0 || damage_mods_watch(edges[at - 1].0) != Some(range) {
                sc.ui.fire(
                    "PLAYER_DAMAGE_DONE_MODS",
                    vec![benilla_ui::script::ScriptValue::Str("player".into())],
                );
            }
            continue;
        }
        // `COMBAT_RATING_UPDATE`, then the skill list's rebuild, once per moved range (`0x6cddf0`, `0x6cddff`).
        if let Some(range) = rating_watch(index) {
            if at == 0 || rating_watch(edges[at - 1].0) != Some(range) {
                sc.ui.fire("COMBAT_RATING_UPDATE", Vec::new());
                sc.ui.world(crate::windows::char::rebuild_skills);
            }
            continue;
        }
        // The pet spell power's watch, registered on our player alone: the bare event (`0x6d1cb0`).
        if index == benilla_protocol::field::FIELD_PLAYER_PET_SPELL_POWER {
            sc.ui.fire("PET_SPELL_POWER_UPDATE", Vec::new());
            continue;
        }
        // The buyback prices' and stamps' watch, one handler over the range, once per update (`0x585f60`).
        if is_buyback_watch(index) {
            if !std::mem::replace(&mut buyback_done, true) {
                sc.ui.world(crate::windows::merchant::buyback_changed);
            }
            continue;
        }
        if is_slot_watch(index) || is_currency_watch(index) {
            own_slot_watches(sc, guid, edges, at);
            continue;
        }
        // The known-titles watches, registered once per u64 (`0x6e53cf`): `KNOWN_TITLES_UPDATE` with `"player"` (`0x6cddd0` -> `0x6cdde1`), once per moved field.
        if let Some(watch) = crate::windows::title::known_titles_watch(index) {
            let low_moved =
                at > 0 && crate::windows::title::known_titles_watch(edges[at - 1].0) == Some(watch);
            if !low_moved {
                sc.ui.fire(
                    "KNOWN_TITLES_UPDATE",
                    vec![benilla_ui::script::ScriptValue::Str("player".into())],
                );
            }
            continue;
        }
        // Our character points' watch, one handler over both fields (`0x5e8470`): `CHARACTER_POINTS_CHANGED` with each point's delta, read once the update stands (`0x5e8330`).
        if crate::windows::talent::is_character_points_watch(index) {
            let low_moved =
                at > 0 && crate::windows::talent::is_character_points_watch(edges[at - 1].0);
            if !low_moved {
                let now = sc
                    .index
                    .0
                    .get(&guid)
                    .and_then(|&e| sc.stores.get(e).ok())
                    .map(|s| {
                        (
                            s.0.player_talent_points().unwrap_or(0),
                            s.0.player_free_professions().unwrap_or(0),
                        )
                    })
                    .unwrap_or((new, 0));
                let (talent, professions) =
                    crate::windows::talent::character_points_deltas(edges, now);
                sc.ui.fire(
                    "CHARACTER_POINTS_CHANGED",
                    vec![
                        benilla_ui::script::ScriptValue::Int(talent),
                        benilla_ui::script::ScriptValue::Int(professions),
                    ],
                );
            }
            continue;
        }
        // The glyph watches, one per glyph field and one on the enabled mask (`0x6e58ea`, `0x6e591b`): each its events, the glyph's rows read as the update stands (`0x6daa80`, `0x6dab80`).
        if benilla_ui::frames::glyph::is_glyph_watch(index) {
            // With no rows loaded a glyph edge finds none, but the mask watch reads no row (`0x6dab80`).
            let empty = benilla_formats::GlyphCatalog::default();
            let catalog = sc.glyphs.as_deref().map_or(&empty, |g| &g.catalog);
            for (event, socket) in
                benilla_ui::frames::glyph::watcher_events(catalog, index, old, new)
            {
                sc.ui
                    .fire(event, vec![benilla_ui::script::ScriptValue::Int(socket)]);
            }
            continue;
        }
        // The watched faction's watch (`0x6cddd0`): `UPDATE_FACTION` with `"player"` (`0x6cdde1`).
        if index == benilla_protocol::field::FIELD_PLAYER_WATCHED_FACTION_INDEX {
            sc.ui.fire(
                "UPDATE_FACTION",
                vec![benilla_ui::script::ScriptValue::Str("player".into())],
            );
            continue;
        }
        // The guild id's watch on the active player: the guild change's event (`0x6e1bd9` -> `0x6df7a0`), then the guild bank's tabs clear (`0x6e1bb0`).
        if index == benilla_protocol::field::FIELD_PLAYER_GUILDID {
            if old != new {
                sc.ui.fire("TABARD_CANSAVE_CHANGED", Vec::new());
                crate::windows::guild::player_guild_signal(&mut sc.ui, guid);
                // The active player's calendar guild change, which only this watch asks for, after `PLAYER_GUILD_UPDATE` (`0x6e1bd5`, `0x6df7f1`).
                let in_guild = new != 0;
                sc.ui
                    .world(move |w| crate::windows::calendar::guild_changed(w, in_guild));
                // The active player's guild-recruitment cascade (`0x6e1beb`).
                sc.ui.world(crate::windows::chat::update_guild_status_step);
                // Then the permission asks (`0x6e1bf0`).
                let net = NetCommands(sc.net.0.clone());
                sc.ui
                    .world(move |_| crate::windows::guild::query_permissions(&net));
                // The merchant's refresh with a vendor set (`0x6e1c09`), ahead of the tabs' clear.
                sc.ui.world(crate::windows::merchant::refresh);
                crate::windows::guild_bank::guild_id_changed(&mut sc.ui);
            }
            continue;
        }
        // Our guild rank's watch (`0x6d1ae0`): the permission asks (`0x6d1af6`), then a bare
        // `PLAYER_GUILD_UPDATE` (`0x6d1b02`).
        if index == benilla_protocol::field::FIELD_PLAYER_GUILDRANK {
            if old != new {
                let net = NetCommands(sc.net.0.clone());
                sc.ui
                    .world(move |_| crate::windows::guild::query_permissions(&net));
                sc.ui.fire("PLAYER_GUILD_UPDATE", Vec::new());
            }
            continue;
        }
        // Our guild timestamp's watch (`0x6e1c60`), after our guild id's in field order.
        if index == benilla_protocol::field::FIELD_PLAYER_GUILD_TIMESTAMP {
            guild_stamp_watch(sc, guid, new);
            continue;
        }
        // Our look bytes' watches, by byte: skin (`0x6da870`), hair style (`0x6df530`), hair colour (`0x6da7f0`).
        if index == benilla_protocol::field::FIELD_PLAYER_BYTES {
            for (byte, dial) in [(0, 0), (2, 2), (3, 3)] {
                look_watch(sc, old, new, byte, dial);
            }
            continue;
        }
        // The facial hair's watch (`0x6df620`), then the bank's on the purchased-slots byte (`0x57ba60` -> `0x57b8b0`), then the rest state's on byte 3 (`0x6da630`).
        if index == benilla_protocol::field::FIELD_PLAYER_BYTES_2 {
            look_watch(sc, old, new, 0, 4);
            if (old >> 16) as u8 != (new >> 16) as u8 {
                sc.ui.fire("PLAYERBANKBAGSLOTS_CHANGED", Vec::new());
            }
            if old >> 24 != new >> 24 {
                rest_state_watch(sc, (new >> 24) as u8);
            }
            continue;
        }
        // The XP pair's watches, one per field (`0x6e5524`, `0x6e554a`), and the rested pool's
        // (`0x6e54fb`): the event with `"player"` (`0x6cddd0` -> `0x6cdde1`).
        if index == benilla_protocol::field::FIELD_PLAYER_XP
            || index == benilla_protocol::field::FIELD_PLAYER_NEXT_LEVEL_XP
        {
            sc.ui.fire(
                "PLAYER_XP_UPDATE",
                vec![benilla_ui::script::ScriptValue::Str("player".into())],
            );
            continue;
        }
        if index == benilla_protocol::field::FIELD_PLAYER_REST_STATE_EXPERIENCE {
            sc.ui.fire(
                "UPDATE_EXHAUSTION",
                vec![benilla_ui::script::ScriptValue::Str("player".into())],
            );
            continue;
        }
        if !crate::windows::arena_team::is_team_info(index) {
            crate::windows::honor::own_field_changed(index, old, new, &mut sc.ui);
            continue;
        }
        if std::mem::replace(&mut teams_done, true) {
            continue;
        }
        let Some(&e) = sc.index.0.get(&guid) else {
            continue;
        };
        let Ok(store) = sc.stores.get(e) else {
            continue;
        };
        crate::windows::arena_team::info_changed(
            &mut sc.arena_teams,
            &mut sc.roster_throttle,
            &store.0,
            &sc.net,
            &mut sc.ui,
        );
    }
}

/// The rest state's watch (`0x6da630`): `UPDATE_EXHAUSTION` (`0x6da63a`), then under state 3 the
/// state's error line (`0x6da67e`) and its tutorial (`0x6da693`).
fn rest_state_watch(sc: &mut Scene, state: u8) {
    sc.ui.fire("UPDATE_EXHAUSTION", Vec::new());
    let key = match state {
        1 => Some("ERR_EXHAUSTION_RESTED"),
        2 => Some("ERR_EXHAUSTION_NORMAL"),
        _ => None,
    };
    if let Some(key) = key {
        crate::windows::action::signals::SignalSink::line(
            &mut *sc.ui,
            benilla_ui::frames::action::errors::UiError::key(key),
        );
    }
    if let Some(id) = crate::windows::tutorial::rest_state_tutorial(state) {
        crate::windows::tutorial::queue_trigger(&mut sc.ui, id);
    }
}

/// One of our look bytes' watches: a moved byte lands on the barber body's dial and queues `BARBER_SHOP_APPEARANCE_APPLIED` (`0x52e4d0`).
fn look_watch(sc: &mut Scene, old: u32, new: u32, byte: u32, dial: usize) {
    let value = (new >> (byte * 8)) as u8;
    if (old >> (byte * 8)) as u8 == value {
        return;
    }
    sc.ui
        .world(move |world| crate::windows::barber::look_changed(world, dial, value));
    sc.signals.unique_signal("BARBER_SHOP_APPEARANCE_APPLIED");
}

/// The unit's passenger record is seated (`[unit+0xf60]`, state 3: `0x72927d`-`0x729285`).
fn unit_seated(sc: &Scene, guid: u64) -> bool {
    sc.index
        .0
        .get(&guid)
        .and_then(|&e| sc.seated.get(e).ok())
        .is_some_and(|p| p.state == crate::units::vehicle::SEATED)
}

/// Our own death fields' edges, in field order, through
/// [`crate::player::death::own_fields_changed`].
fn own_death_fields(sc: &mut Scene, guid: u64, edges: &[(u16, u32, u32)]) {
    if edges.is_empty() {
        return;
    }
    let Some(fields) = sc
        .index
        .0
        .get(&guid)
        .and_then(|&e| sc.stores.get(e).ok())
        .map(|s| s.0.clone())
    else {
        return;
    };
    let arena = sc.arena.active();
    let seated = unit_seated(sc, guid);
    let mut cx = crate::player::death::DeathCx {
        globals: &mut sc.death_globals,
        death_net: &mut sc.death_net,
        ui: &mut sc.ui,
        net: &sc.net,
        now: sc.real.elapsed_secs_f64(),
        arena,
        seated,
    };
    crate::player::death::own_fields_changed(guid, edges, &fields, &mut cx);
}

/// Merges a descriptor delta into an object's store and reports its [`FieldChanged`] edges, and
/// whether a unit's flags word moved, and for `own` (our own player) the death fields' edges.
/// An indexed entity with no store should not happen, and is seeded from the delta.
fn merge_fields(
    commands: &mut Commands,
    stores: &mut Query<&mut ObjectStore>,
    edges: &mut MessageWriter<FieldChanged>,
    entity: Entity,
    guid: u64,
    delta: ObjectFields,
    own: bool,
    seated: Option<&Query<&crate::units::vehicle::Passenger>>,
) -> Merged {
    if let Ok(mut s) = stores.get_mut(entity) {
        return merge_into(&mut s.0, edges, entity, guid, delta, own, seated);
    }
    warn!("net: values delta for {guid:#x} found no store on its entity — seeding from the delta");
    commands.entity(entity).insert(ObjectStore(delta));
    Merged::default()
}

/// [`merge_fields`] into a store in hand, a live object's or a revived one's.
fn merge_into(
    store: &mut ObjectFields,
    edges: &mut MessageWriter<FieldChanged>,
    entity: Entity,
    guid: u64,
    delta: ObjectFields,
    own: bool,
    seated: Option<&Query<&crate::units::vehicle::Passenger>>,
) -> Merged {
    use benilla_protocol::field::{
        FIELD_PLAYER_FLAGS, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH,
    };
    let mut merged = Merged::default();
    let copy = store.unit_mount_copy();
    let mut mount_zeroed = false;
    let mut loot_repicks = false;
    merged.channel = merge_store_fields(store, delta, entity, guid, |e| {
        let repicks = crate::units::creature_anim::field_repicks(&e, own);
        // The loot flag's waits for the update's health.
        if e.unit_field(benilla_protocol::field::FIELD_UNIT_FLAGS) {
            loot_repicks = repicks.always;
        } else {
            merged.repicks.stand |= repicks.stand;
            merged.repicks.always |= repicks.always;
        }
        mount_zeroed |=
            e.unit_field(benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID) && e.new == 0;
        if own
            && e.unit_field(benilla_protocol::field::FIELD_UNIT_FLAGS)
            && (e.old ^ e.new) & crate::player::UNIT_FLAG_IN_COMBAT != 0
        {
            merged.combat_moved = Some(e.new & crate::player::UNIT_FLAG_IN_COMBAT != 0);
        }
        merged.stun_moved |= own
            && e.unit_field(benilla_protocol::field::FIELD_UNIT_FLAGS)
            && (e.old ^ e.new) & crate::player::UNIT_FLAG_STUNNED != 0;
        if own && e.unit_field(benilla_protocol::field::FIELD_UNIT_FLAGS_2) {
            merged.flags2 = Some((e.old, e.new));
        }
        merged.force_moved |= e.unit_field(benilla_protocol::field::FIELD_UNIT_FLAGS_2)
            && (e.old ^ e.new) & UNIT_FLAG2_FORCE_MOVEMENT != 0;
        // The active player's flags handler: the taxi bit moved and now clear (`0x728fcd`, `0x728fe6`).
        merged.taxi_landed |= own
            && e.unit_field(benilla_protocol::field::FIELD_UNIT_FLAGS)
            && (e.old ^ e.new) & UNIT_FLAG_TAXI_FLIGHT != 0
            && e.new & UNIT_FLAG_TAXI_FLIGHT == 0;
        merged.display_moved |= own && e.unit_field(benilla_protocol::field::FIELD_UNIT_DISPLAYID);
        merged.level_moved |= own && e.unit_field(benilla_protocol::field::FIELD_UNIT_LEVEL);
        merged.inebriation_moved |= own
            && e.kind == benilla_protocol::messages::ObjectType::Player
            && ((e.index == benilla_protocol::field::FIELD_PLAYER_BYTES_3
                && (e.old ^ e.new) & 0xff00 != 0)
                || (e.index == benilla_protocol::field::FIELD_PLAYER_FAKE_INEBRIATION
                    && e.old != e.new));
        // Another unit's level handler, a type handler ahead of the field's script watch.
        if !own && e.unit_field(benilla_protocol::field::FIELD_UNIT_LEVEL) {
            merged.watches.push(FieldWatch::Level);
        }
        // The stand-state handler returns on our own unit (`0x73f46b`-`0x73f474`) and acts on a
        // change alone (`0x73f0cb`).
        if !own
            && e.unit_field(benilla_protocol::field::FIELD_UNIT_BYTES_1)
            && e.old & 0xff != STAND_STATE_DEAD
            && e.new & 0xff == STAND_STATE_DEAD
        {
            merged.watches.push(FieldWatch::StandDead);
        }
        if e.unit_field(benilla_protocol::field::FIELD_UNIT_NPC_FLAGS) {
            merged.npc_flags = Some((e.old, e.new));
        }
        use benilla_protocol::field::{
            FIELD_PLAYER_FARSIGHT, FIELD_UNIT_CHARM, FIELD_UNIT_CRITTER, FIELD_UNIT_SUMMON,
        };
        let pair = |f: u16| e.unit_field(f) || e.unit_field(f + 1);
        merged.pet_moved |= own && (pair(FIELD_UNIT_CHARM) || pair(FIELD_UNIT_SUMMON));
        if pair(FIELD_UNIT_CHARM) || pair(FIELD_UNIT_SUMMON) {
            merged.pet_edges.push((e.index, e.old, e.new));
        }
        merged.farsight_moved |= own && pair(FIELD_PLAYER_FARSIGHT);
        merged.comprehend_moved |= own
            && e.unit_field(benilla_protocol::field::FIELD_UNIT_FLAGS_2)
            && (e.old ^ e.new) & crate::windows::unit::player::UNIT_FLAG2_COMPREHEND_LANG != 0;
        if own && e.unit_field(FIELD_UNIT_CRITTER) {
            merged.critter_moved = true;
            merged.critter_old.0 = Some(e.old);
        }
        if own && e.unit_field(FIELD_UNIT_CRITTER + 1) {
            merged.critter_moved = true;
            merged.critter_old.1 = Some(e.old);
        }
        if e.unit_field(FIELD_UNIT_HEALTH) {
            merged.watches.push(FieldWatch::Health);
        }
        // The watch covers the one byte (`0x626d85`-`0x626d87`).
        if e.kind == benilla_protocol::messages::ObjectType::GameObject
            && e.index == benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1
            && (e.old ^ e.new) >> 24 != 0
        {
            merged.watches.push(FieldWatch::ObjectHealth);
        }
        if let Some(event) = pet_signal(&e) {
            merged.watches.push(event);
        }
        // The type handlers' reaction updates (the flags callback's first, `0x73c4fe`, ahead of
        // its pet arm), then the unit's own script watch on the field, linked after them
        // (`0x4d5661`, `0x4d567b`); the charmer's range runs once.
        let charmer = e.is_unit() && CHARMER_FIELDS.contains(&e.index);
        if reaction_watch(&e)
            && !(charmer
                && merged
                    .watches
                    .iter()
                    .any(|w| matches!(w, FieldWatch::Reaction(i) if CHARMER_FIELDS.contains(i))))
        {
            merged.watches.push(FieldWatch::Reaction(e.index));
        }
        if e.unit_field(benilla_protocol::field::FIELD_UNIT_FLAGS) {
            let moved = e.old ^ e.new;
            // The flags callback's changed mask, then the new word's bit (`0x73c503`, `0x73c536`).
            if moved & 0x800 != 0 {
                merged.watches.push(FieldWatch::Attack(e.new & 0x800 != 0));
            }
            // Then its tooltip update (`0x73c545`), its `UNIT_AURA` (`0x73c567`) and its unselectable break (`0x73c5b4`).
            if moved & crate::windows::tooltip::UNIT_FLAG_SKINNABLE != 0 {
                merged.watches.push(FieldWatch::Skinnable);
            }
            if moved & 0x0800_0000 != 0 {
                merged.watches.push(FieldWatch::Aura);
            }
            if moved & e.new & crate::windows::focus::UNIT_FLAG_NOT_SELECTABLE != 0 {
                merged.watches.push(FieldWatch::Unselectable);
            }
        }
        if own
            && (e.unit_field(FIELD_UNIT_HEALTH)
                || e.unit_field(FIELD_UNIT_DYNAMIC_FLAGS)
                || e.unit_field(FIELD_PLAYER_FLAGS))
        {
            merged.death.push((e.index, e.old, e.new));
        }
        // The dynamic flags watch (`0x740570`): bit 0 rising triggers Looting (`0x7405af`),
        // ahead of the same watch's death (`0x740623`).
        if e.unit_field(FIELD_UNIT_DYNAMIC_FLAGS) {
            merged.looting |= !e.old & e.new & 0x1 != 0;
            merged.flag_died |= !e.old & e.new & 0x20 != 0;
        }
        merged.health_fell |= e.unit_field(FIELD_UNIT_HEALTH) && (e.new as i32) < (e.old as i32);
        // A unit's death: health crossing zero (`0x73f3fa`) or the dead bit set (`0x740623`).
        merged.deaths += u8::from(
            (e.unit_field(FIELD_UNIT_HEALTH) && (e.old as i32) > 0 && (e.new as i32) < 1)
                || (e.unit_field(FIELD_UNIT_DYNAMIC_FLAGS) && !e.old & e.new & 0x20 != 0),
        );
        // Our PvP byte's watch (`0x728d20` -> `0x724d90`, byte `0x1d1`): moved, with `0x1` set.
        merged.pvp_byte_set |= own
            && e.unit_field(benilla_protocol::field::FIELD_UNIT_BYTES_2)
            && ((e.old ^ e.new) >> 8) & 0xff != 0
            && (e.new >> 8) & 0x1 != 0;
        // Our form byte's watch (`0x6da130`, byte `0x1d3`).
        if own
            && e.unit_field(benilla_protocol::field::FIELD_UNIT_BYTES_2)
            && (e.old ^ e.new) >> 24 != 0
        {
            merged.form = Some(((e.old >> 24) as u8, (e.new >> 24) as u8));
        }
        merged.usable_updates += usable_updates(&e, own);
        merged.override_moved |= own
            && e.unit_field(benilla_protocol::field::FIELD_PLAYER_FIELD_BYTES2)
            && (e.old ^ e.new) & 0xffff != 0;
        if own && e.unit_field(benilla_protocol::field::FIELD_PLAYER_FIELD_BYTES2) {
            merged.aura_vision |= ((e.old ^ e.new) >> 24) as u8;
        }
        merged.aura_state_moved |= e.unit_field(benilla_protocol::field::FIELD_UNIT_AURASTATE);
        // A power field moving re-seeds the predicted copy (`0x7234d0` -> `0x722c50`).
        merged.power_moved |=
            (0..7u16).any(|ty| e.unit_field(benilla_protocol::field::FIELD_UNIT_POWER1 + ty));
        merged.regen_mods_moved |= own && e.is_unit() && is_regen_mods_watch(e.index);
        if own && e.is_unit() && QUEST_LOG_FIELDS.contains(&e.index) {
            merged.quest_slots.push((e.index, e.old, e.new));
        }
        collect_item_watch(&mut merged, &e);
        merged.unit_entry |= e.is_unit() && e.index == benilla_protocol::field::FIELD_OBJECT_ENTRY;
        if own && e.unit_field(FIELD_PLAYER_FLAGS) {
            merged.pvp_flags = Some((e.old, e.new));
        }
        // Another player's guild id, rank and timestamp watches, type handlers on their fields.
        if !own && e.kind == benilla_protocol::messages::ObjectType::Player {
            if e.index == benilla_protocol::field::FIELD_PLAYER_GUILDID {
                merged.watches.push(FieldWatch::Guild);
            } else if e.index == benilla_protocol::field::FIELD_PLAYER_GUILDRANK {
                merged.watches.push(FieldWatch::GuildRank);
            } else if e.index == benilla_protocol::field::FIELD_PLAYER_GUILD_TIMESTAMP {
                merged.watches.push(FieldWatch::GuildStamp(e.new));
            }
        }
        if own
            && (crate::windows::honor::is_honor_watch(e.index)
                || crate::windows::arena_team::is_team_info(e.index)
                || e.unit_field(benilla_protocol::field::FIELD_PLAYER_BYTES)
                || e.unit_field(benilla_protocol::field::FIELD_PLAYER_BYTES_2)
                || e.unit_field(benilla_protocol::field::FIELD_PLAYER_GUILDID)
                || e.unit_field(benilla_protocol::field::FIELD_PLAYER_GUILDRANK)
                || e.unit_field(benilla_protocol::field::FIELD_PLAYER_GUILD_TIMESTAMP)
                || e.unit_field(benilla_protocol::field::FIELD_PLAYER_WATCHED_FACTION_INDEX)
                || crate::windows::title::known_titles_watch(e.index).is_some()
                || crate::windows::talent::is_character_points_watch(e.index)
                || benilla_ui::frames::glyph::is_glyph_watch(e.index)
                || is_currency_watch(e.index)
                || is_slot_watch(e.index)
                || e.unit_field(benilla_protocol::field::FIELD_PLAYER_FIELD_COINAGE)
                || is_buyback_watch(e.index)
                || is_explored_watch(e.index)
                || is_daily_quest_watch(e.index)
                || is_skill_watch(e.index)
                || damage_mods_watch(e.index).is_some()
                || rating_watch(e.index).is_some()
                || e.unit_field(benilla_protocol::field::FIELD_PLAYER_PET_SPELL_POWER)
                || visible_item_field(e.index).is_some()
                || e.unit_field(benilla_protocol::field::FIELD_PLAYER_AMMO_ID)
                || e.unit_field(benilla_protocol::field::FIELD_PLAYER_XP)
                || e.unit_field(benilla_protocol::field::FIELD_PLAYER_NEXT_LEVEL_XP)
                || e.unit_field(benilla_protocol::field::FIELD_PLAYER_REST_STATE_EXPERIENCE))
        {
            merged.watched.push((e.index, e.old, e.new));
        }
        // The dynamic flags watch's dead-bit arm (`0x7405c7`) and tapped arm (`0x74066d`).
        if e.unit_field(FIELD_UNIT_DYNAMIC_FLAGS) {
            merged.dead_bit_moved |= (e.old ^ e.new) & 0x20 != 0;
            merged.tapped_moved |= (e.old ^ e.new) & 0x4 != 0;
        }
        // The title watch, a type handler (`0x6cdd87`).
        if e.kind == benilla_protocol::messages::ObjectType::Player
            && (e.index == benilla_protocol::field::FIELD_PLAYER_CHOSEN_TITLE
                || (e.index == benilla_protocol::field::FIELD_PLAYER_BYTES_3
                    && ((e.old ^ e.new) >> 16) & 0xff != 0))
        {
            merged.watches.push(FieldWatch::NameUpdate(e.index));
        }
        let other_visible = (!own && e.kind == benilla_protocol::messages::ObjectType::Player)
            .then(|| visible_item_field(e.index))
            .flatten();
        // Another player's visible entry watch, a type handler on each entry field.
        if other_visible.is_some_and(|(_, entry)| entry) {
            merged.watches.push(FieldWatch::VisibleEntry(e.index));
        }
        // Its inventory script watch on the slot range, once on the first moved field.
        if other_visible.is_some()
            && !merged
                .watches
                .iter()
                .any(|w| matches!(w, FieldWatch::Inventory(_)))
        {
            merged.watches.push(FieldWatch::Inventory(e.index));
        }
        // Then the unit's own script watch, linked after the type handlers; a ranged watch fires once.
        if let Some((start, event)) = player_watch_event(&e)
            .filter(|_| !own)
            .or_else(|| unit_watch_event(&e))
        {
            if !merged.watch_starts.contains(&start) {
                merged.watch_starts.push(start);
                if own {
                    merged.signals.push((e.index, event));
                } else {
                    merged.watches.push(FieldWatch::Signal(e.index, event));
                }
            }
        }
        edges.write(e);
    });
    // The loot flag re-picks a living unit alone (`0x73c37c`-`0x73c380`).
    merged.repicks.always |= loot_repicks && store.unit_health().is_some_and(|h| h as i32 > 0);
    // The mount field's zero while passengers ride holds the copy (`0x74046f`).
    if mount_zeroed && seated.is_some_and(|q| q.iter().any(|p| p.vehicle == guid)) {
        store.hold_mount(copy);
    }
    merged.death.sort_by_key(|&(index, ..)| index);
    merged.watched.sort_by_key(|&(index, ..)| index);
    merged
}

/// `UNIT_NPC_FLAG_QUESTGIVER`, the bit the NPC-flag watch tests (`0x71a104`).
const NPC_FLAG_QUESTGIVER: u32 = 0x2;

/// `UNIT_NPC_FLAG_FLIGHTMASTER`, the bit the NPC-flag watch's taxi leg tests (`0x71a13b`).
const NPC_FLAG_FLIGHTMASTER: u32 = 0x2000;

/// `UNIT_NPC_FLAG_TRAINER`, the bit the NPC-flag watch's trainer leg tests (`0x71a172`).
const NPC_FLAG_TRAINER: u32 = 0x10;

/// `UNIT_NPC_FLAG_BANKER`, the bit the NPC-flag watch's bank leg tests (`0x71a1a8`).
const NPC_FLAG_BANKER: u32 = 0x20000;

/// `UNIT_NPC_FLAG_GUILD_BANKER`, the bit the NPC-flag watch's guild bank leg tests (`0x71a1eb`).
const NPC_FLAG_GUILD_BANKER: u32 = 0x80_0000;

/// A guid field's old halves, low then high, where each moved.
type GuidHalves = (Option<u32>, Option<u32>);

/// What [`merge_fields`] saw.
#[derive(Default)]
struct Merged {
    /// What of the moved fields re-picks the unit's base.
    repicks: crate::units::creature_anim::RepickBy,
    /// Our own combat flag moved, now set or clear (`0x728fa3`).
    combat_moved: Option<bool>,
    /// The unit's charm and summon halves that moved, `(field, old, new)` (`0x6d1970`).
    pet_edges: Vec<(u16, u32, u32)>,
    /// A unit's channel object or spell moved.
    channel: Option<ChannelChanged>,
    /// Our flags' taxi bit cleared: a landing.
    taxi_landed: bool,
    /// Our flags' stun bit moved (`0x728f78`).
    stun_moved: bool,
    /// Our own `UNIT_FIELD_FLAGS_2` `(old, new)` when it moved (`0x73c5d0`).
    flags2: Option<(u32, u32)>,
    /// `UNIT_FIELD_FLAGS_2`'s force-move bit moved, on any unit.
    force_moved: bool,
    /// Our own `UNIT_FIELD_DISPLAYID` moved (`0x716860`).
    display_moved: bool,
    /// Our own `UNIT_FIELD_LEVEL` moved (`0x72e40c` -> `0x6d66e0`).
    level_moved: bool,
    /// Our own `PLAYER_BYTES_3` byte 1 or `PLAYER_FAKE_INEBRIATION` moved (`0x6da6b0`).
    inebriation_moved: bool,
    /// Our own `UNIT_FIELD_CHARM` or `UNIT_FIELD_SUMMON` moved (`0x6d1970`).
    pet_moved: bool,
    /// Our own `UNIT_FIELD_FLAGS_2` comprehend bit moved (`0x73c650`).
    comprehend_moved: bool,
    /// Our own `PLAYER_FARSIGHT` moved (`0x6e4fd0`).
    farsight_moved: bool,
    /// Our own `UNIT_FIELD_CRITTER` moved.
    critter_moved: bool,
    /// Our critter guid's old halves, low then high, where they moved.
    critter_old: GuidHalves,
    /// The field watches the delta's fields run, in field order (`0x4d5620`-`0x4d56d7`).
    watches: Vec<FieldWatch>,
    /// Our own death fields' `(index, old, new)`, in field order.
    death: Vec<(u16, u32, u32)>,
    /// Our own quest-log slots' fields' `(index, old, new)`.
    quest_slots: Vec<(u16, u32, u32)>,
    /// A unit's `UNIT_NPC_FLAGS` `(old, new)` when it moved (`0x71a0b0`).
    npc_flags: Option<(u32, u32)>,
    /// An item's stack count moved (`0x707720`).
    item_stack: bool,
    /// Our override spell id moved (`0x6d1c30`).
    override_moved: bool,
    /// An item's spell charges moved (`0x707880`).
    item_charges: bool,
    /// An item's entry moved (`0x707960`), from this old entry.
    item_entry: Option<u32>,
    /// An item's enchant fields moved (`0x707f50`).
    item_enchants: bool,
    /// A container's own slots whose fields moved, each once in field order (`0x5d9600`).
    /// Each moved bag slot with its guid halves' old values, low then high, where they moved.
    bag_slots: Vec<(u8, GuidHalves)>,
    /// A unit's entry moved (`0x72ceb0`).
    unit_entry: bool,
    /// Our own `PLAYER_FLAGS` `(old, new)` when it moved.
    pvp_flags: Option<(u32, u32)>,
    /// Our own bank, honor and arena-team watches' `(index, old, new)`, in field order.
    watched: Vec<(u16, u32, u32)>,
    /// How many deaths the update ran (`0x729220`): one per watch that saw it, health and the dead
    /// bit each.
    deaths: u8,
    /// The unit's health fell (`0x73f3ac`): its plate's damage feedback, ahead of the death.
    health_fell: bool,
    /// A unit's `UNIT_DYNAMIC_FLAGS` bit 0 rose: the Looting tutorial (`0x7405af`).
    looting: bool,
    /// A unit's `UNIT_DYNAMIC_FLAGS` dead bit rose: the last of [`Merged::deaths`] (`0x740623`).
    flag_died: bool,
    /// Our own PvP byte (`UNIT_FIELD_BYTES_2` byte 1) moved with its `0x1` bit set (`0x724dcd`).
    pvp_byte_set: bool,
    /// Our own shapeshift form byte, when it moved.
    form: Option<(u8, u8)>,
    /// Our own unit watches' events, by field (`0x60c240`).
    signals: Vec<(u16, &'static str)>,
    /// The first field of each script watch that fired, so a ranged watch fires once.
    watch_starts: Vec<u16>,
    /// A unit's `UNIT_DYNAMIC_FLAGS` dead bit moved (`0x7405c7`).
    dead_bit_moved: bool,
    /// A unit's `UNIT_DYNAMIC_FLAGS` tapped bit moved (`0x74066d`).
    tapped_moved: bool,
    /// An item's `ITEM_FIELD_FLAGS` `(old, new)` when it moved (`0x707a30`).
    item_flags: Option<(u32, u32)>,
    /// An item's durability moved (`0x707ae0`).
    item_durability: bool,
    /// Our own power regen modifiers moved (`0x6e57f0`).
    regen_mods_moved: bool,
    /// How many usable updates our own fields' watches run ([`usable_updates`]).
    usable_updates: u8,
    /// A unit's `UNIT_FIELD_AURASTATE` moved (`0x716810`).
    aura_state_moved: bool,
    /// A unit's `UNIT_FIELD_POWER1..7` moved.
    power_moved: bool,
    /// The bits of our own aura vision byte (`PLAYER_FIELD_BYTES2` byte 3) that moved.
    aura_vision: u8,
}

impl Merged {
    /// Keeps the type handlers alone, for an object its update revived: a park freed the object's own
    /// handlers (`0x4d6fcb`), a unit's come back at the update's end (`0x740329`), and until then its
    /// base plays nothing (`0x7385dd`, `0x744dc0`, `0x743ffa`).
    fn keep_type_handlers(&mut self) {
        self.watches.retain(|w| match w {
            FieldWatch::Health | FieldWatch::ObjectHealth | FieldWatch::Inventory(_) => false,
            FieldWatch::Signal(index, _) => *index == benilla_protocol::field::FIELD_PLAYER_FLAGS,
            _ => true,
        });
        self.bag_slots.clear();
        self.repicks = Default::default();
    }
}

/// The form watch's tracking leg (`0x6da130`): with nothing tracked, the first known tracking spell
/// usable in `form` (bit `form - 1` of its `Stances`, `0x7fe850`) is cast.
fn track_in_form(world: &mut World, form: u8) {
    let bit = u64::from(form) - 1;
    let allowed: std::collections::HashSet<u32> = {
        let (Some(spells), Some(book)) = (
            world.get_resource::<crate::windows::action::Spells>(),
            world.get_resource::<crate::windows::spellbook::SpellBook>(),
        ) else {
            return;
        };
        book.live
            .tracking
            .iter()
            .map(|t| t.spell_id)
            .filter(|&id| {
                spells.catalog.get(id).is_some_and(|d| {
                    let mask = u64::from(d.stances) | (u64::from(d.stances_high) << 32);
                    bit < 64 && mask & (1 << bit) != 0
                })
            })
            .collect()
    };
    crate::ui_host::script::live::with_live_world(world, |script| {
        script.track_in_form(|id| allowed.contains(&id));
    });
}

/// The usable updates (`0x53cf10`) a field change on our own player runs: health (`0x73f44e`), the flags' combat/control/disarm bits (`0x728f9e`, `0x728fab`, `0x73c4ea`, never the preparation bit `0x800d73` that only the aura packet repaints at `0x72fbfb`), flags 2's disarm bits (`0x73c756`, `0x73c7e3`), stealth (`0x73c8a4`), player flags `0x1800000` (`0x6e1217`), override spells (`0x6d1c53`) and the no-reagent-cost words (`0x6cde10`).
fn usable_updates(e: &FieldChanged, own: bool) -> u8 {
    use benilla_protocol::field::{
        FIELD_PLAYER_FIELD_BYTES2, FIELD_PLAYER_FLAGS, FIELD_PLAYER_NO_REAGENT_COST_1,
        FIELD_PLAYER_NO_REAGENT_COST_3, FIELD_UNIT_BYTES_1, FIELD_UNIT_FLAGS, FIELD_UNIT_FLAGS_2,
        FIELD_UNIT_HEALTH,
    };
    if !own {
        return 0;
    }
    let changed = e.old ^ e.new;
    let bit = |mask: u32| u8::from(changed & mask != 0);
    if e.unit_field(FIELD_UNIT_HEALTH) {
        1
    } else if e.unit_field(FIELD_UNIT_FLAGS) {
        bit(0x01C2_0000) + bit(0x0008_0000) + bit(0x0020_0000)
    } else if e.unit_field(FIELD_UNIT_FLAGS_2) {
        bit(0x80) + bit(0x400)
    } else if e.unit_field(FIELD_UNIT_BYTES_1) {
        bit(0x2 << 16)
    } else if e.unit_field(FIELD_PLAYER_FLAGS) {
        bit(0x0180_0000)
    } else if e.unit_field(FIELD_PLAYER_FIELD_BYTES2) {
        bit(0xffff)
    } else if (FIELD_PLAYER_NO_REAGENT_COST_1..=FIELD_PLAYER_NO_REAGENT_COST_3).contains(&e.index)
        && e.is_unit()
    {
        1
    } else {
        0
    }
}

/// An item's entry moved (`0x707960`), on an item we own (`0x70799f`-`0x7079a5`): the old record dropped (`0x7079bb`), the new one asked with the record callback, run now when cached (`0x707a07`), then `QUEST_LOG_UPDATE` (`0x707a14`).
fn item_entry_watch(sc: &mut Scene, guid: u64, old: u32) {
    let Some(item) = sc.index.0.get(&guid).and_then(|&e| sc.stores.get(e).ok()) else {
        return;
    };
    if sc.self_guid.0.is_none() || item.0.item_owner() != sc.self_guid.0 {
        return;
    }
    let entry = item.0.object_entry().unwrap_or(0);
    // The bar's item update for the old entry (`0x7079ad`), before its record is dropped.
    sc.ui
        .world(move |world| crate::windows::action::slots::update_item(world, old));
    sc.items.evict_template(old);
    if sc.items.template(entry, guid, &sc.net).is_some() {
        sc.ui
            .world(move |world| crate::windows::items::watch::entry_record(world, guid));
    } else {
        sc.record_waits
            .wait(entry, crate::items::RecordWait::Entry(guid), false);
    }
    sc.signals.unique_signal("QUEST_LOG_UPDATE");
}

/// An item's stack count past its create, on the quest log: its test of the logged quests' required items (`0x707820` -> `0x5e1250`), then the currency leg.
fn item_quest_watch(sc: &mut Scene, guid: u64) {
    let Some(item) = sc.index.0.get(&guid).and_then(|&e| sc.stores.get(e).ok()) else {
        return;
    };
    // The stack-count watch runs only on an item we own (`0x707757`).
    if sc.self_guid.0.is_none() || item.0.item_owner() != sc.self_guid.0 {
        return;
    }
    let me = sc
        .self_guid
        .0
        .and_then(|g| sc.index.0.get(&g))
        .and_then(|&e| sc.stores.get(e).ok());
    // The quest legs read the log's templates; the currency leg below does not (`0x70782c`).
    if let (Some(rows), Some(log)) = (sc.quest_rows.as_deref(), sc.quest_log.as_deref()) {
        crate::windows::quest_log::rows::item_moved(
            item.0.object_entry().unwrap_or(0),
            me.is_some(),
            log,
            rows,
            &sc.net,
            &mut sc.signals,
        );
    }
    // The currency leg past the quest log's (`0x70782c`).
    let class = item
        .0
        .object_entry()
        .and_then(|e| sc.items.template_cached(e))
        .map(|r| r.class);
    if crate::windows::currency::item_count_fires(item.0.item_owner(), sc.self_guid.0, class) {
        crate::windows::currency::display_update(&mut sc.ui);
    }
}

/// An item's post-init (`0x70af00`): its record asked for, and with it cached the post-init with the record runs now (`0x70af37`), else when the answer lands (`0x70ae90`).
fn item_post_init(sc: &mut Scene, guid: u64, (entry, owner): (u32, Option<u64>)) {
    if entry == 0 {
        return;
    }
    if sc.items.template(entry, guid, &sc.net).is_some() {
        item_record_watch(sc, guid, (entry, owner));
    } else {
        sc.record_waits
            .wait(entry, crate::items::RecordWait::PostInit(guid), false);
    }
}

/// The post-init with the record (`0x70aa40`): in the world (`0x70ad08`) on an item we own (`0x70ad20`-`0x70ad2f`), its unlock (`0x70ad8d`, `0x70ad9e`), the stack watch's walk (`0x70adfc` -> `0x5e1250`), its container's `BAG_UPDATE` (`0x70ae0b`) and the refund ask; then any item's `UNIT_INVENTORY_CHANGED` (`0x70ae6b`).
fn item_record_watch(sc: &mut Scene, item: u64, (entry, owner): (u32, Option<u64>)) {
    let me = sc.self_guid.0.filter(|g| sc.index.0.contains_key(g));
    if me.is_none() {
        return;
    }
    if owner == me {
        owned_item_record_watch(sc, item, entry);
    }
    // Then, ours or not, `UNIT_INVENTORY_CHANGED` to every token naming the owner (`0x70ad27` -> `0x70ae51`-`0x70ae6b` -> `0x60bf10`).
    if let Some(owner) = owner {
        sc.ui.write(move |script| {
            script.fire_unit_event(owner, "UNIT_INVENTORY_CHANGED", Vec::new())
        });
    }
}

/// The post-init's legs on an item we own (`0x70ad35`-`0x70ae4c`).
fn owned_item_record_watch(sc: &mut Scene, item: u64, entry: u32) {
    sc.ui
        .world(move |world| crate::windows::items::watch::post_init_unlock(world, item));
    item_log_walk(sc, entry, true);
    sc.ui
        .world(move |world| crate::windows::items::watch::item_updated(world, item));
    // A refundable purchase without a record or a pending ask asks it (`0x70ae13`-`0x70ae34`).
    if crate::windows::socket::refundable(&sc.items, entry) {
        if let Some(refunds) = sc.refunds.as_deref_mut() {
            refunds.ask(item, &sc.net);
        }
    }
}

/// An item's disable on a destroy or out-of-range (`0x70afc0`): on an item we own (`0x70b0b5`-`0x70b0be`), the stack watch's walk (`0x70b0eb` -> `0x5e1250`), then the character page's refresh (`0x70b0fa`).
fn item_disable_watch(sc: &mut Scene, guid: u64) {
    if !guid::is_item(guid) {
        return;
    }
    let Some(item) = sc.index.0.get(&guid).and_then(|&e| sc.stores.get(e).ok()) else {
        return;
    };
    let (entry, owner) = (item.0.object_entry().unwrap_or(0), item.0.item_owner());
    if owner.is_none() || owner != sc.self_guid.0 {
        return;
    }
    // The trade-skill list's refresh in place (`0x70b0c4`), then the bar's item update (`0x70b0d0`) before the walk.
    sc.ui.world(crate::windows::tradeskill::refresh_in_place);
    sc.ui
        .world(move |world| crate::windows::action::slots::update_item(world, entry));
    let me = sc.self_guid.0.is_some_and(|g| sc.index.0.contains_key(&g));
    item_log_walk(sc, entry, me);
    // The character page's refresh (`0x70b0fa`).
    sc.ui
        .world(move |world| crate::windows::items::watch::disabled(world, guid, entry));
}

/// The stack watch's walk over the logged quests for `entry`
/// ([`crate::windows::quest_log::rows::item_moved`]).
fn item_log_walk(sc: &mut Scene, entry: u32, me: bool) {
    let (Some(log), Some(rows)) = (sc.quest_log.as_deref(), sc.quest_rows.as_deref()) else {
        return;
    };
    crate::windows::quest_log::rows::item_moved(entry, me, log, rows, &sc.net, &mut sc.signals);
}

/// The slots `fields` moved, in slot order, each slot's `(quest id, state)` before and after.
fn quest_slot_edges(
    fields: &[(u16, u32, u32)],
    store: &benilla_protocol::ObjectFields,
) -> Vec<crate::windows::quest_log::rows::SlotEdge> {
    use benilla_protocol::messages::QUEST_LOG_SLOT_FIELDS;
    let base = benilla_protocol::field::FIELD_PLAYER_QUEST_LOG_1_1;
    let mut slots: Vec<u8> = fields
        .iter()
        .map(|&(index, ..)| ((index - base) / QUEST_LOG_SLOT_FIELDS) as u8)
        .collect();
    slots.sort_unstable();
    slots.dedup();
    slots
        .into_iter()
        .map(|slot| {
            let at = base + u16::from(slot) * QUEST_LOG_SLOT_FIELDS;
            let now = store.player_quest_log(slot);
            let now_id = now.map_or(0, |s| s.quest_id);
            let now_state = now.map_or(0, |s| u32::from(s.state));
            let old = |index: u16, now: u32| {
                fields
                    .iter()
                    .find(|&&(i, ..)| i == index)
                    .map_or(now, |&(_, old, _)| old)
            };
            crate::windows::quest_log::rows::SlotEdge {
                was: (old(at, now_id), old(at + 1, now_state) as u8),
                now: (now_id, now_state as u8),
            }
        })
        .collect()
}

/// Every quest-log slot's fields: the slot watch's range (`0x6e52c5`-`0x6e52fb`).
const QUEST_LOG_FIELDS: std::ops::Range<u16> = benilla_protocol::field::FIELD_PLAYER_QUEST_LOG_1_1
    ..benilla_protocol::field::FIELD_PLAYER_QUEST_LOG_1_1
        + benilla_protocol::messages::PLAYER_QUEST_LOG_SLOTS as u16
            * benilla_protocol::messages::QUEST_LOG_SLOT_FIELDS;

/// Writes one slot of a mover's [`UnitSpeeds`]; `false` when there is none (an untracked guid,
/// or a create with no movement block). vmangos sends a self create and a speed change back to
/// back (`HandleMoveWorldportAckOpcode`), and wire order holds as each handler applies in turn.
fn set_speed(
    guid: u64,
    kind: SpeedKind,
    speed: f32,
    index: &GuidIndex,
    speeds: &mut Query<&mut UnitSpeeds>,
) -> bool {
    let Some(mut s) = index.0.get(&guid).and_then(|&e| speeds.get_mut(e).ok()) else {
        return false;
    };
    put_speed(&mut s.0, kind, speed);
    true
}

/// One slot of a speed set.
pub(in crate::net) fn put_speed(s: &mut MoveSpeeds, kind: SpeedKind, speed: f32) {
    match kind {
        // `0x98a550` (forced `0x6edd10`, relayed `0x6eddc0`)
        SpeedKind::Walk => s.walk = speed,
        // `0x98a0b0` (forced `0x6edb30`, relayed `0x6edbe0`)
        SpeedKind::Run => s.run = speed,
        // `0x98a300` (forced `0x6edc20`, relayed `0x6edcd0`)
        SpeedKind::RunBack => s.run_back = speed,
        // `0x98a7a0` (forced `0x6ede00`, relayed `0x6edeb0`)
        SpeedKind::Swim => s.swim = speed,
        // `0x98a9f0` (forced `0x6edef0`, relayed `0x6edfa0`)
        SpeedKind::SwimBack => s.swim_back = speed,
        // `0x989c50` (forced `0x6ee1c0`, relayed `0x6ee270`)
        SpeedKind::TurnRate => s.turn_rate = speed,
        // `0x98ac40` (forced `0x6edfe0`, relayed `0x6ee090`)
        SpeedKind::Flight => s.flight = speed,
        // `0x98ae90` (forced `0x6ee0d0`, relayed `0x6ee180`)
        SpeedKind::FlightBack => s.flight_back = speed,
        // `0x989e80` (forced `0x6ee2b0`, relayed `0x6ee360`)
        SpeedKind::PitchRate => s.pitch_rate = speed,
    }
}

/// Hands a move speed to its relay, just queued ahead of it; `false` with none queued, which
/// leaves the speed to be written at receipt.
fn queue_speed(
    guid: u64,
    kind: SpeedKind,
    speed: f32,
    index: &GuidIndex,
    remote: &mut Query<&mut RemoteMotion>,
) -> bool {
    let Some(mut rm) = index.0.get(&guid).and_then(|&e| remote.get_mut(e).ok()) else {
        return false;
    };
    let verb = benilla_protocol::RelayVerb::Value(Some(kind));
    let queued = rm.pending.back_mut().map(|p| &mut p.mv);
    let Some(mv) = queued.filter(|mv| mv.verb == verb && mv.speed.is_none()) else {
        return false;
    };
    mv.speed = Some(speed);
    true
}

/// `SMSG_FORCE_*_SPEED_CHANGE`: applied to the unit's speeds (`0x741b00` resolves any unit) and
/// forwarded to the controller, which acks the one it moves: our own body or a possessed unit.
fn force_speed_change(
    guid: u64,
    kind: SpeedKind,
    counter: u32,
    speed: f32,
    index: &GuidIndex,
    speeds: &mut Query<&mut UnitSpeeds>,
    self_guid: &SelfGuid,
    speed_changes: &mut MessageWriter<SpeedChangeMessage>,
    arrival: u64,
    commands: &mut Commands,
) {
    let applied = set_speed(guid, kind, speed, index, speeds);
    if self_guid.0 == Some(guid) {
        info!("net: force {kind:?} speed change -> {speed} yd/s (counter {counter})");
        // Should be unreachable; the ack still goes, so it warns.
        if !applied {
            warn!(
                "net: force {kind:?} speed change for OUR mover {guid:#x} landed nowhere \
                 (no live speed set) — we still ack, so the server and we now disagree"
            );
        }
    } else {
        debug!("net: force {kind:?} speed change for {guid:#x} -> {speed} — applied {applied}");
    }
    speed_changes.write(SpeedChangeMessage {
        guid,
        kind,
        counter,
        speed,
        arrival,
    });
    // Queued on its unit in this step (`0x6edb30`).
    commands.queue(crate::player::receive_server_moves);
}

/// The SPLINE_SET and MOVE_SET families: an observed unit's speed, no ack. MOVE_SET's pose
/// arrives as its own `UnitMove`.
fn speed_changed(
    guid: u64,
    kind: SpeedKind,
    speed: f32,
    index: &GuidIndex,
    speeds: &mut Query<&mut UnitSpeeds>,
) {
    if !set_speed(guid, kind, speed, index, speeds) {
        // A speed broadcast can outrun the create block, which carries the same set.
        debug!("net: {kind:?} speed change for untracked mover {guid:#x} — nothing to write");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A change of the `PLAYER_NO_REAGENT_COST` words (`0x6cde10`) repaints the action bar; the preparation bit (`0x800d73`) is not in the own-flags watch's masks (`0x728f96`, `0x728fa3`, `0x73c4ea`) — its aura packet repaints (`0x72fbfb`) — and other bits do not.
    #[test]
    fn the_usable_updates_cover_the_no_reagent_words_not_the_preparation_flag() {
        use benilla_protocol::field::{FIELD_PLAYER_NO_REAGENT_COST_1, FIELD_UNIT_FLAGS};
        use benilla_protocol::messages::ObjectType;
        let changed = |index: u16, old: u32, new: u32| FieldChanged {
            entity: Entity::PLACEHOLDER,
            guid: 7,
            kind: ObjectType::Player,
            index,
            old,
            new,
        };
        for word in 0..3 {
            assert_eq!(
                usable_updates(&changed(FIELD_PLAYER_NO_REAGENT_COST_1 + word, 0, 1), true),
                1,
                "no-reagent word {word}"
            );
        }
        assert_eq!(
            usable_updates(&changed(FIELD_UNIT_FLAGS, 0, 0x20), true),
            0,
            "the preparation bit repaints through its aura's packet, not the flags watch"
        );
        assert_eq!(
            usable_updates(&changed(FIELD_UNIT_FLAGS, 0, 0x40), true),
            0,
            "an unrelated flag bit repaints nothing"
        );
        assert_eq!(
            usable_updates(&changed(FIELD_PLAYER_NO_REAGENT_COST_1, 0, 1), false),
            0,
            "another player's words repaint nothing"
        );
    }

    /// Our own unit is the one we drive before its body is embodied, as 12340's create init makes
    /// it the mover at once (`0x717c50`); once a body is embodied, only that one is.
    #[test]
    fn our_unit_drives_before_anything_is_embodied() {
        assert!(drives(false, true, true), "ours, nothing embodied yet");
        assert!(
            !drives(false, true, false),
            "ours while another unit is the mover"
        );
        assert!(!drives(false, false, true), "another unit before the seat");
        assert!(drives(true, false, false), "the embodied unit");
    }

    /// The teardown is the disable: it releases the object's effect list (`0x7355a7`).
    #[test]
    fn a_teardown_releases_the_effect_list() {
        use crate::units::creature_anim::{EffectListClear, UnitEffectClear};
        let mut world = World::new();
        world.init_resource::<bevy::ecs::message::Messages<UnitEffectClear>>();
        let e = world.spawn(Guid(7)).id();
        tear_down(world.entity_mut(e));
        let sent: Vec<UnitEffectClear> = world
            .resource_mut::<bevy::ecs::message::Messages<UnitEffectClear>>()
            .drain()
            .collect();
        assert_eq!(
            sent,
            vec![UnitEffectClear {
                entity: e,
                mode: EffectListClear::Release,
            }]
        );
    }

    /// `0x1EB` for an unheld item waits on the active player and replays at its create; `0x1EA`
    /// for one is dropped; the destroy takes the cells.
    #[test]
    fn item_countdowns_live_on_the_item_and_a_queued_enchant_waits_for_it() {
        use crate::items::Countdowns;
        const ME: u64 = 0x0000_0000_0000_0007;
        const SWORD: u64 = 0x4000_0000_0000_0042;
        const STONE: u64 = 0x4000_0000_0000_0043;
        let mut app = crate::game_plugins::schedule_tests::headless_client();
        let world = app.world_mut();
        let create = |guid| SessionEvent::ItemCreate {
            guid,
            container: false,
            fields: ObjectFields::from_pairs(&[(benilla_protocol::field::FIELD_OBJECT_ENTRY, 117)]),
        };
        let cells = |world: &World, guid: u64| -> Option<Countdowns> {
            let e = *world.resource::<GuidIndex>().0.get(&guid)?;
            world.get::<Countdowns>(e).cloned()
        };

        // No active player: the enchant update has nowhere to wait.
        super::super::handlers::dispatch(
            world,
            vec![
                SessionEvent::ItemEnchantTime {
                    item_guid: STONE,
                    slot: 1,
                    seconds: 60,
                },
                create(STONE),
            ],
        );
        assert_eq!(
            cells(world, STONE),
            Some(Countdowns::default()),
            "dropped, not queued"
        );

        // With the active player resolving, the enchant waits for the item; the lifetime does not.
        let me = world.spawn_empty().id();
        world.resource_mut::<GuidIndex>().0.insert(ME, me);
        world.resource_mut::<SelfGuid>().0 = Some(ME);
        super::super::handlers::dispatch(
            world,
            vec![
                SessionEvent::ItemEnchantTime {
                    item_guid: SWORD,
                    slot: 1,
                    seconds: 90,
                },
                SessionEvent::ItemTime {
                    item_guid: SWORD,
                    seconds: 600,
                },
            ],
        );
        assert_eq!(cells(world, SWORD), None, "nothing held yet");
        super::super::handlers::dispatch(world, vec![create(SWORD)]);
        let c = cells(world, SWORD).expect("the create spawned the item with its cells");
        assert!(
            c.enchant_remaining_ms(1)
                .is_some_and(|ms| (89_000..=90_000).contains(&ms)),
            "the queued enchant replayed as of the create"
        );
        assert_eq!(
            c.lifetime_remaining_ms(),
            None,
            "`0x1EA` for an unheld item has no queue"
        );

        // Held now: both arms write the cells directly; a slot past the array writes nothing.
        super::super::handlers::dispatch(
            world,
            vec![
                SessionEvent::ItemTime {
                    item_guid: SWORD,
                    seconds: 600,
                },
                SessionEvent::ItemEnchantTime {
                    item_guid: SWORD,
                    slot: 9,
                    seconds: 30,
                },
            ],
        );
        let c = cells(world, SWORD).unwrap();
        assert!(c.lifetime_remaining_ms().is_some());
        assert!(c.enchant_remaining_ms(1).is_some());

        // The destroy takes the object and its cells with it.
        let e = world.resource::<GuidIndex>().0[&SWORD];
        super::super::handlers::dispatch(world, vec![SessionEvent::ObjectDestroyed(SWORD)]);
        assert!(!world.resource::<GuidIndex>().0.contains_key(&SWORD));
        assert!(world.get_entity(e).is_err(), "the cells died with the item");
    }

    /// The observer movement-mode family, on a bare `World` with one indexed unit.
    mod spline_modes {
        use super::*;
        use benilla_protocol::SplineMode;
        use bevy::ecs::system::RunSystemOnce;

        const MOB: u64 = 0x0000_0000_0000_00F0;

        /// A world holding one indexed unit, optionally already dead-reckoning as a relayed player.
        fn world_with_unit(remote: Option<RemoteMotion>) -> (World, Entity) {
            let mut w = World::new();
            let mut e = w.spawn_empty();
            if let Some(rm) = remote {
                e.insert(rm);
            }
            let entity = e.id();
            let mut index = GuidIndex::default();
            index.0.insert(MOB, entity);
            w.insert_resource(index);
            (w, entity)
        }

        fn remote_walking_forward() -> RemoteMotion {
            RemoteMotion {
                wow_pos: [0.0; 3],
                pending: std::collections::VecDeque::new(),
                orientation: 0.0,
                flags: crate::units::creature_anim::move_flags::FORWARD,
                pitch: 0.0,
                speed: 7.0,
                base_speed: None,
                vertical_velocity: 0.0,
                air: None,
                jump_xy_vel: [0.0; 2],
                fall_start_z: None,
                fall: None,
                relay: Default::default(),
                last_apply_ms: 0.0,
                last_apply_pos: [0.0; 3],
            }
        }

        /// Runs one grant and flushes its commands.
        fn grant(w: &mut World, mode: SplineMode, apply: bool) {
            w.run_system_once(
                move |mut commands: Commands,
                      index: Res<GuidIndex>,
                      mut modes: Query<&mut UnitMoveModes>,
                      mut remote: Query<&mut RemoteMotion>| {
                    spline_move_mode(
                        MOB,
                        mode,
                        apply,
                        &mut commands,
                        &index,
                        &mut modes,
                        &mut remote,
                    );
                },
            )
            .unwrap();
        }

        /// `SET_FLYING` takes only on a unit that may fly (`0x989890`), ending its fall;
        /// `UNSET_FLYING` drops flight and pitch whatever it held; gravity off stops a fall.
        #[test]
        fn flight_needs_can_fly_and_gravity_off_stops_the_fall() {
            use crate::units::creature_anim::move_flags as f;
            let falling = RemoteMotion {
                flags: f::FALLING | f::FORWARD,
                vertical_velocity: -5.0,
                air: None,
                ..remote_walking_forward()
            };
            let (mut w, e) = world_with_unit(Some(falling.clone()));
            grant(&mut w, SplineMode::Flying, true);
            let rm = w.entity(e).get::<RemoteMotion>().unwrap();
            assert!(!rm.flags.intersects(f::FLYING), "no CAN_FLY, no flight");

            let (mut w, e) = world_with_unit(Some(RemoteMotion {
                flags: falling.flags | f::CAN_FLY,
                ..falling.clone()
            }));
            grant(&mut w, SplineMode::Flying, true);
            let rm = w.entity(e).get::<RemoteMotion>().unwrap();
            assert_eq!(
                rm.flags & (f::FLYING | f::FALLING),
                f::FLYING,
                "flying, not falling"
            );
            assert_eq!(rm.vertical_velocity, 0.0);
            w.entity_mut(e).get_mut::<RemoteMotion>().unwrap().flags |= f::PITCH_UP | f::ASCENDING;
            grant(&mut w, SplineMode::Flying, false);
            let rm = w.entity(e).get::<RemoteMotion>().unwrap();
            assert!(!rm.flags.intersects(f::FLYING | f::ASCENDING | f::PITCH_UP));
            assert!(rm.flags.intersects(f::CAN_FLY), "it may still fly");

            let (mut w, e) = world_with_unit(Some(falling));
            grant(&mut w, SplineMode::DisableGravity, true);
            let rm = w.entity(e).get::<RemoteMotion>().unwrap();
            assert!(!rm.flags.intersects(f::FALLING), "the fall stops");
            assert_eq!(rm.vertical_velocity, 0.0);
            assert!(
                w.entity(e)
                    .get::<UnitMoveModes>()
                    .unwrap()
                    .0
                    .intersects(f::DISABLE_GRAVITY),
                "and the unit keeps gravity off"
            );
        }

        /// With no relay state flight writes the kept word, under the `CAN_FLY` gate (`0x989890`).
        #[test]
        fn flight_without_relay_state_writes_the_kept_word() {
            use crate::units::creature_anim::move_flags as f;
            let (mut w, e) = world_with_unit(None);
            grant(&mut w, SplineMode::Flying, true);
            let word = w.entity(e).get::<UnitMoveModes>().unwrap().0;
            assert!(!word.intersects(f::FLYING), "no CAN_FLY, no flight");

            w.entity_mut(e)
                .insert(UnitMoveModes(f::CAN_FLY | f::FALLING));
            grant(&mut w, SplineMode::Flying, true);
            let word = w.entity(e).get::<UnitMoveModes>().unwrap().0;
            assert_eq!(word, f::CAN_FLY | f::FLYING, "flying, not falling");
            grant(&mut w, SplineMode::Flying, false);
            let word = w.entity(e).get::<UnitMoveModes>().unwrap().0;
            assert_eq!(word, f::CAN_FLY, "it may still fly");
        }

        /// A path keeps the standing word; the relay that seeds again takes it back.
        #[test]
        fn a_path_keeps_the_word_and_the_next_relay_takes_it_back() {
            use crate::units::creature_anim::move_flags as f;
            let hovering = RemoteMotion {
                flags: f::FLYING | f::CAN_FLY | f::FORWARD | f::ASCENDING,
                ..remote_walking_forward()
            };
            let (mut w, e) = world_with_unit(Some(hovering));
            w.entity_mut(e).insert(UnitMoveModes(f::WATERWALKING));
            w.run_system_once(
                move |mut commands: Commands,
                      remote: Query<&mut RemoteMotion>,
                      mut modes: Query<&mut UnitMoveModes>| {
                    path_keeps_word(e, &remote, &mut modes, &mut commands);
                },
            )
            .unwrap();
            assert_eq!(
                w.entity(e).get::<UnitMoveModes>().unwrap().0,
                f::WATERWALKING | f::FLYING | f::CAN_FLY,
                "the flight outlives the path; the motion does not"
            );

            let take = move |w: &mut World| {
                w.run_system_once(
                    move |remote: Query<&mut RemoteMotion>,
                          mut modes: Query<&mut UnitMoveModes>| {
                        relay_takes_word(e, &remote, &mut modes);
                    },
                )
                .unwrap();
            };
            take(&mut w);
            assert_eq!(
                w.entity(e).get::<UnitMoveModes>().unwrap().0,
                f::WATERWALKING | f::FLYING | f::CAN_FLY,
                "a unit still dead-reckoning is not re-seeded"
            );
            w.entity_mut(e).remove::<RemoteMotion>();
            take(&mut w);
            assert_eq!(
                w.entity(e).get::<UnitMoveModes>().unwrap().0,
                MoveFlags::empty(),
                "the seeding relay's word is the whole word"
            );
        }

        /// A block replaces a unit's kept word with its standing bits (`0x6f1520`), a creature's
        /// as a player's.
        #[test]
        fn a_block_seeds_a_units_word_and_drops_its_motion() {
            use crate::units::creature_anim::move_flags as f;
            let mover = MoverState {
                flags: f::FLYING | f::CAN_FLY | f::FORWARD | f::FALLING,
                pitch: 0.0,
                flags2: 0,
            };
            let mut w = World::new();
            let player = w.spawn(UnitMoveModes(f::ROOT)).id();
            let mob = w.spawn_empty().id();
            w.run_system_once(move |mut commands: Commands| {
                seed_unit_word(player, mover, None, &mut commands);
                seed_unit_word(mob, mover, None, &mut commands);
            })
            .unwrap();
            for e in [player, mob] {
                assert_eq!(
                    w.entity(e).get::<UnitMoveModes>().unwrap().0,
                    f::FLYING | f::CAN_FLY
                );
            }
        }

        /// A gravity-off creature streamed in reaches the selector with its word, the bits its
        /// Hover idle reads (`0x71c6c0`).
        #[test]
        fn a_gravity_off_creature_block_reaches_the_selector() {
            use crate::units::creature_anim::move_flags as f;
            let mover = MoverState {
                flags: f::DISABLE_GRAVITY | f::CAN_FLY | f::FORWARD,
                pitch: 0.0,
                flags2: 0,
            };
            let mut w = World::new();
            let mob = w.spawn_empty().id();
            w.run_system_once(move |mut commands: Commands| {
                seed_unit_word(mob, mover, None, &mut commands);
            })
            .unwrap();
            let modes = w.entity(mob).get::<UnitMoveModes>().copied();
            let mv = crate::units::creature_anim::select::unify(
                None,
                None,
                None,
                None,
                false,
                modes.as_ref(),
            );
            assert_eq!(mv.flags, f::DISABLE_GRAVITY | f::CAN_FLY);
        }

        /// A create's anim tier decides `HOVER` (`0x73fcc0`): tier 2 sets it, any other tier
        /// clears the block's bit, and a movement block alone keeps the block's bit.
        #[test]
        fn a_creates_hover_tier_sets_the_hover_bit() {
            use crate::units::creature_anim::move_flags as f;
            let word = |flags: f::MoveFlags, tier: Option<u8>| {
                let mover = MoverState {
                    flags,
                    pitch: 0.0,
                    flags2: 0,
                };
                let mut w = World::new();
                let mob = w.spawn_empty().id();
                w.run_system_once(move |mut commands: Commands| {
                    seed_unit_word(mob, mover, tier, &mut commands);
                })
                .unwrap();
                w.entity(mob).get::<UnitMoveModes>().copied().unwrap()
            };
            assert!(
                word(f::MoveFlags::empty(), Some(2)).0.intersects(f::HOVER),
                "tier 2 hovers"
            );
            assert!(
                !word(f::HOVER, Some(0)).0.intersects(f::HOVER),
                "tier 0 clears the block's bit"
            );
            assert!(
                !word(f::HOVER, Some(3)).0.intersects(f::HOVER),
                "the fly tier does not hover"
            );
            assert!(
                word(f::HOVER, None).0.intersects(f::HOVER),
                "a movement block keeps its bit"
            );
            assert!(!word(f::MoveFlags::empty(), None).0.intersects(f::HOVER));
        }

        /// Every one of the twelve 1.12.1-shaped opcodes sets or clears one bit.
        #[test]
        fn a_grant_sets_the_bit_and_its_pair_clears_it() {
            use crate::units::creature_anim::move_flags;
            let (mut w, e) = world_with_unit(None);

            grant(&mut w, SplineMode::Hover, true);
            grant(&mut w, SplineMode::WaterWalk, true);
            let m = *w
                .entity(e)
                .get::<UnitMoveModes>()
                .expect("first grant inserts");
            assert_eq!(
                m.0,
                move_flags::HOVER | move_flags::WATERWALKING,
                "two grants accumulate in one word — the reference has one flags word"
            );

            grant(&mut w, SplineMode::Hover, false);
            let m = *w.entity(e).get::<UnitMoveModes>().unwrap();
            assert_eq!(
                m.0,
                move_flags::WATERWALKING,
                "UNSET_HOVER takes back hover and nothing else"
            );
        }

        /// `SET_RUN_MODE` clears the walk bit: the pair is inverted against its names
        /// (the run-mode setter, `0x98b0e0`), folded at the parse.
        #[test]
        fn the_walk_bit_round_trips_with_the_run_opcodes_sense() {
            use crate::units::creature_anim::move_flags;
            let (mut w, e) = world_with_unit(None);
            grant(&mut w, SplineMode::WalkMode, true); // SMSG_SPLINE_MOVE_SET_WALK_MODE
            assert_eq!(
                w.entity(e).get::<UnitMoveModes>().unwrap().0,
                move_flags::WALKING
            );
            grant(&mut w, SplineMode::WalkMode, false); // SMSG_SPLINE_MOVE_SET_RUN_MODE
            assert!(w.entity(e).get::<UnitMoveModes>().unwrap().0.is_empty());
        }

        /// The root apply wipes the direction bits, so the unit fails the integration gate
        /// (`0xc010ff`) and is not stepped.
        #[test]
        fn a_root_wipes_the_direction_bits_the_dead_reckon_runs_on() {
            use crate::units::creature_anim::move_flags;
            let (mut w, e) = world_with_unit(Some(remote_walking_forward()));

            grant(&mut w, SplineMode::Root, true);

            let rm = w.entity(e).get::<RemoteMotion>().unwrap();
            assert_eq!(
                rm.flags & move_flags::INTEGRATED,
                MoveFlags::empty(),
                "nothing the integration gate tests may survive the root — this is what stops it"
            );
            assert_eq!(rm.speed, 0.0, "and it is not still travelling at run speed");
            assert!(w.entity(e).get::<UnitMoveModes>().unwrap().rooted());
        }

        /// The unroot only clears the bit.
        #[test]
        fn an_unroot_clears_the_bit_and_invents_no_movement() {
            let (mut w, e) = world_with_unit(Some(remote_walking_forward()));
            grant(&mut w, SplineMode::Root, true);
            grant(&mut w, SplineMode::Root, false);
            assert!(!w.entity(e).get::<UnitMoveModes>().unwrap().rooted());
            assert_eq!(
                w.entity(e).get::<RemoteMotion>().unwrap().flags,
                MoveFlags::empty(),
                "still no direction bits — the wipe is one-shot and the unroot does not undo it"
            );
        }

        /// As in the reference's handler; the create carries the modes itself.
        #[test]
        fn a_grant_for_a_unit_we_do_not_have_is_dropped() {
            let (mut w, e) = world_with_unit(None);
            w.run_system_once(
                |mut commands: Commands,
                 index: Res<GuidIndex>,
                 mut modes: Query<&mut UnitMoveModes>,
                 mut remote: Query<&mut RemoteMotion>| {
                    spline_move_mode(
                        0xDEAD_BEEF,
                        SplineMode::Root,
                        true,
                        &mut commands,
                        &index,
                        &mut modes,
                        &mut remote,
                    );
                },
            )
            .unwrap();
            assert!(w.entity(e).get::<UnitMoveModes>().is_none());
        }

        /// The reference's server-position apply returns on ROOT, so a queued path does not move a
        /// pinned body.
        #[test]
        fn a_rooted_unit_refuses_the_path_the_server_queued() {
            let mut w = World::new();
            let e = w
                .spawn((
                    Transform::default(),
                    NetEntity {
                        kind: EntityKind::Unit,
                        display_id: None,
                        scale: 1.0,
                    },
                ))
                .id();
            let mut index = GuidIndex::default();
            index.0.insert(MOB, e);
            w.insert_resource(index);

            let path = vec![[0.0, 0.0, 0.0], [30.0, 0.0, 0.0]];
            for (rooted, expect_spline) in [(true, false), (false, true)] {
                let path = path.clone();
                w.run_system_once(
                    move |mut commands: Commands,
                          index: Res<GuidIndex>,
                          mut transforms: Query<&mut Transform>,
                          riders: Query<&mut crate::game_world::transport::TransportRider>| {
                        monster_move(
                            MOB,
                            None,
                            -1,
                            [0.0, 0.0, 0.0],
                            7,
                            path.clone(),
                            MonsterMoveFacing::None,
                            false,
                            3000,
                            false,
                            None,
                            false,
                            false,
                            None,
                            0,
                            rooted,
                            None,
                            None,
                            None,
                            true,
                            &mut commands,
                            &index,
                            &mut transforms,
                            &riders,
                        );
                    },
                )
                .unwrap();
                assert_eq!(
                    w.entity(e).get::<Spline>().is_some(),
                    expect_spline,
                    "rooted={rooted}: a pinned body takes no path, an unpinned one does"
                );
            }
        }

        /// A root refuses a walk but lets a fall or a jump arc through (`0x6eb6a1`-`0x6eb6b0`).
        #[test]
        fn a_root_lets_a_fall_or_an_arc_through() {
            assert!(
                root_refuses_path(true, false, false),
                "a rooted walk is refused"
            );
            assert!(!root_refuses_path(true, true, false), "a rooted fall drops");
            assert!(!root_refuses_path(true, false, true), "a rooted arc flies");
            assert!(
                !root_refuses_path(false, false, false),
                "an unrooted walk walks"
            );
        }

        /// A plain path takes the unit off the deck, where vmangos drops the passenger
        /// (`MoveSplineInit.cpp:156-159`).
        #[test]
        fn a_transport_path_attaches_the_rider_and_a_plain_one_lets_it_go() {
            const BOAT: u64 = 0x2000_0000_0000_0007;
            let mut w = World::new();
            let e = w
                .spawn((
                    Transform::default(),
                    NetEntity {
                        kind: EntityKind::Unit,
                        display_id: None,
                        scale: 1.0,
                    },
                ))
                .id();
            let boat = w.spawn(Transform::default()).id();
            let mut index = GuidIndex::default();
            index.0.insert(MOB, e);
            index.0.insert(BOAT, boat);
            w.insert_resource(index);

            let deck_path = vec![[1.5, -2.5, 0.75], [4.0, -2.5, 0.75]];
            w.run_system_once(
                move |mut commands: Commands,
                      index: Res<GuidIndex>,
                      mut transforms: Query<&mut Transform>,
                      riders: Query<&mut crate::game_world::transport::TransportRider>| {
                    monster_move(
                        MOB,
                        Some(BOAT),
                        -1,
                        [1.5, -2.5, 0.75],
                        7,
                        deck_path.clone(),
                        MonsterMoveFacing::Angle(1.25),
                        false,
                        3000,
                        false,
                        None,
                        false,
                        false,
                        None,
                        0,
                        false,
                        None,
                        None,
                        None,
                        true,
                        &mut commands,
                        &index,
                        &mut transforms,
                        &riders,
                    );
                },
            )
            .unwrap();
            let rider = w
                .entity(e)
                .get::<crate::game_world::transport::TransportRider>()
                .expect("a transport path attaches its rider");
            assert_eq!(rider.transport_guid, BOAT);
            assert_eq!(rider.local_pos, [1.5, -2.5, 0.75], "seeded deck-local");
            assert!(
                (rider.local_orientation - 1.25).abs() < 1e-6,
                "Angle is deck-local"
            );
            assert_eq!(
                w.entity(e).get::<Spline>().expect("a path").deck,
                Some(BOAT),
                "the spline rides the deck frame, not the world"
            );
            // The deck-local start is never written as a world position.
            assert_eq!(
                w.entity(e).get::<Transform>().unwrap().translation,
                Vec3::ZERO
            );

            let world_path = vec![[100.0, 200.0, 30.0], [110.0, 200.0, 30.0]];
            w.run_system_once(
                move |mut commands: Commands,
                      index: Res<GuidIndex>,
                      mut transforms: Query<&mut Transform>,
                      riders: Query<&mut crate::game_world::transport::TransportRider>| {
                    monster_move(
                        MOB,
                        None,
                        -1,
                        [100.0, 200.0, 30.0],
                        8,
                        world_path.clone(),
                        MonsterMoveFacing::None,
                        false,
                        3000,
                        false,
                        None,
                        false,
                        false,
                        None,
                        0,
                        false,
                        None,
                        None,
                        None,
                        true,
                        &mut commands,
                        &index,
                        &mut transforms,
                        &riders,
                    );
                },
            )
            .unwrap();
            assert!(
                w.entity(e)
                    .get::<crate::game_world::transport::TransportRider>()
                    .is_none(),
                "a plain path takes the unit off the deck"
            );
            assert_eq!(w.entity(e).get::<Spline>().expect("a path").deck, None);
        }
    }
}

#[cfg(test)]
mod relay_tests;
#[cfg(test)]
mod unit_pet_tests;
#[cfg(test)]
mod update_tests;
#[cfg(test)]
mod vehicle_tests;
