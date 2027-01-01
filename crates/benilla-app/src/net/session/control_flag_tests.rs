//! The control update's UI half: the flag and its events.

use super::*;
use crate::net::handlers::{dispatch, NetHandlerApp};
use benilla_ui::script::UiScript;

const ME: u64 = 0x7;
const CREATURE: u64 = 0xF130_000C_1A00_A2B4;

/// [`control_flag_half`] as this fixture registers it.
fn on_control(In(ev): In<SessionEvent>, world: &mut World) {
    assert!(matches!(ev, SessionEvent::ClientControl { .. }));
    world.run_system_cached_with(control_flag_half, ev).unwrap();
}

fn control(mover: u64, allow_move: bool) -> SessionEvent {
    SessionEvent::ClientControl { mover, allow_move }
}

/// Each event with `HasFullControl` as its handler reads it, the flag the view lends.
fn fired(app: &mut App, events: Vec<SessionEvent>) -> Vec<String> {
    dispatch(app.world_mut(), events);
    app.world()
        .non_send_resource::<UiScript>()
        .eval("local t = SEEN; SEEN = {}; return t")
        .unwrap()
}

/// The control update for our own unit writes the flag and fires on a change only, in wire
/// order with the flag already written (`0x520fe6`-`0x521021`); another unit's leaves both.
#[test]
fn our_own_control_update_writes_the_flag_and_fires_its_edge() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<ControlFlag>()
        .insert_resource(SelfGuid(Some(ME)))
        .net_handler(SessionEventKind::ClientControl, on_control);
    // Our body held, alive, for `HasFullControl`'s player test.
    let body = benilla_protocol::ObjectFields::from_pairs(&[
        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
    ]);
    let me = app.world_mut().spawn(ObjectStore(body)).id();
    app.insert_resource(GuidIndex([(ME, me)].into()));
    let script = UiScript::new().unwrap();
    script
        .run(
            r#"
            SEEN = {}
            local f = CreateFrame("Frame")
            f:RegisterEvent("PLAYER_CONTROL_LOST")
            f:RegisterEvent("PLAYER_CONTROL_GAINED")
            f:SetScript("OnEvent", function(_, e)
                SEEN[#SEEN + 1] = e .. " " .. tostring(HasFullControl())
            end)
        "#,
        )
        .unwrap();
    app.insert_non_send_resource(script);

    assert!(
        fired(&mut app, vec![control(ME, true)]).is_empty(),
        "boots in control"
    );
    assert_eq!(
        fired(
            &mut app,
            vec![control(ME, false), control(ME, false), control(ME, true)]
        ),
        vec!["PLAYER_CONTROL_LOST nil", "PLAYER_CONTROL_GAINED 1"]
    );
    assert!(
        fired(
            &mut app,
            vec![control(CREATURE, false), control(CREATURE, true)]
        )
        .is_empty(),
        "a unit we drive is not the active player"
    );
    assert!(app.world().resource::<ControlFlag>().0);
}

/// `HasFullControl` refuses while the far-sight bit is set (`0x611622`), which the toggle sets only
/// on a held subject (`0x6e28ff`, `0x6e29b5`) and the immediate clear's release clears (`0x6e2a65`).
#[test]
fn far_sight_through_a_held_subject_takes_full_control() {
    use benilla_protocol::field::FIELD_PLAYER_FARSIGHT;
    const EYE: u64 = 0xF130_0000_0000_0001;
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<ControlFlag>()
        .init_resource::<crate::spell::auto_combat::CombatModeFlags>()
        .insert_resource(SelfGuid(Some(ME)));
    // The engage's combat-mode teardown (`0x6e29c9`) runs on the seam.
    let (tx, _rx) = crossbeam_channel::unbounded();
    app.insert_resource(benilla_session::net::NetCommands(tx))
        .init_resource::<crate::spell::QueuedMeleeSpell>()
        .init_resource::<crate::spell::AutoRepeatActive>()
        .init_resource::<crate::windows::loot::LootState>()
        .init_resource::<crate::windows::loot::LootLatch>()
        .init_resource::<crate::ui_host::script::live::UiEvents>()
        .add_message::<crate::units::creature_anim::SheathRequest>();
    let me = app
        .world_mut()
        .spawn((
            benilla_session::net::SelfPlayer,
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            ])),
        ))
        .id();
    let eye = app.world_mut().spawn_empty().id();
    app.insert_resource(GuidIndex([(ME, me)].into()));
    app.insert_non_send_resource(UiScript::new().unwrap());
    let look = |app: &mut App, subject: u64| {
        let world = app.world_mut();
        let mut store = world.get_mut::<ObjectStore>(me).unwrap();
        store.0.merge(benilla_protocol::ObjectFields::from_pairs(&[
            (FIELD_PLAYER_FARSIGHT, subject as u32),
            (FIELD_PLAYER_FARSIGHT + 1, (subject >> 32) as u32),
        ]));
    };
    let ask = |app: &mut App| {
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval::<String>("return tostring(HasFullControl())")
                .unwrap()
        })
        .unwrap()
    };

    assert_eq!(ask(&mut app), "1");
    look(&mut app, EYE);
    crate::player::far_sight::switch_view(app.world_mut(), true);
    assert_eq!(ask(&mut app), "1", "a subject not held sets no bit");
    app.world_mut()
        .resource_mut::<GuidIndex>()
        .0
        .insert(EYE, eye);
    crate::player::far_sight::switch_view(app.world_mut(), true);
    assert_eq!(ask(&mut app), "nil");
    crate::player::far_sight::release_if_engaged(app.world_mut());
    assert_eq!(ask(&mut app), "1", "the immediate clear ends it");
    crate::player::far_sight::switch_view(app.world_mut(), true);
    assert_eq!(ask(&mut app), "nil", "a fresh engage looks again");
}

/// Our own create after a control loss gives control back with `PLAYER_CONTROL_GAINED`
/// (`0x6e80b6` -> `0x520fe0`); a create while in control, or another player's, fires nothing.
#[test]
fn our_own_create_regains_control_on_the_flags_edge() {
    use benilla_protocol::messages::ObjectType;
    use benilla_protocol::{EntityKind, ObjectFields};
    const OTHER: u64 = 0x8;
    const NEXT: u64 = 0x9;
    let create = |guid| SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Player,
        display_id: None,
        position: [0.0; 3],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: false,
        fields: ObjectFields::from_pairs(&[(benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19)])
            .into_created(ObjectType::Player),
    };
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let script = UiScript::new().unwrap();
    script
        .run(
            r#"
            SEEN = {}
            local f = CreateFrame("Frame")
            f:RegisterEvent("PLAYER_CONTROL_GAINED")
            f:SetScript("OnEvent", function(_, e) SEEN[#SEEN + 1] = e end)
        "#,
        )
        .unwrap();
    app.insert_non_send_resource(script);
    let world = app.world_mut();
    world.resource_mut::<SelfGuid>().0 = Some(ME);
    let seen = |world: &mut World, ev| -> Vec<String> {
        dispatch(world, vec![ev]);
        world
            .non_send_resource::<UiScript>()
            .eval("local t = SEEN; SEEN = {}; return t")
            .unwrap()
    };

    world.resource_mut::<ControlFlag>().0 = false;
    assert!(
        seen(world, create(OTHER)).is_empty(),
        "not the active player"
    );
    assert!(!world.resource::<ControlFlag>().0);
    assert_eq!(seen(world, create(ME)), vec!["PLAYER_CONTROL_GAINED"]);
    assert!(world.resource::<ControlFlag>().0);

    // In control already: the flag holds and nothing fires.
    world.resource_mut::<SelfGuid>().0 = Some(NEXT);
    assert!(seen(world, create(NEXT)).is_empty());
    assert!(world.resource::<ControlFlag>().0);
}

/// A far-sight focus created after the `PLAYER_FARSIGHT` that names it engages from its own init
/// (`0x70538e`): only ours, only a focus, and only the one the field names.
#[test]
fn a_far_sight_focus_engages_as_it_is_created() {
    use benilla_protocol::field::*;
    use benilla_protocol::messages::ObjectType;
    use benilla_protocol::{EntityKind, ObjectFields};
    const FOCUS: u64 = 0xF100_0000_0000_0001;
    const OTHER: u64 = 0x8;
    let create =
        |guid, kind, object: ObjectType, fields: &[(u16, u32)]| SessionEvent::ObjectCreate {
            guid,
            kind,
            display_id: None,
            position: [0.0; 3],
            orientation: 0.0,
            scale: 1.0,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            vehicle: None,
            attack_target: None,
            spawned: false,
            fields: ObjectFields::from_pairs(fields).into_created(object),
        };
    for (case, caster, bytes, named, engages) in [
        ("ours, named", ME, 2, FOCUS, true),
        ("another caster's", OTHER, 2, FOCUS, false),
        ("an area spell", ME, 1, FOCUS, false),
        ("not the one named", ME, 2, FOCUS + 1, false),
    ] {
        let mut app = crate::game_plugins::schedule_tests::headless_client();
        app.insert_non_send_resource(UiScript::new().unwrap());
        let world = app.world_mut();
        world.resource_mut::<SelfGuid>().0 = Some(ME);
        let me = [
            (FIELD_OBJECT_TYPE, 0x19),
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_PLAYER_FARSIGHT, named as u32),
            (FIELD_PLAYER_FARSIGHT + 1, (named >> 32) as u32),
        ];
        dispatch(
            world,
            vec![create(ME, EntityKind::Player, ObjectType::Player, &me)],
        );
        assert!(
            !crate::player::far_sight::engaged(world),
            "{case}: nothing held"
        );
        let focus = [
            (FIELD_OBJECT_TYPE, 0x41),
            (FIELD_DYNAMICOBJECT_CASTER, caster as u32),
            (FIELD_DYNAMICOBJECT_BYTES, bytes),
        ];
        let object = ObjectType::DynamicObject;
        dispatch(
            world,
            vec![create(FOCUS, EntityKind::DynamicObject, object, &focus)],
        );
        assert_eq!(crate::player::far_sight::engaged(world), engages, "{case}");
    }
}

/// Our `PLAYER_FARSIGHT` watch votes 1 only on a held subject (`0x6e502f`); an unheld one takes the
/// immediate clear (`0x6e503b`), which keeps the bit and votes nothing while the field names it
/// (`0x6e28e6`), and 0 takes it with the release's vote of 0. A subject lost under a field that
/// still names it votes nothing from the world update either (`0x4fa76c`).
#[test]
fn the_far_sight_watch_votes_for_held_subjects_only() {
    use benilla_protocol::field::*;
    use benilla_protocol::messages::ObjectType;
    use benilla_protocol::{EntityKind, ObjectFields};
    const EYE: u64 = 0xF130_0000_0000_0001;
    const OTHER: u64 = 0xF130_0000_0000_0002;
    const UNHELD: u64 = 0xF130_0000_0000_0099;
    let create =
        |guid, kind, object: ObjectType, fields: &[(u16, u32)]| SessionEvent::ObjectCreate {
            guid,
            kind,
            display_id: None,
            position: [0.0; 3],
            orientation: 0.0,
            scale: 1.0,
            speeds: None,
            mover: None,
            transport_progress: None,
            transport: None,
            spline: None,
            vehicle: None,
            attack_target: None,
            spawned: false,
            fields: ObjectFields::from_pairs(fields).into_created(object),
        };
    let names = |subject: u64| SessionEvent::ObjectValues {
        guid: ME,
        fields: ObjectFields::from_pairs(&[
            (FIELD_PLAYER_FARSIGHT, subject as u32),
            (FIELD_PLAYER_FARSIGHT + 1, (subject >> 32) as u32),
        ]),
    };
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    app.insert_non_send_resource(UiScript::new().unwrap());
    let (tx, rx) = crossbeam_channel::unbounded();
    app.insert_resource(benilla_session::net::NetCommands(tx));
    let world = app.world_mut();
    world.resource_mut::<SelfGuid>().0 = Some(ME);
    let me = [(FIELD_OBJECT_TYPE, 0x19), (FIELD_UNIT_HEALTH, 100)];
    let unit = [(FIELD_OBJECT_TYPE, 0x9), (FIELD_UNIT_HEALTH, 50)];
    let mut events = vec![create(ME, EntityKind::Player, ObjectType::Player, &me)];
    events.extend([EYE, OTHER].map(|g| create(g, EntityKind::Unit, ObjectType::Unit, &unit)));
    dispatch(world, events);
    let votes = |world: &mut World, events| -> Vec<bool> {
        dispatch(world, events);
        rx.try_iter()
            .filter_map(|c| match c {
                benilla_session::net::ClientCommand::FarSight { engage } => Some(engage),
                _ => None,
            })
            .collect()
    };
    let none: [bool; 0] = [];

    assert_eq!(votes(world, vec![names(UNHELD)]), none, "unheld, bit clear");
    assert_eq!(votes(world, vec![names(0)]), none, "cleared, bit clear");
    assert_eq!(votes(world, vec![names(EYE)]), [true], "held");
    assert_eq!(votes(world, vec![names(UNHELD)]), none, "unheld, bit set");
    assert!(crate::player::far_sight::engaged(world), "the bit stays");
    assert_eq!(votes(world, vec![names(0)]), [false], "cleared");
    assert_eq!(votes(world, vec![names(OTHER)]), [true], "held again");
    dispatch(world, vec![SessionEvent::ObjectDestroyed(OTHER)]);
    crate::player::far_sight::world_update_leg(world);
    assert_eq!(votes(world, vec![]), none, "the named subject gone");
    assert!(crate::player::far_sight::engaged(world), "the bit stays");
}

/// A game start gives control back (`0x52b8a0`), so a session that ended with control lost fires
/// no `PLAYER_CONTROL_GAINED` at the next character's own create.
#[test]
fn a_game_start_regains_control_silently() {
    use benilla_protocol::messages::ObjectType;
    use benilla_protocol::{EntityKind, ObjectFields};
    let mut app = crate::game_plugins::schedule_tests::headless_client();
    let script = UiScript::new().unwrap();
    script
        .run(
            r#"
            SEEN = {}
            local f = CreateFrame("Frame")
            f:RegisterEvent("PLAYER_CONTROL_GAINED")
            f:SetScript("OnEvent", function(_, e) SEEN[#SEEN + 1] = e end)
        "#,
        )
        .unwrap();
    app.insert_non_send_resource(script);
    let world = app.world_mut();
    world.resource_mut::<ControlFlag>().0 = false;
    crate::ui_host::script::initialize_game(world);
    dispatch(
        world,
        vec![
            SessionEvent::Connected {
                self_guid: ME,
                name: "Me".into(),
                billing_time_rested: 0,
                expansion: 2,
                tutorial_flags: None,
                addon_info: None,
            },
            SessionEvent::ObjectCreate {
                guid: ME,
                kind: EntityKind::Player,
                display_id: None,
                position: [0.0; 3],
                orientation: 0.0,
                scale: 1.0,
                speeds: None,
                mover: None,
                transport_progress: None,
                transport: None,
                spline: None,
                vehicle: None,
                attack_target: None,
                spawned: false,
                fields: ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_OBJECT_TYPE,
                    0x19,
                )])
                .into_created(ObjectType::Player),
            },
        ],
    );
    assert!(world.resource::<ControlFlag>().0);
    let seen: Vec<String> = world
        .non_send_resource::<UiScript>()
        .eval("return SEEN")
        .unwrap();
    assert!(seen.is_empty(), "{seen:?}");
}

/// Losing control (`0x52100c`-`0x521021`) clears the cursor before `PLAYER_CONTROL_LOST` fires,
/// and control-gated verbs (`0xbcfb8c`) refuse while control is lost.
#[test]
fn control_loss_clears_cursor_before_event_and_gates_verbs() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<ControlFlag>()
        .insert_resource(SelfGuid(Some(ME)))
        .net_handler(SessionEventKind::ClientControl, on_control);
    let body = benilla_protocol::ObjectFields::from_pairs(&[
        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
    ]);
    let me = app.world_mut().spawn(ObjectStore(body)).id();
    app.insert_resource(GuidIndex([(ME, me)].into()));
    let mut script = UiScript::new().unwrap();
    script
        .run(
            "SEEN = {}
             local f = CreateFrame('Frame')
             f:RegisterEvent('PLAYER_CONTROL_LOST')
             f:SetScript('OnEvent', function(_, e)
                 local kind = GetCursorInfo()
                 SEEN[#SEEN + 1] = e .. ' ' .. tostring(kind)
             end)",
        )
        .unwrap();
    script.set_cursor_for_test(benilla_ui::script::CursorPayload::Money(
        benilla_ui::script::CursorMoney { copper: 100 },
    ));
    app.insert_non_send_resource(script);

    assert_eq!(
        fired(&mut app, vec![control(ME, false)]),
        vec!["PLAYER_CONTROL_LOST nil"]
    );

    // While control is lost, SplitContainerItem / PickupInventoryItem / PickupPetAction /
    // PutItemInBackpack / PutItemInBag refuse.
    let gated: (bool, bool, bool, bool, bool) =
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval(
                "return SplitContainerItem(0, 1, 1) == false, \
                        PickupInventoryItem(1) == false, \
                        PickupPetAction(1) == false, \
                        PutItemInBackpack() == nil, \
                        PutItemInBag(20) == nil",
            )
        })
        .unwrap()
        .unwrap();
    assert_eq!(gated, (true, true, true, true, true));
}
