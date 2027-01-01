//! `SMSG_UPDATE_OBJECT` blocks against the object layer: a live re-create, out-of-range parking
//! and every revive path, the movement block, the create's attack target, spawn bool and
//! passenger pose.

use crate::units::creature_anim::move_flags::MoveFlags;
use benilla_protocol::field::{FIELD_OBJECT_TYPE, FIELD_UNIT_HEALTH, FIELD_UNIT_LEVEL};
use benilla_protocol::wire::Vector3d;
use benilla_protocol::{
    CreateSpline, EntityKind, MonsterMoveFacing, MoveSpeeds, MoverState, ObjectFields,
    SessionEvent, TransportPose,
};
use bevy::prelude::*;

use crate::net::{ParkedObjects, Spline};
use benilla_session::net::{FreshSpawn, Guid, GuidIndex, ObjectStore, SelfGuid};

const ME: u64 = 0x0000_0000_0000_0007;
const MOB: u64 = 0xF130_0000_1234_0001;
const TRAP: u64 = 0xF110_0000_0000_0042;
const SHIP: u64 = 0x1FC0_0000_0000_0003;

fn speeds(run: f32) -> MoveSpeeds {
    MoveSpeeds {
        walk: 2.5,
        run,
        ..Default::default()
    }
}

fn walk(to: [f32; 3]) -> CreateSpline {
    CreateSpline {
        path: vec![[0.0, 0.0, 0.0], to],
        id: 9,
        time_passed_ms: 0,
        duration_ms: 60_000,
        flying: false,
        cyclic: false,
        enter_cycle: false,
        duration_mods: [1.0, 1.0],
        phantoms: [[0.0; 3]; 2],
        run_mode: true,
        arc: None,
        facing_fixed: false,
        falling: false,
        final_facing: MonsterMoveFacing::None,
        catmull_rom: false,
        flags: 0,
        effect_start_ms: 0,
    }
}

fn create(guid: u64, kind: EntityKind, position: [f32; 3], fields: &[(u16, u32)]) -> SessionEvent {
    let living = matches!(kind, EntityKind::Unit | EntityKind::Player);
    SessionEvent::ObjectCreate {
        guid,
        kind,
        display_id: None,
        position,
        orientation: 0.0,
        scale: 1.0,
        speeds: living.then(|| speeds(7.0)),
        mover: living.then_some(MoverState {
            flags: MoveFlags::empty(),
            pitch: 0.0,
            flags2: 0,
        }),
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: false,
        fields: ObjectFields::from_pairs(fields).into_created(match kind {
            EntityKind::GameObject => benilla_protocol::messages::ObjectType::GameObject,
            EntityKind::Player => benilla_protocol::messages::ObjectType::Player,
            _ => benilla_protocol::messages::ObjectType::Unit,
        }),
    }
}

fn with(ev: SessionEvent, f: impl FnOnce(&mut SessionEvent)) -> SessionEvent {
    let mut ev = ev;
    f(&mut ev);
    ev
}

fn dispatch(world: &mut World, events: Vec<SessionEvent>) {
    crate::net::handlers::dispatch(world, events);
}

fn entity(world: &World, guid: u64) -> Option<Entity> {
    world.resource::<GuidIndex>().0.get(&guid).copied()
}

fn wow_pos(world: &World, guid: u64) -> [f32; 3] {
    let e = entity(world, guid).expect("indexed");
    benilla_assets::coords::bevy_to_wow(world.get::<Transform>(e).unwrap().translation)
}

fn health(world: &World, guid: u64) -> Option<u32> {
    let e = entity(world, guid)?;
    world.get::<ObjectStore>(e)?.0.unit_health()
}

fn world() -> App {
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let w = app.world_mut();
    w.resource_mut::<SelfGuid>().0 = Some(ME);
    dispatch(
        w,
        vec![
            create(ME, EntityKind::Player, [0.0; 3], &[(FIELD_UNIT_HEALTH, 50)]),
            create(
                MOB,
                EntityKind::Unit,
                [10.0, 0.0, 0.0],
                &[(FIELD_UNIT_HEALTH, 100), (FIELD_UNIT_LEVEL, 9)],
            ),
        ],
    );
    app
}

/// A create for a guid already live takes its fields alone (`0x4d6c4d`): the pose, the path and
/// the speeds stay those it was moving with.
#[test]
fn a_live_recreate_takes_the_fields_and_keeps_the_movement() {
    let mut app = world();
    let w = app.world_mut();
    dispatch(
        w,
        vec![with(
            create(
                MOB,
                EntityKind::Unit,
                [10.0, 0.0, 0.0],
                &[(FIELD_UNIT_HEALTH, 100)],
            ),
            |ev| {
                if let SessionEvent::ObjectCreate { guid, spline, .. } = ev {
                    *guid = 0xF130_0000_1234_0002;
                    *spline = Some(walk([30.0, 0.0, 0.0]));
                }
            },
        )],
    );
    const WALKER: u64 = 0xF130_0000_1234_0002;
    let e = entity(w, WALKER).unwrap();
    assert!(w.get::<Spline>(e).is_some(), "the create's path is walked");
    dispatch(
        w,
        vec![create(
            WALKER,
            EntityKind::Unit,
            [500.0, 500.0, 0.0],
            &[(FIELD_UNIT_HEALTH, 40)],
        )],
    );
    assert_eq!(entity(w, WALKER), Some(e), "the same object");
    assert!(w.get::<Spline>(e).is_some(), "its path is not dropped");
    assert_eq!(wow_pos(w, WALKER), [10.0, 0.0, 0.0], "nor is it re-posed");
    assert_eq!(health(w, WALKER), Some(40), "the fields are applied");
}

/// OUT_OF_RANGE skips our own guid (`0x4d7278`) and parks the rest, and a values block revives a
/// parked object with the fields it left with and the delta on top (`0x4d6e80`).
#[test]
fn out_of_range_spares_our_guid_and_a_values_block_revives_a_parked_object() {
    let mut app = world();
    let w = app.world_mut();
    let me = entity(w, ME).unwrap();
    let mob = entity(w, MOB).unwrap();
    dispatch(w, vec![SessionEvent::ObjectsRemoved(vec![ME, MOB])]);
    assert_eq!(entity(w, ME), Some(me), "our own guid is skipped");
    assert!(w.get::<Guid>(me).is_some());
    assert_eq!(entity(w, MOB), None, "the mob left the index");
    assert!(w.get::<Guid>(mob).is_none(), "its old entity is torn down");
    assert!(w.resource::<ParkedObjects>().contains(MOB), "and parked");

    dispatch(
        w,
        vec![SessionEvent::ObjectValues {
            guid: MOB,
            fields: ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, 60)]),
        }],
    );
    let revived = entity(w, MOB).expect("the values block revived it");
    assert_ne!(revived, mob);
    assert_eq!(health(w, MOB), Some(60), "the delta lands");
    assert_eq!(
        w.get::<ObjectStore>(revived).unwrap().0.unit_level(),
        Some(9),
        "on the fields it parked with"
    );
    assert_eq!(wow_pos(w, MOB), [10.0, 0.0, 0.0], "where it parked");
    assert!(!w.resource::<ParkedObjects>().contains(MOB));
}

/// A create revives a parked unit with its movement applied (`0x4d645d`), and `NEAR_OBJECTS`
/// revives one as it parked (`0x4d6f40`).
#[test]
fn a_create_or_near_objects_revives_a_parked_object() {
    let mut app = world();
    let w = app.world_mut();
    dispatch(w, vec![SessionEvent::ObjectsRemoved(vec![MOB])]);
    dispatch(
        w,
        vec![with(
            create(
                MOB,
                EntityKind::Unit,
                [20.0, 5.0, 0.0],
                &[(FIELD_UNIT_HEALTH, 70)],
            ),
            |ev| {
                if let SessionEvent::ObjectCreate { spline, .. } = ev {
                    *spline = Some(walk([40.0, 0.0, 0.0]));
                }
            },
        )],
    );
    let e = entity(w, MOB).expect("revived by the create");
    assert_eq!(
        wow_pos(w, MOB),
        [20.0, 5.0, 0.0],
        "a unit's movement re-applies"
    );
    assert!(w.get::<Spline>(e).is_some());
    assert_eq!(health(w, MOB), Some(70));
    assert_eq!(
        w.get::<ObjectStore>(e).unwrap().0.unit_level(),
        Some(0),
        "a create replaces the descriptor whole"
    );

    dispatch(w, vec![SessionEvent::ObjectsRemoved(vec![MOB])]);
    dispatch(w, vec![SessionEvent::ObjectsNear(vec![ME, MOB])]);
    assert!(entity(w, MOB).is_some(), "NEAR_OBJECTS revives it");
    assert_eq!(health(w, MOB), Some(70), "with what it parked with");
}

/// `MOB` again with a creature record, whose death logs, and `health`.
fn killable(health: u32) -> App {
    use benilla_protocol::field::{FIELD_OBJECT_ENTRY, FIELD_UNIT_MAXHEALTH};
    let mut app = world();
    let w = app.world_mut();
    w.resource_mut::<crate::units::names::NameCache>()
        .insert_creature(7, Some(Default::default()));
    let fields = ObjectFields::from_pairs(&[
        (FIELD_OBJECT_TYPE, 0x9),
        (FIELD_OBJECT_ENTRY, 7),
        (FIELD_UNIT_HEALTH, health),
        (FIELD_UNIT_MAXHEALTH, 100),
    ]);
    let alive = SessionEvent::ObjectValues { guid: MOB, fields };
    dispatch(w, vec![alive, SessionEvent::ObjectUpdateEnd]);
    app
}

/// The death anims `w` ran since the last ask, as `(entity, cries)`, and every death logged.
fn deaths(w: &mut World) -> (Vec<(Entity, bool)>, usize) {
    let mut sounds = w.resource_mut::<Messages<crate::sound::DeathSound>>();
    let heard = sounds.drain().map(|d| (d.entity, d.cries)).collect();
    let log = &w.resource::<crate::spell::combat_log::CombatLog>().store;
    let died = |e: &&benilla_ui::script::CombatLogEntry| {
        e.event == benilla_ui::script::CombatLogEvent::UnitDied && e.dest.guid == MOB
    };
    (heard, log.entries().filter(died).count())
}

/// A block that revives a parked unit runs its fields' type handlers as a live one's (`0x4d64be`,
/// `0x4d715c`): at 0 health it dies whole (`0x73f3fa`), logging and crying once, its create's
/// attack target cleared after the create set it (`0x4d649f`, `0x729241`).
#[test]
fn a_unit_revived_at_no_health_dies_once() {
    use benilla_protocol::field::FIELD_UNIT_MAXHEALTH;
    for by_create in [true, false] {
        let mut app = killable(100);
        let w = app.world_mut();
        assert_eq!(deaths(w), (vec![], 0));
        dispatch(w, vec![SessionEvent::ObjectsRemoved(vec![MOB])]);
        let block = if by_create {
            let dead = &[
                (FIELD_OBJECT_TYPE, 0x9),
                (benilla_protocol::field::FIELD_OBJECT_ENTRY, 7),
                (FIELD_UNIT_MAXHEALTH, 100),
            ];
            with(
                create(MOB, EntityKind::Unit, [20.0, 5.0, 0.0], dead),
                |ev| {
                    if let SessionEvent::ObjectCreate { attack_target, .. } = ev {
                        *attack_target = Some(ME);
                    }
                },
            )
        } else {
            SessionEvent::ObjectValues {
                guid: MOB,
                fields: ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, 0)]),
            }
        };
        dispatch(w, vec![block, SessionEvent::ObjectUpdateEnd]);
        let e = entity(w, MOB).expect("revived");
        assert_eq!(deaths(w), (vec![(e, true)], 1), "create: {by_create}");
        assert!(w.get::<crate::units::creature_anim::Engaged>(e).is_none());
    }
}

/// The channel's handler is the type's (`0x741f50`), so an update that revives a unit runs it once
/// for a channel that moved while it was parked, and not at all for one that did not.
#[test]
fn a_unit_revived_on_another_channel_reports_it_once() {
    use benilla_protocol::field::FIELD_UNIT_CHANNEL_SPELL;
    use benilla_session::net::ChannelChanged;
    for (by_create, now) in [(true, 6), (false, 6), (true, 5), (false, 5)] {
        let mut app = world();
        let w = app.world_mut();
        let values = |spell| SessionEvent::ObjectValues {
            guid: MOB,
            fields: ObjectFields::from_pairs(&[(FIELD_UNIT_CHANNEL_SPELL, spell)]),
        };
        dispatch(w, vec![values(5)]);
        w.resource_mut::<Messages<ChannelChanged>>().clear();
        dispatch(w, vec![SessionEvent::ObjectsRemoved(vec![MOB])]);
        let block = if by_create {
            let fields = &[(FIELD_OBJECT_TYPE, 0x9), (FIELD_UNIT_CHANNEL_SPELL, now)];
            create(MOB, EntityKind::Unit, [20.0, 5.0, 0.0], fields)
        } else {
            values(now)
        };
        dispatch(w, vec![block, SessionEvent::ObjectUpdateEnd]);
        let entity = entity(w, MOB).expect("revived");
        let told: Vec<_> = w
            .resource_mut::<Messages<ChannelChanged>>()
            .drain()
            .collect();
        let once = ChannelChanged {
            entity,
            old_spell: 5,
            old_object: None,
        };
        let want = if now == 5 { vec![] } else { vec![once] };
        assert_eq!(told, want, "create: {by_create}, now {now}");
    }
}

/// A unit revived alive, or one parked dead, runs no death, and until the update's end its base
/// takes no re-pick (`0x7385dd`); past it a values block re-picks again.
#[test]
fn a_revive_with_no_death_runs_none_and_re_picks_nothing() {
    use benilla_protocol::field::FIELD_UNIT_NPC_EMOTESTATE;
    for (parked, revived) in [(100, 60), (0, 0)] {
        let mut app = killable(parked);
        let w = app.world_mut();
        deaths(w);
        let logged = deaths(w).1;
        dispatch(w, vec![SessionEvent::ObjectsRemoved(vec![MOB])]);
        let values = |emote| SessionEvent::ObjectValues {
            guid: MOB,
            fields: ObjectFields::from_pairs(&[
                (FIELD_UNIT_HEALTH, revived),
                (FIELD_UNIT_NPC_EMOTESTATE, emote),
            ]),
        };
        dispatch(w, vec![values(7), values(8)]);
        assert_eq!(deaths(w), (vec![], logged));
        let e = entity(w, MOB).expect("revived");
        let cued = |w: &World| w.get::<crate::units::creature_anim::RepickCue>(e).is_some();
        assert!(!cued(w), "not in the reviving update");
        dispatch(w, vec![SessionEvent::ObjectUpdateEnd, values(9)]);
        assert!(cued(w), "past its re-enable");
    }
}

/// A park frees the unit's script watches (`0x4d6fcb`), back at the update's end (`0x740329`): a
/// block of the reviving update fires no `UNIT_HEALTH`, while its type handlers run (`UNIT_FACTION`).
#[test]
fn a_reviving_update_runs_no_script_watch() {
    use crate::ui_host::script::live::UiEvents;
    use bevy::ecs::system::RunSystemOnce;
    let mut app = killable(100);
    let w = app.world_mut();
    let run = |w: &mut World, health: u32| {
        let fields = ObjectFields::from_pairs(&[
            (FIELD_UNIT_HEALTH, health),
            (
                benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE,
                health + 1,
            ),
        ]);
        w.resource_mut::<UiEvents>().set_aside();
        w.run_system_once_with(
            |In(fields): In<ObjectFields>, mut sc: super::Scene| {
                let e = sc.index.0[&MOB];
                let merged = super::merge_fields(
                    &mut sc.commands,
                    &mut sc.stores,
                    &mut sc.field_changes,
                    e,
                    MOB,
                    fields,
                    false,
                    None,
                );
                super::own_flags_watch(&mut sc, MOB, merged);
            },
            fields,
        )
        .unwrap();
        let mut ui = w.resource_mut::<UiEvents>();
        let mut fired = |event| ui.take_fired(event).len();
        (fired("UNIT_HEALTH"), fired("UNIT_FACTION"))
    };
    let live = run(w, 90);
    assert!(live.0 == 1 && live.1 > 1, "both: {live:?}");
    let revive = vec![
        SessionEvent::ObjectsRemoved(vec![MOB]),
        SessionEvent::ObjectsNear(vec![MOB]),
    ];
    dispatch(w, revive);
    assert_eq!(run(w, 80), (0, live.1 - 1), "the type handlers alone");
    dispatch(w, vec![SessionEvent::ObjectUpdateEnd]);
    assert_eq!(run(w, 70), live, "registered again");
}

/// The coinage's watch sounds the coin (`0x6da07b`), then fires `PLAYER_MONEY` (`0x6da091`), for
/// each packet that moves the purse, up or down, two in one drain included; a packet that leaves
/// it sounds nothing.
#[test]
fn each_change_of_the_purse_sounds_its_coin_ahead_of_player_money() {
    let mut app = world();
    let w = app.world_mut();
    let script = benilla_ui::script::UiScript::new().unwrap();
    script
        .run(
            "local f = CreateFrame('Frame') f:RegisterEvent('PLAYER_MONEY') \
             f:SetScript('OnEvent', function() PlaySound('heard') end)",
        )
        .unwrap();
    w.insert_non_send_resource(script);
    let purse = |money: u32| SessionEvent::ObjectValues {
        guid: ME,
        fields: ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_PLAYER_FIELD_COINAGE,
            money,
        )]),
    };
    dispatch(w, vec![purse(500)]);
    crate::sound::ui::played::take();
    let (coin, heard) = ("KitName(\"LOOTWINDOWCOINSOUND\")", "KitName(\"heard\")");
    dispatch(w, vec![purse(700), purse(200)]);
    assert_eq!(
        crate::sound::ui::played::take(),
        [coin, heard, coin, heard],
        "one coin a packet"
    );
    dispatch(w, vec![purse(200)]);
    assert!(crate::sound::ui::played::take().is_empty(), "unmoved");
}

/// The socketing window follows its items' own updates, in each packet's turn: the socketed item's
/// enchants re-signal it (`0x708007`), a placed gem's removal empties its socket (`0x70b109`) and
/// the item's own closes it; another item's enchants signal nothing.
#[test]
fn the_socketing_window_follows_its_items_updates_in_the_packets_turn() {
    use benilla_protocol::field::{
        FIELD_ITEM_ENCHANTMENT_1_1, FIELD_ITEM_OWNER, FIELD_OBJECT_ENTRY,
    };
    const CHEST: u64 = 0x4000_0000_0000_0042;
    const GEM: u64 = 0x4000_0000_0000_0043;
    const RING: u64 = 0x4000_0000_0000_0044;
    let mut app = world();
    let w = app.world_mut();
    let create = |guid: u64| SessionEvent::ItemCreate {
        guid,
        container: false,
        fields: ObjectFields::from_pairs(&[
            (FIELD_OBJECT_ENTRY, 117),
            (FIELD_ITEM_OWNER, ME as u32),
        ])
        .into_created(benilla_protocol::messages::ObjectType::Item),
    };
    let enchant = |guid: u64| SessionEvent::ObjectValues {
        guid,
        fields: ObjectFields::from_pairs(&[(FIELD_ITEM_ENCHANTMENT_1_1 + 6, 3000)]),
    };
    dispatch(w, vec![create(CHEST), create(GEM), create(RING)]);
    let mut script = benilla_ui::script::UiScript::new().unwrap();
    script
        .run(
            "LOG = {} local f = CreateFrame('Frame') f:RegisterEvent('SOCKET_INFO_UPDATE') \
             f:RegisterEvent('SOCKET_INFO_CLOSE') \
             f:SetScript('OnEvent', function(_, e) LOG[#LOG + 1] = e end)",
        )
        .unwrap();
    script.seat_socketing(CHEST, [0, GEM, 0]);
    w.insert_non_send_resource(script);
    let heard = |w: &mut World| -> Vec<String> {
        w.non_send_resource::<benilla_ui::script::UiScript>()
            .eval("local l = LOG LOG = {} return l")
            .unwrap()
    };
    dispatch(w, vec![enchant(RING)]);
    assert!(heard(w).is_empty(), "another item's enchants");
    dispatch(w, vec![enchant(CHEST)]);
    assert_eq!(heard(w), ["SOCKET_INFO_UPDATE"]);
    dispatch(w, vec![SessionEvent::ObjectDestroyed(GEM)]);
    assert_eq!(heard(w), ["SOCKET_INFO_UPDATE"]);
    dispatch(w, vec![SessionEvent::ObjectDestroyed(CHEST)]);
    assert_eq!(heard(w), ["SOCKET_INFO_CLOSE"]);
    dispatch(w, vec![SessionEvent::ObjectDestroyed(RING)]);
    assert!(heard(w).is_empty(), "nothing is socketed");
}

/// An item its update revived runs its post-init at the update's end (`0x4d7202` -> `0x70afb0`), by
/// a create or a values block alike: its record asked with the callback linked (`0x70af17`).
#[test]
fn a_revived_item_runs_its_post_init_at_the_updates_end() {
    use crate::items::{RecordWait, RecordWaits};
    use benilla_protocol::field::{FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY};
    const ITEM: u64 = 0x4000_0000_0000_0042;
    let create = || SessionEvent::ItemCreate {
        guid: ITEM,
        container: false,
        fields: ObjectFields::from_pairs(&[(FIELD_OBJECT_ENTRY, 117)]),
    };
    let values = SessionEvent::ObjectValues {
        guid: ITEM,
        fields: ObjectFields::from_pairs(&[(FIELD_ITEM_STACK_COUNT, 2)]),
    };
    let mut app = world();
    let w = app.world_mut();
    let waits = |w: &mut World| w.non_send_resource_mut::<RecordWaits>().take(117);
    dispatch(w, vec![create()]);
    assert_eq!(waits(w), [RecordWait::PostInit(ITEM)], "a new one at once");
    for block in [create(), values] {
        dispatch(w, vec![SessionEvent::ObjectsRemoved(vec![ITEM])]);
        dispatch(w, vec![block]);
        assert_eq!(waits(w), []);
        dispatch(w, vec![SessionEvent::ObjectUpdateEnd]);
        assert_eq!(waits(w), [RecordWait::PostInit(ITEM)]);
    }
}

/// A destroy with the death byte runs the death anim on a living unit (`0x4d7682`): it cries, and
/// its fading model reads dead for the driver; one with no byte, or already dead, does neither.
#[test]
fn a_unit_destroyed_by_its_death_cries_and_fades_dying() {
    for (health, byte, dies) in [(100, true, true), (100, false, false), (0, true, false)] {
        let mut app = killable(health);
        let w = app.world_mut();
        let e = entity(w, MOB).unwrap();
        deaths(w);
        let mut packet = vec![SessionEvent::ObjectDestroyed(MOB)];
        if byte {
            packet.insert(0, SessionEvent::DestroyedOnDeath(MOB));
        }
        dispatch(w, packet);
        let heard = deaths(w).0;
        assert_eq!(heard, if dies { vec![(e, true)] } else { vec![] });
        assert_eq!(
            w.get::<crate::player::death::DestroyedDying>(e).is_some(),
            dies
        );
        let left = w.get::<ObjectStore>(e).unwrap().0.unit_health();
        assert_eq!(left.unwrap_or(0) == 0, dies || health == 0);
    }
}

/// The rest of the death a destroy runs is behind no seat gate (`0x729299` -> `0x7292a2`): the
/// attack target cleared (`0x729241`), the effect list as a death's (`0x729362`), the greeting and
/// emote voice cut (`0x72937c`, `0x729399`), all ahead of the disable's own (`0x7355a7`, `0x735068`,
/// `0x735630`), which is all a destroy with no byte runs.
#[test]
fn a_destroys_death_runs_its_ungated_steps_for_a_seated_unit_too() {
    use crate::sound::UnitVoicesEnd;
    use crate::units::creature_anim::{EffectListClear, Engaged, UnitEffectClear};
    for (byte, seated) in [(true, false), (true, true), (false, false)] {
        let mut app = killable(100);
        let w = app.world_mut();
        let e = entity(w, MOB).unwrap();
        w.entity_mut(e).insert(Engaged(ME));
        if seated {
            w.entity_mut(e).insert(crate::units::vehicle::Passenger {
                vehicle: 0xF150_0000_0000_0001,
                seat: 0,
                state: crate::units::vehicle::SEATED,
            });
        }
        deaths(w);
        w.resource_mut::<Messages<UnitEffectClear>>().clear();
        w.resource_mut::<Messages<UnitVoicesEnd>>().clear();
        let mut packet = vec![SessionEvent::ObjectDestroyed(MOB)];
        if byte {
            packet.insert(0, SessionEvent::DestroyedOnDeath(MOB));
        }
        dispatch(w, packet);
        let anim = byte && !seated;
        assert_eq!(deaths(w).0.len(), usize::from(anim), "the gated cry");
        assert_eq!(
            w.get::<crate::player::death::DestroyedDying>(e).is_some(),
            anim
        );
        assert_eq!(w.get::<Engaged>(e).is_none(), byte);
        let (mut modes, mut voices) = (vec![EffectListClear::Release], vec![false]);
        if byte {
            modes.insert(0, EffectListClear::Death);
            voices.insert(0, true);
        }
        let mut clears = w.resource_mut::<Messages<UnitEffectClear>>();
        let clears: Vec<_> = clears.drain().map(|c| (c.entity, c.mode)).collect();
        let modes: Vec<_> = modes.into_iter().map(|m| (e, m)).collect();
        assert_eq!(clears, modes, "byte {byte}, seated {seated}");
        let mut stops = w.resource_mut::<Messages<UnitVoicesEnd>>();
        let stops: Vec<_> = stops.drain().map(|s| (s.entity, s.death)).collect();
        let voices: Vec<_> = voices.into_iter().map(|m| (e, m)).collect();
        assert_eq!(stops, voices, "byte {byte}, seated {seated}");
    }
}

/// The death a destroy runs picks its play ahead of the disable (`0x4d7682`, `0x4d76be`), off the
/// live movement word (`0x73afab`): Drown for a swimming player, whose relay goes with the disable.
#[test]
fn a_swimming_player_destroyed_by_its_death_drowns() {
    const PEER: u64 = 0x0000_0000_0000_0042;
    const DEATH_START: u16 = 466;
    const DROWN: u16 = 131;
    for (flags, play) in [
        (MoveFlags::empty(), DEATH_START),
        (crate::units::creature_anim::move_flags::SWIMMING, DROWN),
    ] {
        let mut app = world();
        let w = app.world_mut();
        let fields = &[(FIELD_OBJECT_TYPE, 0x19), (FIELD_UNIT_HEALTH, 50)];
        let peer = create(PEER, EntityKind::Player, [5.0; 3], fields);
        let relay = SessionEvent::UnitMove {
            guid: PEER,
            position: [5.0; 3],
            orientation: 0.0,
            flags,
            pitch: 0.0,
            time: 1_000,
            verb: benilla_protocol::RelayVerb::Pose,
            fall_time: 0,
            jump: None,
            transport: None,
            flags2: 0,
            spline_elevation: 0.0,
        };
        dispatch(w, vec![peer, SessionEvent::ObjectUpdateEnd, relay]);
        let e = entity(w, PEER).unwrap();
        let relayed = w.get::<crate::net::RemoteMotion>(e).expect("relayed");
        assert_eq!(relayed.flags, flags);
        dispatch(
            w,
            vec![
                SessionEvent::DestroyedOnDeath(PEER),
                SessionEvent::ObjectDestroyed(PEER),
            ],
        );
        assert!(w.get::<crate::net::RemoteMotion>(e).is_none(), "disabled");
        let dying = w.get::<crate::player::death::DestroyedDying>(e);
        assert_eq!(dying, Some(&crate::player::death::DestroyedDying(play)));
    }
}

/// A control update held for a parked unit (`0x72d11b`) is replayed when a block revives it, at
/// the update's end after all its blocks (`0x4d7202` -> `0x74039f`); a parked unit's create takes
/// no post-init replay (`0x4d64ae`), and a fresh unit's create replays at its block (`0x7401e6`).
#[test]
fn a_revive_replays_the_control_update_held_for_it_at_the_updates_end() {
    use crate::player::in_local_control;
    let mut app = world();
    let w = app.world_mut();
    let unit = (FIELD_OBJECT_TYPE, 0x9);
    dispatch(
        w,
        vec![SessionEvent::ObjectValues {
            guid: MOB,
            fields: ObjectFields::from_pairs(&[unit]),
        }],
    );
    dispatch(w, vec![SessionEvent::ObjectsRemoved(vec![MOB])]);
    crate::player::control_update(w, MOB, true);
    dispatch(w, vec![SessionEvent::ObjectsNear(vec![MOB])]);
    assert!(entity(w, MOB).is_some(), "NEAR_OBJECTS revives it");
    assert!(!in_local_control(w, MOB), "not ahead of the update's end");
    dispatch(w, vec![SessionEvent::ObjectUpdateEnd]);
    assert!(in_local_control(w, MOB), "the re-enable replays it");

    dispatch(w, vec![SessionEvent::ObjectsRemoved(vec![MOB])]);
    crate::player::control_update(w, MOB, false);
    crate::player::control_update(w, MOB, true);
    dispatch(
        w,
        vec![create(
            MOB,
            EntityKind::Unit,
            [20.0, 5.0, 0.0],
            &[unit, (FIELD_UNIT_HEALTH, 70)],
        )],
    );
    assert!(
        !in_local_control(w, MOB),
        "a parked create runs no post-init"
    );
    dispatch(w, vec![SessionEvent::ObjectUpdateEnd]);
    assert!(in_local_control(w, MOB), "its re-enable replays it");

    const FRESH: u64 = 0xF130_0000_1234_0002;
    crate::player::control_update(w, FRESH, true);
    dispatch(
        w,
        vec![create(FRESH, EntityKind::Unit, [5.0, 0.0, 0.0], &[unit])],
    );
    assert!(
        in_local_control(w, FRESH),
        "a fresh create replays at its block"
    );
}

/// A movement block applies the mover's whole state (`0x6f1520`), but never to our own mover
/// (`0x4d6de5`).
#[test]
fn a_movement_block_moves_a_unit_but_never_our_own_mover() {
    let mut app = world();
    let w = app.world_mut();
    let movement = |guid| SessionEvent::ObjectMove {
        guid,
        position: [12.0, 3.0, 1.0],
        orientation: 1.0,
        mover: MoverState {
            flags: MoveFlags::empty(),
            pitch: 0.0,
            flags2: 0,
        },
        speeds: speeds(9.0),
        transport: None,
        spline: Some(walk([50.0, 0.0, 0.0])),
    };
    dispatch(w, vec![movement(MOB), movement(ME)]);
    let mob = entity(w, MOB).unwrap();
    assert_eq!(wow_pos(w, MOB), [12.0, 3.0, 1.0]);
    assert_eq!(
        w.get::<benilla_session::net::UnitSpeeds>(mob)
            .unwrap()
            .0
            .run,
        9.0
    );
    assert!(w.get::<Spline>(mob).is_some(), "the spline rides with it");
    assert_eq!(wow_pos(w, ME), [0.0; 3], "our own mover ignores it");
    let me = entity(w, ME).unwrap();
    assert!(w.get::<Spline>(me).is_none());
}

/// `HAS_TARGET` seeds the attack target (`0x98e560`), and update type 3 marks a creature or a
/// GameObject for its first animation pass, never a player.
#[test]
fn a_create_seeds_its_attack_target_and_create2_marks_the_spawn() {
    let mut app = world();
    let w = app.world_mut();
    const FIGHTER: u64 = 0xF130_0000_1234_0009;
    const OTHER: u64 = 0x0000_0000_0000_0010;
    dispatch(
        w,
        vec![
            with(create(FIGHTER, EntityKind::Unit, [1.0; 3], &[]), |ev| {
                if let SessionEvent::ObjectCreate {
                    attack_target,
                    spawned,
                    ..
                } = ev
                {
                    *attack_target = Some(ME);
                    *spawned = true;
                }
            }),
            with(create(TRAP, EntityKind::GameObject, [2.0; 3], &[]), |ev| {
                if let SessionEvent::ObjectCreate { spawned, .. } = ev {
                    *spawned = true;
                }
            }),
            with(create(OTHER, EntityKind::Player, [3.0; 3], &[]), |ev| {
                if let SessionEvent::ObjectCreate { spawned, .. } = ev {
                    *spawned = true;
                }
            }),
        ],
    );
    let fighter = entity(w, FIGHTER).unwrap();
    assert_eq!(
        w.get::<crate::units::creature_anim::Engaged>(fighter)
            .map(|e| e.0),
        Some(ME)
    );
    assert!(w.get::<FreshSpawn>(fighter).is_some());
    assert!(w.get::<FreshSpawn>(entity(w, TRAP).unwrap()).is_some());
    assert!(w.get::<FreshSpawn>(entity(w, OTHER).unwrap()).is_none());
    assert!(
        w.get::<crate::units::creature_anim::Engaged>(entity(w, MOB).unwrap())
            .is_none(),
        "no HAS_TARGET, no attack target"
    );
}

/// A GameObject created on a transport rides it from its `POSITION` block's local pose
/// (`0x714250`).
#[test]
fn a_position_create_on_a_transport_rides_the_deck() {
    let mut app = world();
    let w = app.world_mut();
    dispatch(
        w,
        vec![with(
            create(TRAP, EntityKind::GameObject, [100.0, 200.0, 5.0], &[]),
            |ev| {
                if let SessionEvent::ObjectCreate { transport, .. } = ev {
                    *transport = Some(TransportPose {
                        guid: SHIP,
                        pos: Vector3d {
                            x: 1.5,
                            y: -2.0,
                            z: 3.0,
                        },
                        orientation: 0.5,
                        seat: -1,
                        time: Default::default(),
                    });
                }
            },
        )],
    );
    let e = entity(w, TRAP).unwrap();
    let deck = w
        .get::<crate::game_world::transport::DeckPassenger>(e)
        .expect("a deck passenger");
    assert_eq!(deck.transport_guid, SHIP);
    assert_eq!(deck.local_pos, [1.5, -2.0, 3.0]);
    assert!(
        w.get::<crate::game_world::transport::TransportRider>(e)
            .is_none(),
        "not a unit rider"
    );
    assert_eq!(
        wow_pos(w, TRAP),
        [100.0, 200.0, 5.0],
        "the world pose until composed"
    );
}

/// A ship's model counts as moved from its create on; a destructible building's does not.
#[test]
fn a_created_ship_is_a_moved_object_and_a_building_is_not() {
    use benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1;
    use benilla_world::world_unit::MovedObject;
    let mut app = world();
    let w = app.world_mut();
    let object = |guid, type_id: u32| {
        let fields = [(FIELD_GAMEOBJECT_BYTES_1, (type_id << 8) | 1)];
        create(guid, EntityKind::GameObject, [0.0; 3], &fields)
    };
    dispatch(w, vec![object(SHIP, 15), object(TRAP, 33)]);
    let moved = |guid| w.get::<MovedObject>(entity(w, guid).unwrap()).is_some();
    assert!(moved(SHIP));
    assert!(!moved(TRAP));
}

/// The health type handler reddens the unit's plate when the new health is below the old, ahead
/// of its death leg (`0x73f3ac`-`0x73f3bb`); a rise leaves it.
#[test]
fn a_health_fall_reddens_the_units_plate() {
    let red_after = |health: u32| {
        let mut app = world();
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        crate::units::vplates::test_plate::bind(&mut script, MOB);
        let w = app.world_mut();
        w.insert_non_send_resource(script);
        dispatch(
            w,
            vec![SessionEvent::ObjectValues {
                guid: MOB,
                fields: ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, health)]),
            }],
        );
        crate::ui_host::script::live::fire_handler_events(w);
        crate::units::vplates::test_plate::red(
            w.non_send_resource::<benilla_ui::script::UiScript>(),
        )
    };
    assert!(red_after(60));
    assert!(red_after(0), "a killing blow too");
    assert!(!red_after(120));
}

/// `MOB`'s plate bound and focused, with its `OnShow` and `OnHide` counted in `Shown` and `Hid`.
fn focused_plate() -> benilla_ui::script::UiScript {
    let mut script = benilla_ui::script::UiScript::new().unwrap();
    crate::units::vplates::test_plate::bind(&mut script, MOB);
    script
        .run(
            r#"Shown, Hid = 0, 0
            local p = WorldFrame:GetChildren()
            p:SetScript("OnShow", function() Shown = Shown + 1 end)
            p:SetScript("OnHide", function() Hid = Hid + 1 end)"#,
        )
        .unwrap();
    script.resolve();
    assert_eq!(
        script.pick_nameplate_focus((500.0, 384.0), None, false),
        Some(MOB),
        "control: the plate is focused"
    );
    script
}

/// `(Shown, Hid)` and the plate name's colour.
fn plate_seen(script: &benilla_ui::script::UiScript) -> (i64, i64, (f32, f32, f32, f32)) {
    let (shown, hid) = script.eval::<(i64, i64)>("return Shown, Hid").unwrap();
    let colour = script
        .eval::<(f32, f32, f32, f32)>(
            "return (select(7, WorldFrame:GetChildren():GetRegions())):GetTextColor()",
        )
        .unwrap();
    (shown, hid, colour)
}

/// DESTROY and OUT_OF_RANGE release the unit's plate inside the handler, no frame between, at the
/// disable's step after the threat list (`0x7350a3`-`0x7350e1`): its `OnHide` runs and the focus
/// drops with no lose step, so the name keeps the gain step's yellow (`0x7350ad`-`0x7350b5`).
#[test]
fn the_units_disable_releases_its_plate_at_the_packet() {
    for gone in [
        SessionEvent::ObjectDestroyed(MOB),
        SessionEvent::ObjectsRemoved(vec![MOB]),
    ] {
        let mut app = world();
        let w = app.world_mut();
        w.insert_non_send_resource(focused_plate());
        dispatch(w, vec![gone]);
        let script = w.non_send_resource::<benilla_ui::script::UiScript>();
        assert_eq!(plate_seen(script), (0, 1, (1.0, 1.0, 0.0, 1.0)));
        assert_eq!(script.nameplate_focus(), None);
    }
}

/// A held unit's name answer releases its plate (`0x728cd1`), as does the creature record's answer
/// on a unit of its entry (`0x72ce36`); the next walk binds it afresh.
#[test]
fn the_name_and_creature_answers_release_the_plate() {
    let mut app = world();
    let w = app.world_mut();
    w.insert_non_send_resource(focused_plate());
    // `OBJECT_FIELD_TYPE` object and unit: a held unit.
    let mob = w.resource::<GuidIndex>().0[&MOB];
    w.get_mut::<ObjectStore>(mob)
        .unwrap()
        .0
        .merge(ObjectFields::from_pairs(&[(2, 0x9)]));
    crate::windows::tooltip::unit_name_landed(w, MOB);
    crate::ui_host::script::live::fire_handler_events(w);
    let seen = |w: &World| plate_seen(w.non_send_resource::<benilla_ui::script::UiScript>()).1;
    assert_eq!(seen(w), 1, "the name answer");
    crate::units::vplates::test_plate::walk(
        &mut w.non_send_resource_mut::<benilla_ui::script::UiScript>(),
        &[MOB],
    );
    assert_eq!(
        plate_seen(w.non_send_resource::<benilla_ui::script::UiScript>()).0,
        1,
        "the next walk binds it"
    );
    // `OBJECT_FIELD_ENTRY` 7.
    w.get_mut::<ObjectStore>(mob)
        .unwrap()
        .0
        .merge(ObjectFields::from_pairs(&[(3, 7)]));
    crate::windows::tooltip::creature_landed(w, 8);
    crate::ui_host::script::live::fire_handler_events(w);
    assert_eq!(seen(w), 1, "another entry's answer");
    crate::windows::tooltip::creature_landed(w, 7);
    crate::ui_host::script::live::fire_handler_events(w);
    assert_eq!(seen(w), 2, "the creature answer");
}

/// A values update that moves a field the base is picked from is stamped in its turn among the
/// packets' plays (`0x73f060`, `0x73f4d9`), another field's is not.
#[test]
fn a_values_update_that_re_picks_takes_its_turn_among_the_emotes() {
    use benilla_protocol::field::{
        FIELD_UNIT_BYTES_1, FIELD_UNIT_CHANNEL_SPELL, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_FLAGS,
        FIELD_UNIT_MOUNTDISPLAYID, FIELD_UNIT_NPC_EMOTESTATE,
    };
    let mut app = world();
    let w = app.world_mut();
    let e = entity(w, MOB).unwrap();
    let values = |field, value| SessionEvent::ObjectValues {
        guid: MOB,
        fields: ObjectFields::from_pairs(&[(field, value)]),
    };
    let wave = || SessionEvent::Emote {
        guid: MOB,
        emote_id: 3,
    };
    let cue = |w: &World| w.get::<crate::units::creature_anim::RepickCue>(e).copied();
    dispatch(w, vec![values(FIELD_UNIT_LEVEL, 10)]);
    dispatch(w, vec![values(FIELD_UNIT_FLAGS, 0x8)]);
    assert_eq!(cue(w), None);
    for (field, value) in [
        (FIELD_UNIT_BYTES_1, 9),
        (FIELD_UNIT_BYTES_1, 0x2_0009),
        (FIELD_UNIT_NPC_EMOTESTATE, 7),
        (FIELD_UNIT_FLAGS, 0x408),
    ] {
        dispatch(w, vec![wave(), values(field, value), wave()]);
        let emotes = w.resource::<Messages<benilla_session::net::EmoteMessage>>();
        let seqs: Vec<u64> = emotes
            .iter_current_update_messages()
            .map(|m| m.seq)
            .collect();
        let [.., before, after] = seqs[..] else {
            panic!("two waves");
        };
        let at = cue(w).expect("stamped");
        let at = at.stand.max(at.always);
        assert!(before < at && at < after, "{before} {at} {after}");
    }
    // Each value in its turn, and whether it re-picks.
    for (field, value, re_picks) in [
        // A channel set runs its kit (`0x73ecf4`), its end the re-pick (`0x73ec64`, `0x73ecdc`).
        (FIELD_UNIT_CHANNEL_SPELL, 5, false),
        (FIELD_UNIT_CHANNEL_SPELL, 6, false),
        (FIELD_UNIT_CHANNEL_SPELL, 0, true),
        (FIELD_UNIT_MOUNTDISPLAYID, 2404, true),
        (FIELD_UNIT_MOUNTDISPLAYID, 0, true),
        // The dead flag's clear alone (`0x73c64b`).
        (FIELD_UNIT_DYNAMIC_FLAGS, 0x20, false),
        (FIELD_UNIT_DYNAMIC_FLAGS, 0x24, false),
        (FIELD_UNIT_DYNAMIC_FLAGS, 0, true),
        // Health back above 0 alone (`0x73f401`-`0x73f434`, `0x73d56a`).
        (FIELD_UNIT_HEALTH, 50, false),
        (FIELD_UNIT_HEALTH, 0, false),
        // The loot flag not at health 0 (`0x73c37c`-`0x73c380`).
        (FIELD_UNIT_FLAGS, 0x8, false),
        (FIELD_UNIT_FLAGS, 0x408, false),
        (FIELD_UNIT_HEALTH, 50, true),
        (FIELD_UNIT_FLAGS, 0x8, true),
    ] {
        let before = cue(w);
        dispatch(w, vec![values(field, value)]);
        assert_eq!(cue(w) != before, re_picks, "{field:#x} = {value:#x}");
    }
    // Our own loot flag re-picks nothing (`0x73c35d`-`0x73c374`), our other fields do.
    let me = entity(w, ME).unwrap();
    let mine = |field, value| SessionEvent::ObjectValues {
        guid: ME,
        fields: ObjectFields::from_pairs(&[(field, value)]),
    };
    let own = |w: &World| w.get::<crate::units::creature_anim::RepickCue>(me).copied();
    dispatch(w, vec![mine(FIELD_UNIT_FLAGS, 0x408)]);
    dispatch(w, vec![mine(FIELD_UNIT_FLAGS, 0x8)]);
    assert_eq!(own(w), None);
    dispatch(w, vec![mine(FIELD_UNIT_NPC_EMOTESTATE, 7)]);
    assert!(own(w).is_some());
}

/// An attack start writes the victim's guid and an attack stop clears it (`0x754ff0`, `0x756770`);
/// neither re-picks the base, our own packets neither.
#[test]
fn an_attack_start_and_an_attack_stop_re_pick_nothing() {
    use crate::units::creature_anim::{Engaged, RepickCue};
    let mut app = world();
    let w = app.world_mut();
    for (attacker, victim) in [(MOB, ME), (ME, MOB)] {
        let e = entity(w, attacker).unwrap();
        dispatch(w, vec![SessionEvent::AttackStart { attacker, victim }]);
        assert_eq!(w.get::<Engaged>(e).map(|e| e.0), Some(victim));
        assert_eq!(w.get::<RepickCue>(e), None, "a start");
        dispatch(
            w,
            vec![SessionEvent::AttackStop {
                attacker,
                victim,
                face_victim: false,
            }],
        );
        assert!(w.get::<Engaged>(e).is_none());
        assert_eq!(w.get::<RepickCue>(e), None, "a stop");
    }
}

/// `0x70bf13`, type mask `0x20`: the despawn anim marks any GameObject, a transport among them.
#[test]
fn a_despawn_anim_marks_a_transport_as_any_gameobject() {
    for guid in [0xF110_0000_0000_0009, 0xF120_0000_0000_0009] {
        let mut app = world();
        let w = app.world_mut();
        dispatch(
            w,
            vec![
                create(guid, EntityKind::GameObject, [5.0; 3], &[]),
                SessionEvent::GameObjectDespawnAnim { guid },
            ],
        );
        let e = entity(w, guid).unwrap();
        let marked = w
            .get::<crate::game_world::go_anim::DespawnAnimAnnounced>(e)
            .is_some();
        assert!(marked, "{guid:#x}");
    }
}

/// A DynamicObject's end animation runs on `SMSG_DESTROY_OBJECT` alone (`0x704a73`): out of range
/// it goes at once (`0x4d72db`).
#[test]
fn only_a_destroy_holds_a_dynamic_object_for_its_decay() {
    const AREA: u64 = 0xF100_0000_0000_0009;
    for destroyed in [true, false] {
        let mut app = world();
        let w = app.world_mut();
        w.init_resource::<Time>();
        dispatch(
            w,
            vec![create(AREA, EntityKind::DynamicObject, [5.0; 3], &[])],
        );
        let e = entity(w, AREA).unwrap();
        let decay = crate::units::entities::dest_fx::decaying_model_for_tests();
        w.spawn((decay, ChildOf(e)));
        // AzerothCore announces a despawn anim ahead of the destroy, which marks a GameObject
        // alone (`0x70bf13`).
        let gone = if destroyed {
            SessionEvent::ObjectDestroyed(AREA)
        } else {
            SessionEvent::ObjectsRemoved(vec![AREA])
        };
        dispatch(
            w,
            vec![SessionEvent::GameObjectDespawnAnim { guid: AREA }, gone],
        );
        assert_eq!(entity(w, AREA), None, "gone to the server's ids at once");
        assert!(w
            .get::<crate::game_world::go_anim::PendingDestroy>(e)
            .is_none());
        assert_eq!(
            w.get::<benilla_world::model_fade::DespawnFade>(e).is_none(),
            destroyed
        );
    }
}
