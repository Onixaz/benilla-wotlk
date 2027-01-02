//! Characterization of the binding verbs' and the input calls' timing (#1392, batch 2): when a
//! binding setter's `UPDATE_BINDINGS` fires, and in which frame a handler's input call reaches the
//! engine, read off the observer's log and the `login_full` tap.

use benilla_protocol::field::{FIELD_PLAYER_BYTES_2, FIELD_UNIT_BYTES_1};
use benilla_protocol::SessionEvent;
use bevy::prelude::{Entity, With};
use crossbeam_channel::Receiver;

use super::characterization_tests::{pin, self_values, Rig, Seen, ME, OBJECT_TYPE_PLAYER};
use crate::player::move_queue::MoveEvent;
use benilla_session::net::ClientCommand;

/// The move events the mover's queue holds, in their order.
pub(super) fn queued(rig: &Rig) -> Vec<MoveEvent> {
    rig.app
        .world()
        .resource::<crate::player::Player>()
        .driven
        .queue
        .events()
        .collect()
}

/// Run `chunk` with the `World` lent, as a script call between frames runs, and what the observer
/// saw inside it.
fn lua(rig: &mut Rig, chunk: &str) -> Vec<Seen> {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(chunk)?;
        s.eval::<Vec<String>>("local t = CHARZ_LOG or {}; CHARZ_LOG = {}; return t")
    })
    .expect("a VM")
    .expect("the chunk runs")
    .iter()
    .map(|l| Seen::parse(l))
    .collect()
}

/// A right click on the world over `pick`, as the OS delivers it: the pick stands under the cursor
/// for the press to take (`0x4fa570` at `0x5fc63f`), then the button's down and up, the up's
/// `TurnOrActionStop` running the default action (`0x4f7880` at `0x5fa68d`).
pub(super) fn right_click(rig: &mut Rig, pick: crate::target::PressPick) {
    click(rig, bevy::input::mouse::MouseButton::Right, pick);
}

/// [`right_click`] with either button.
fn click(rig: &mut Rig, button: bevy::input::mouse::MouseButton, pick: crate::target::PressPick) {
    let world = rig.app.world_mut();
    // The rig's loading cover down, as a live login's is by now ([`uncovered`]).
    let mut screen = world.resource_mut::<crate::ui_host::loading_screen::LoadingScreen>();
    if screen.covering() {
        *screen = crate::ui_host::loading_screen::LoadingScreen::default();
    }
    // The pointer over the world frame, at the window's centre.
    let mut windows =
        world.query_filtered::<&mut bevy::window::Window, bevy::prelude::With<bevy::window::PrimaryWindow>>();
    let mut window = windows.single_mut(world).expect("the window");
    let centre = bevy::math::Vec2::new(window.width(), window.height()) / 2.0;
    window.set_cursor_position(Some(centre));
    world.insert_resource(pick.hovered);
    world.insert_resource(pick.object);
    world.insert_resource(pick.occlusion);
    world.insert_resource(pick.cursor);
    world.insert_resource(pick.attack_fork);
    for state in [
        bevy::input::ButtonState::Pressed,
        bevy::input::ButtonState::Released,
    ] {
        world.write_message(bevy::input::mouse::MouseButtonInput {
            button,
            state,
            window: bevy::prelude::Entity::PLACEHOLDER,
        });
    }
}

/// The sky ahead and a little up, the press pick of a click on no object.
fn sky() -> crate::target::PressPick {
    crate::target::PressPick {
        occlusion: crate::target::PickOcclusion {
            ray: bevy::math::Dir3::new(bevy::math::Vec3::new(0.0, 0.3, -1.0)).ok(),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// The binding setters' signal: each successful bind signals `UPDATE_BINDINGS` inside its own call
/// (`0x5635a0` in `SetBinding`; the command setters share the tail, `0x5635e0` to `0x563940`).
#[test]
fn a_binding_setters_update_bindings() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    rig.take();
    let inside = lua(
        &mut rig,
        r#"SetBinding("F7", "JUMP") SetBindingSpell("F8", "Sprint")"#,
    );
    rig.run(2);
    let after = rig.take();
    assert_eq!(
        pin(&inside, &["UPDATE_BINDINGS"], &[]),
        ["UPDATE_BINDINGS", "UPDATE_BINDINGS"]
    );
    assert_eq!(pin(&after, &["UPDATE_BINDINGS"], &[]), Vec::<String>::new());
}

/// `LoadBindings` of a set into the live one signals `UPDATE_BINDINGS` inside its call (the copy
/// `0x562b80`, called at `0x5640a8`); an override does not (`0x563a90`).
#[test]
fn load_bindings_and_an_override_update_bindings() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    rig.take();
    let inside = lua(&mut rig, "LoadBindings(0)");
    rig.run(2);
    let after = rig.take();
    assert_eq!(pin(&inside, &["UPDATE_BINDINGS"], &[]), ["UPDATE_BINDINGS"]);
    assert_eq!(pin(&after, &["UPDATE_BINDINGS"], &[]), Vec::<String>::new());
    let inside = lua(
        &mut rig,
        r#"SetOverrideBinding(UIParent, false, "F9", "JUMP")"#,
    );
    rig.run(2);
    let after = rig.take();
    assert_eq!(
        pin(&inside, &["UPDATE_BINDINGS"], &[]),
        Vec::<String>::new()
    );
    assert_eq!(pin(&after, &["UPDATE_BINDINGS"], &[]), Vec::<String>::new());
}

/// The world entry's bindings load runs after the addons and their saved variables (`0x52adec`,
/// after `0x52add5`): with both slots in, its finish signals `UPDATE_BINDINGS` (`0x562d4f`) to the
/// loaded files, ahead of `PLAYER_LOGIN`; a `/reload` loads them again and signals again.
#[test]
fn the_world_entry_and_a_reload_signal_update_bindings_to_the_loaded_files() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let order = ["VARIABLES_LOADED", "UPDATE_BINDINGS", "PLAYER_LOGIN"];
    assert_eq!(pin(&rig.take(), &order, &[]), order);
    super::live::with_live_world(rig.app.world_mut(), |s| s.run("ReloadUI()"))
        .unwrap()
        .unwrap();
    rig.run(4);
    assert_eq!(pin(&rig.take(), &order, &[]), order);
}

/// `SitStandOrDescendStart()` from a script sends the stand state inside its call: the setter
/// `0x6dcb40`, called at `0x51b223`, sends before the call returns, with no frame run.
#[test]
fn a_scripts_sit_sends_its_stand_state_inside_the_call() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    stands(&rx);
    lua(&mut rig, "SitStandOrDescendStart()");
    assert_eq!(stands(&rx), 1, "sent inside the call");
    rig.run(1);
    assert_eq!(stands(&rx), 0, "and never again from a frame");
}

/// The sit key aborts a cast movement interrupts before its setter (`0x5fc128` ahead of
/// `0x51b223`), so it sits; a cast movement does not interrupt runs on, and the setter refuses
/// (`0x6dcbcc`).
#[test]
fn a_sit_during_a_cast_sits_only_where_it_cancels_the_cast() {
    // Hearthstone's `InterruptFlags` has the movement bit, Heroic Strike's is 0.
    for (spell_id, sits) in [(8690, 1), (78, 0)] {
        let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
            return;
        };
        rig.run(1);
        stands(&rx);
        let world = rig.app.world_mut();
        let me = world
            .query_filtered::<Entity, With<benilla_session::net::SelfPlayer>>()
            .single(world)
            .expect("our body");
        world.entity_mut(me).insert((
            crate::units::creature_anim::Casting {
                spell_id,
                cast_count: 1,
                until: None,
                listed: true,
                hidden: false,
            },
            crate::units::creature_anim::CastHold {
                anim_id: 51,
                spell_id,
                ranged: false,
                start_anim: None,
                seq: 0,
                play: Default::default(),
            },
        ));
        world
            .resource_mut::<crate::spell::PendingCast>()
            .arm(spell_id, 1);
        lua(&mut rig, "SitStandOrDescendStart()");
        assert_eq!(stands(&rx), sits, "spell {spell_id}");
    }
}

/// The toggle picks off the echoed `UNIT_FIELD_BYTES_1` byte (`0x51b216`), not the local
/// prediction, and the setter compares nothing to the current state (`0x6dcb40`): two calls before
/// the echo both send sitting.
#[test]
fn two_sits_before_the_echo_both_send_sitting() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    stands(&rx);
    lua(
        &mut rig,
        "SitStandOrDescendStart() SitStandOrDescendStart()",
    );
    let sent: Vec<u32> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::StandStateChange { state } => Some(state),
            _ => None,
        })
        .collect();
    assert_eq!(sent, [1, 1]);
}

/// A sit sent again before the echo, with the barber shop opened in between, leaves the shop open:
/// the setter sends (`0x6dcb40`), but its local apply finds the client copy unchanged (`0x6e2b50`,
/// `je 0x6e2bbb`) and skips the side effects, the barber close (`0x6e2bb6`) among them.
#[test]
fn a_repeated_sit_before_the_echo_keeps_the_barber_shop_open() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    stands(&rx);
    lua(&mut rig, "SitStandOrDescendStart()");
    rig.packets(vec![SessionEvent::EnableBarberShop], 1);
    rig.take();
    rx.try_iter().count();
    let inside = lua(&mut rig, "SitStandOrDescendStart()");
    let sent: Vec<u32> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::StandStateChange { state } => Some(state),
            _ => None,
        })
        .collect();
    assert_eq!(sent, [1], "sent again, and no stand-up after a close");
    assert_eq!(
        pin(&inside, &["BARBER_SHOP_CLOSE"], &[]),
        Vec::<String>::new()
    );
    let open = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<i64>("return select('#', GetBarberShopStyleInfo(2))")
    })
    .expect("a VM")
    .expect("the chunk runs");
    assert_ne!(open, 0, "the shop is still open");
}

/// The setter's sit closes an open loot inside its call: its local apply's non-zero leg
/// (`0x6dcb40` -> `0x6e2b30`; `0x71b6b0` at `0x6e2b7a`, `0x523640` at `0x6e2b89`).
#[test]
fn a_sit_while_looting_closes_the_loot_inside_its_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    looting(&mut rig);
    let inside = lua(&mut rig, "SitStandOrDescendStart()");
    assert_eq!(among(&inside, &["LOOT_CLOSED"]), ["LOOT_CLOSED"]);
}

/// `SMSG_STANDSTATE_UPDATE` runs the local apply's non-zero leg in its handler (`0x73f540` ->
/// `0x73f060` -> `0x6e2b30`): a chair's height closes an open loot (`0x6e2b89`) and stops before
/// the barber shop's close (`0x6e2ba3`), and a sit on the ground closes the shop (`0x6e2bb6`), each
/// ahead of the next packet's event.
#[test]
fn a_chair_height_skips_the_barber_close() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    rig.packets(vec![SessionEvent::EnableBarberShop], 1);
    looting(&mut rig);
    let names = [
        "LOOT_CLOSED",
        "BARBER_SHOP_CLOSE",
        "PLAYERBANKBAGSLOTS_CHANGED",
    ];
    let chair = rig.packets(
        vec![
            SessionEvent::StandStateUpdate { state: 5 },
            self_values(&[(FIELD_PLAYER_BYTES_2, 1 << 16)]),
        ],
        1,
    );
    let ground = rig.packets(
        vec![
            SessionEvent::StandStateUpdate { state: 1 },
            self_values(&[(FIELD_PLAYER_BYTES_2, 2 << 16)]),
        ],
        1,
    );
    assert_eq!(
        (among(&chair, &names), among(&ground, &names)),
        (
            vec!["LOOT_CLOSED", "PLAYERBANKBAGSLOTS_CHANGED"],
            vec!["BARBER_SHOP_CLOSE", "PLAYERBANKBAGSLOTS_CHANGED"]
        )
    );
}

/// The stand state sends the tap saw.
fn stands(rx: &Receiver<ClientCommand>) -> usize {
    rx.try_iter()
        .filter(|c| matches!(c, ClientCommand::StandStateChange { .. }))
        .count()
}

/// A handler's `SitStandOrDescendStart()`, whose posture arm passes no hardware gate (`0x51b1d0`),
/// sits inside the call (`0x51b223`): the frame whose packet ran the handler sends the stand state.
#[test]
fn a_handlers_sit_goes_out() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    lua(
        &mut rig,
        r#"local f = CreateFrame("Frame")
           f:RegisterEvent("PLAYERBANKBAGSLOTS_CHANGED")
           f:SetScript("OnEvent", function() SitStandOrDescendStart() end)"#,
    );
    rig.run(1);
    stands(&rx);
    rig.packets(vec![self_values(&[(FIELD_PLAYER_BYTES_2, 1 << 16)])], 1);
    let same_frame = stands(&rx);
    rig.run(1);
    let next_frame = stands(&rx);
    assert_eq!((same_frame, next_frame), (1, 0));
}

/// A clean right click on empty world (the press pick names nothing and has no ray) takes the sky's
/// leg (`0x4f79f6` -> `0x5278c0`), which with no ray to walk clears the cursor in the input pass
/// (`0x527990`), so its `CURSOR_UPDATE` (`0x519280`) lands before the same frame's `OnUpdate`.
#[test]
fn a_right_click_on_empty_world_clears_the_cursor_against_the_frames_on_update() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    lua(
        &mut rig,
        r#"local f = CreateFrame("Frame")
           f:SetScript("OnUpdate", function()
               if CHARZ_TICK then
                   CHARZ_TICK = nil
                   CHARZ_LOG[#CHARZ_LOG + 1] = "ONUPDATE\t\t"
               end
           end)"#,
    );
    rig.run(1);
    rig.take();
    lua(&mut rig, "CHARZ_TICK = true");
    right_click(&mut rig, crate::target::PressPick::default());
    rig.run(1);
    let seen = rig.take();
    assert_eq!(
        pin(&seen, &["ONUPDATE", "CURSOR_UPDATE"], &[]),
        ["CURSOR_UPDATE", "ONUPDATE"]
    );
}

/// A right click on a locked chest in reach casts its opener in the input pass: the button-up's
/// default action (`0x4f7880` at `0x5fa68d`) reaches the object's right click (`0x5277b0` at
/// `0x4f78ea`, then `0x711140`), whose use casts (`0x7118c8`) inside the click, so the cast's send
/// and its raises land before the same frame's `OnUpdate`.
#[test]
fn a_right_click_on_a_locked_chest_casts_its_opener_against_the_frames_on_update() {
    use benilla_protocol::messages::ObjectType;
    use benilla_protocol::{EntityKind, ObjectFields};
    const CHEST: u64 = 0xF110_0004_0000_0031;
    const ENTRY: u32 = 0x400;
    const LOCK: u32 = 77;
    // Opening, a spell whose effect opens a lock.
    const OPENING: u32 = 3365;
    let known = SessionEvent::SpellBook {
        spell_ids: vec![OPENING],
        cooldowns: Vec::new(),
    };
    let Some((mut rig, rx)) = Rig::login_tapped(vec![known], &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let chest = SessionEvent::ObjectCreate {
        guid: CHEST,
        kind: EntityKind::GameObject,
        display_id: None,
        position: [0.0, 0.0, 0.0],
        orientation: 0.0,
        scale: 1.0,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        vehicle: None,
        attack_target: None,
        spawned: true,
        // `OBJECT_FIELD_TYPE`: OBJECT | GAMEOBJECT; `OBJECT_FIELD_ENTRY`; a ready (1) chest (3).
        fields: ObjectFields::from_pairs(&[
            (2, 0x21),
            (3, ENTRY),
            (
                benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1,
                3 << 8 | 1,
            ),
        ])
        .into_created(ObjectType::GameObject),
    };
    rig.packets(vec![chest], 2);
    let mut data = [0i32; 24];
    data[0] = LOCK as i32;
    let world = rig.app.world_mut();
    world
        .resource_mut::<crate::game_world::go_templates::GameObjectTemplates>()
        .insert(ENTRY, 3, 0, "Chest".into(), &data);
    let mut slots = [benilla_formats::LockSlot::default(); benilla_formats::MAX_LOCK_SLOTS];
    slots[0] = benilla_formats::LockSlot {
        key_type: benilla_formats::LOCK_KEY_SPELL,
        index: OPENING,
        skill: 0,
        action: 0,
    };
    world.insert_resource(crate::game_world::go_templates::Locks(
        benilla_formats::LockCatalog::from_rows([(LOCK, slots)]),
    ));
    let entity = world.resource::<benilla_session::net::GuidIndex>().0[&CHEST];
    lua(
        &mut rig,
        r#"local f = CreateFrame("Frame")
           f:SetScript("OnUpdate", function()
               if CHARZ_TICK then
                   CHARZ_TICK = nil
                   CHARZ_LOG[#CHARZ_LOG + 1] = "ONUPDATE\t\t"
               end
           end)"#,
    );
    rig.run(1);
    rig.take();
    rx.try_iter().for_each(drop);
    lua(&mut rig, "CHARZ_TICK = true");
    right_click(
        &mut rig,
        crate::target::PressPick {
            object: crate::target::HoveredObject {
                target: Some(entity),
                guid: Some(CHEST),
                distance: 3.0,
            },
            cursor: crate::target::WorldCursor {
                kind: crate::target::cursor_mode::CursorKind::Interact,
                unable: false,
            },
            ..Default::default()
        },
    );
    rig.run(1);
    let seen = rig.take();
    let casts: Vec<(u32, u64)> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::CastSpellGameObject {
                spell_id, go_guid, ..
            } => Some((spell_id, go_guid)),
            _ => None,
        })
        .collect();
    assert_eq!(
        casts,
        [(OPENING, CHEST)],
        "the opener's cast goes out in the click's frame"
    );
    assert_eq!(
        pin(&seen, &["ONUPDATE", "UNIT_SPELLCAST_SENT"], &[]),
        ["UNIT_SPELLCAST_SENT player Opening  Chest", "ONUPDATE"]
    );
}

/// With Click to Move on and an empty cursor, a right click on the sky walks along the ray
/// (`0x527951`) and returns before the clear: no `CURSOR_UPDATE`. A held payload refuses the walk
/// (`0x5278d5`, `0x52791b`) and the clear runs (`0x527990`), before the frame's `OnUpdate`.
#[test]
fn a_click_to_move_right_click_on_the_sky_walks_only_with_an_empty_cursor() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    lua(
        &mut rig,
        r#"SetCVar("AutoInteract", "1")
           local f = CreateFrame("Frame")
           f:SetScript("OnUpdate", function()
               if CHARZ_TICK then
                   CHARZ_TICK = nil
                   CHARZ_LOG[#CHARZ_LOG + 1] = "ONUPDATE		"
               end
           end)"#,
    );
    rig.run(1);
    let mut seen = Vec::new();
    for held in [false, true] {
        rig.take();
        if held {
            rig.app
                .world_mut()
                .non_send_resource_mut::<benilla_ui::script::UiScript>()
                .set_cursor_for_test(benilla_ui::script::CursorPayload::Spell(
                    benilla_ui::script::CursorSpell {
                        book_slot: 1,
                        book_type: "spell".into(),
                        spell_id: 133,
                        texture: None,
                        passive: false,
                    },
                ));
        }
        lua(&mut rig, "CHARZ_TICK = true");
        right_click(&mut rig, sky());
        rig.run(1);
        let walking = rig
            .app
            .world()
            .resource::<crate::player::Approach>()
            .active();
        rig.app
            .world_mut()
            .resource_mut::<crate::player::Approach>()
            .stop();
        let events = pin(&rig.take(), &["ONUPDATE", "CURSOR_UPDATE"], &[]);
        seen.push((held, walking, events));
    }
    assert_eq!(
        seen,
        [
            (false, true, vec!["ONUPDATE".to_string()]),
            (true, false, vec!["CURSOR_UPDATE".into(), "ONUPDATE".into()]),
        ]
    );
}

/// [`HELD`] made the target, its event behind us.
fn target_held(rig: &mut Rig) {
    let world = rig.app.world_mut();
    let target = world.resource::<benilla_session::net::GuidIndex>().0[&HELD];
    *world.resource_mut::<crate::target::Selection>() = crate::target::Selection {
        target: Some(target),
        guid: Some(HELD),
        ..Default::default()
    };
    rig.run(1);
    rig.take();
}

/// A left click with `payload` held, and what it did: the cursor's and the target's events in their
/// order, whether the payload stayed, and the target after.
fn left_click_holding(
    rig: &mut Rig,
    payload: benilla_ui::script::CursorPayload,
    pick: crate::target::PressPick,
) -> (Vec<String>, bool, Option<u64>) {
    rig.app
        .world_mut()
        .non_send_resource_mut::<benilla_ui::script::UiScript>()
        .set_cursor_for_test(payload);
    click(rig, bevy::input::mouse::MouseButton::Left, pick);
    rig.run(1);
    let events = pin(
        &rig.take(),
        &["CURSOR_UPDATE", "PLAYER_TARGET_CHANGED"],
        &[],
    );
    let world = rig.app.world();
    let kept = world
        .non_send_resource::<benilla_ui::script::UiScript>()
        .cursor_payload()
        .is_some();
    let after = world.resource::<crate::target::Selection>().guid;
    (events, kept, after)
}

/// The target ahead of a [`left_click_holding`], made by [`target_held`].
const HELD: u64 = 0x51;
/// The unit it clicks.
const CLICKED: u64 = 0x52;

/// Logged in with [`HELD`] and [`CLICKED`] in view.
fn two_units() -> Option<Rig> {
    let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER])?;
    let npc = super::characterization_tests::npc_create;
    rig.packets(vec![npc(HELD, 0), npc(CLICKED, 0)], 2);
    Some(rig)
}

fn on_unit(rig: &Rig) -> crate::target::PressPick {
    crate::target::PressPick {
        hovered: crate::target::Hovered {
            target: Some(
                rig.app
                    .world()
                    .resource::<benilla_session::net::GuidIndex>()
                    .0[&CLICKED],
            ),
            guid: Some(CLICKED),
            distance: 6.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn on_terrain() -> crate::target::PressPick {
    crate::target::PressPick {
        occlusion: crate::target::PickOcclusion {
            distance: 10.0,
            point: Some(bevy::math::Vec3::new(0.0, 0.0, -10.0)),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn merchant_row() -> benilla_ui::script::CursorPayload {
    benilla_ui::script::CursorPayload::Merchant(benilla_ui::script::CursorMerchantItem {
        item_id: 159,
        row: 0,
        texture: None,
    })
}

fn bar_slot(kind: u8, action: u32) -> benilla_ui::script::CursorPayload {
    benilla_ui::script::CursorPayload::Action(benilla_ui::script::CursorAction {
        src_slot: 1,
        kind,
        action,
        texture: None,
    })
}

/// A left click on a unit clears a held virtual item (`0x527873` -> `0x527880`), then selects
/// (`0x527898` -> `0x5274f0`). On plain ground and on the sky the click is the sky's, terrain being
/// out of a payload's pick (`0x4f76ae`, `0x4f9d83`): it clears (`0x527990`) and, the cursor held on
/// entry (`0x5278d5`), keeps the target (`0x5279c9`). A bar slot's spell is no virtual item and
/// stays over a unit.
#[test]
fn a_left_click_clears_a_virtual_item_ahead_of_its_select() {
    let Some(mut rig) = two_units() else {
        return;
    };
    let unit = on_unit(&rig);
    let bank_item =
        benilla_ui::script::CursorPayload::GuildBankItem(benilla_ui::script::CursorGuildBankItem {
            tab: 0,
            slot: 0,
            item_id: 159,
            texture: None,
            link: None,
            split: None,
        });
    for (name, payload) in [
        ("vendor row", merchant_row()),
        ("bar item", bar_slot(0x80, 159)),
        ("guild bank item", bank_item),
    ] {
        target_held(&mut rig);
        assert_eq!(
            left_click_holding(&mut rig, payload.clone(), unit),
            (
                vec!["CURSOR_UPDATE".into(), "PLAYER_TARGET_CHANGED".into()],
                false,
                Some(CLICKED)
            ),
            "{name}, unit"
        );
        for (place, pick) in [("ground", on_terrain()), ("sky", sky())] {
            target_held(&mut rig);
            assert_eq!(
                left_click_holding(&mut rig, payload.clone(), pick),
                (vec!["CURSOR_UPDATE".into()], false, Some(HELD)),
                "{name}, {place}"
            );
        }
    }
    target_held(&mut rig);
    assert_eq!(
        left_click_holding(&mut rig, bar_slot(0, 133), unit),
        (vec!["PLAYER_TARGET_CHANGED".into()], true, Some(CLICKED)),
        "bar spell, unit"
    );
}

/// Under a pending location cast the ground click is terrain's: it clears a virtual item
/// (`0x52783d` -> `0x52784a`), then the cast binds (`0x52737a` -> `0x80c340`).
#[test]
fn a_location_casts_left_click_clears_a_virtual_item_too() {
    let Some(mut rig) = two_units() else {
        return;
    };
    rig.app
        .world_mut()
        .resource_mut::<crate::spell::SpellTargeting>()
        .enter(10, crate::spell::CastCommit::Spell, 0x40);
    target_held(&mut rig);
    assert_eq!(
        left_click_holding(&mut rig, merchant_row(), on_terrain()),
        (vec!["CURSOR_UPDATE".into()], false, Some(HELD))
    );
    assert!(
        !rig.app
            .world()
            .resource::<crate::spell::SpellTargeting>()
            .active(),
        "the click bound the cast"
    );
}

/// A focused plate's left click runs the unit's straight (`0x4f78db` -> `0x5274f0`), past the
/// object leg's clear, so it selects and keeps a virtual item.
#[test]
fn a_plates_left_click_keeps_a_virtual_item() {
    let Some(mut rig) = two_units() else {
        return;
    };
    target_held(&mut rig);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        crate::units::vplates::test_plate::walk(s, &[CLICKED]);
        s.resolve();
        s.pick_nameplate_focus((500.0, 384.0), None, false);
        assert_eq!(s.nameplate_focus(), Some(CLICKED), "fixture: the plate");
    })
    .expect("a VM");
    let unit = on_unit(&rig);
    assert_eq!(
        left_click_holding(&mut rig, merchant_row(), unit),
        (vec!["PLAYER_TARGET_CHANGED".into()], true, Some(CLICKED))
    );
}

/// A charmed player's left click is the sky's (`0x4f78b8` -> `0x4f7a0e`): it clears a held payload
/// (`0x527990`) and, the cursor held on entry (`0x5278d5`), keeps the target (`0x5279c9`).
#[test]
fn a_charmed_players_left_click_clears_the_cursor_and_keeps_the_target() {
    let Some(mut rig) = two_units() else {
        return;
    };
    let me = rig
        .app
        .world_mut()
        .query_filtered::<bevy::prelude::Entity, bevy::prelude::With<benilla_session::net::SelfPlayer>>()
        .single(rig.app.world())
        .unwrap();
    rig.app
        .world_mut()
        .get_mut::<benilla_session::net::ObjectStore>(me)
        .unwrap()
        .0
        .merge(benilla_protocol::messages::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_CHARMEDBY,
            0x77,
        )]));
    let unit = on_unit(&rig);
    for payload in [merchant_row(), bar_slot(0, 133)] {
        target_held(&mut rig);
        assert_eq!(
            left_click_holding(&mut rig, payload.clone(), unit),
            (vec!["CURSOR_UPDATE".into()], false, Some(HELD)),
            "{payload:?}"
        );
    }
}

/// Feign death's refused sync holds the stop (`0x73c620`) and its clear syncs nothing (`0x73c5f7`),
/// but a Click to Move walk begun after it walks at once: the walk's start (`0x72ecf0` at
/// `0x731edc`) sets its input bit, whose change syncs the mover (`0x5fbe10` at `0x72ed0b`, the sync
/// at `0x5fbe64`), then its own move start closes an open loot (`0x72e5d0` at `0x72ed2d`,
/// `0x523640` at `0x72e653`).
#[test]
fn a_click_to_move_walk_after_a_feign_walks_at_once() {
    use benilla_protocol::field::FIELD_UNIT_FLAGS_2;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(1);
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .end_settle(true, 0.0);
    rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS_2, 0x1)])], 1);
    rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS_2, 0)])], 1);
    let halted = rig
        .app
        .world()
        .resource::<crate::player::Player>()
        .synced
        .started()
        == [0; 4];
    looting(&mut rig);
    lua(&mut rig, r#"SetCVar("AutoInteract", "1")"#);
    rx.try_iter().count();
    right_click(&mut rig, sky());
    rig.run(4);
    let seen = rig.take();
    assert!(halted, "the feign's refused sync holds the stop");
    assert_eq!(
        (
            among(&seen, &["LOOT_CLOSED"]),
            moves(&rx).contains(&benilla_session::net::MoveKind::StartForward)
        ),
        (vec!["LOOT_CLOSED"], true)
    );
}

/// The UI shutdown's tracking clear with its stop leg (`0x528f00` -> `0x7272c0(0, 1)` at
/// `0x528fdf`) ends a Click to Move walk as well as a follow: the approach goes and the walk's bit
/// is cleared by its stop (`0x71aee0` at `0x727397`) inside the call.
#[test]
fn the_ui_shutdown_ends_a_click_to_move_walk_inside_its_call() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(1);
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .end_settle(true, 0.0);
    lua(&mut rig, r#"SetCVar("AutoInteract", "1")"#);
    right_click(&mut rig, sky());
    rig.run(4);
    assert!(
        moves(&rx).contains(&benilla_session::net::MoveKind::StartForward),
        "the walk is under way"
    );
    crate::frames::follow::cancel_at_shutdown(rig.app.world_mut());
    let world = rig.app.world();
    assert_eq!(
        (
            world.resource::<crate::player::Approach>().active(),
            world.resource::<crate::player::Player>().auto_forward(),
        ),
        (false, false)
    );
}

/// A lent call's binding functions act inside the call: the sheath toggle sets the state there
/// (`0x6e23a0` at `0x51a6d1`), the zoom moves the camera's target there (`0x5ff950` at
/// `0x60182d`), and a key's body (the binding execute, with the `World` lent as the
/// binding pass lends it) sets its bit with its Start (`0x5fa170`), whose sync owes the movement
/// idle its resync (`0x5fbbc0` at `0x5fc234`), and clears it with its Stop (`0x5fa450`), each
/// before the call returns, with no call recorded unlent.
#[test]
fn a_lent_binding_call_against_the_binding_pass() {
    use crate::runtime::bindings::{BindingsState, Input};
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    let body = armed(&mut rig);
    let target = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::player::CameraControl>()
            .target_distance()
    };
    let before = target(&rig);
    lua(&mut rig, "ToggleSheath() CameraZoomIn(2)");
    let sheathed_in_call = rig
        .app
        .world()
        .get::<crate::units::creature_anim::AnimDriver>(body)
        .and_then(|d| d.sheath_state())
        == Some(1);
    let zoomed_in_call = target(&rig) < before;
    let key = |rig: &mut Rig, down: bool| {
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.execute_binding("MOVEFORWARD", down)
        })
        .expect("a VM")
        .expect("the body runs")
    };
    assert!(key(&mut rig, true));
    let start_in_call = rig
        .app
        .world()
        .resource::<BindingsState>()
        .pressed(Input::MoveForward);
    let resync_owed = queued(&rig) == [MoveEvent::Start { forward: true }];
    assert!(key(&mut rig, false));
    let stop_in_call = !rig
        .app
        .world()
        .resource::<BindingsState>()
        .pressed(Input::MoveForward);
    assert!(
        rig.app
            .world_mut()
            .non_send_resource_mut::<benilla_ui::script::UiScript>()
            .take_script_calls()
            .is_empty(),
        "no call recorded unlent"
    );
    assert_eq!(
        (
            sheathed_in_call,
            zoomed_in_call,
            start_in_call,
            resync_owed,
            stop_in_call
        ),
        (true, true, true, true, true)
    );
}

/// An open loot with `F6` bound to `MOVEBACKWARD`: the corpse's window shown, the observer cleared.
pub(super) fn looting(rig: &mut Rig) {
    use benilla_protocol::field::FIELD_UNIT_HEALTH;
    const CORPSE: u64 = 0x0000_0000_0000_0888;
    rig.packets(
        vec![super::characterization_tests::player_create_with(
            CORPSE,
            &[(FIELD_UNIT_HEALTH, 0)],
        )],
        2,
    );
    rig.app
        .world_mut()
        .resource_mut::<crate::frames::loot::LootLatch>()
        .0 = Some(CORPSE);
    let open = rig.packets(
        vec![SessionEvent::LootResponse {
            guid: CORPSE,
            loot_type: 1,
            gold: 250,
            items: Vec::new(),
        }],
        3,
    );
    assert_eq!(pin(&open, &["LOOT_OPENED"], &[]), ["LOOT_OPENED 0"]);
    lua(rig, r#"SetBinding("F6", "MOVEBACKWARD")"#);
    rig.take();
}

/// A movement key's press closes an open loot in its move start (`0x72e5d0` -> `0x523640` at
/// `0x72e653`), which the binding's verb runs in its mover sync inside the key's input pass
/// (`0x5fc290` -> `0x5fbbc0` at `0x5fc2c4`): `LOOT_CLOSED` fires ahead of the event of a packet the same frame dispatches.
#[test]
fn a_move_key_closes_the_loot_ahead_of_a_same_frame_packets_event() {
    let Some((mut rig, _rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    looting(&mut rig);
    super::frame_order_characterization_tests::key_code(&mut rig, bevy::prelude::KeyCode::F6, true);
    let seen = rig.packets(vec![self_values(&[(FIELD_PLAYER_BYTES_2, 1 << 16)])], 1);
    assert_eq!(
        pin(&seen, &["LOOT_CLOSED", "PLAYERBANKBAGSLOTS_CHANGED"], &[]),
        ["LOOT_CLOSED", "PLAYERBANKBAGSLOTS_CHANGED"]
    );
}

/// A key's body with the `World` lent, as the binding pass runs it, and what the observer saw
/// inside it.
pub(super) fn key_body(rig: &mut Rig, command: &str) -> Vec<Seen> {
    key_event(rig);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        assert!(s.execute_binding(command, true)?);
        s.eval::<Vec<String>>("local t = CHARZ_LOG or {}; CHARZ_LOG = {}; return t")
    })
    .expect("a VM")
    .expect("the body runs")
    .iter()
    .map(|l| Seen::parse(l))
    .collect()
}

/// A key event's time stored as its dispatch stores it, the clock read as the pass takes it
/// (`0x868d77`, `0xb499a4` at `0x4943e2`), for a body the test runs as that key's.
pub(super) fn key_event(rig: &mut Rig) {
    let world = rig.app.world_mut();
    let now = crate::runtime::async_clock::now(world);
    world
        .resource_mut::<crate::runtime::async_clock::InputEventTime>()
        .0 = now;
}

/// A move key's body closes the loot inside its call (`0x5fc290` -> `0x5fbbc0` at `0x5fc2c4` ->
/// `0x72e5d0` -> `0x523640` at `0x72e653`).
#[test]
fn a_move_keys_body_closes_the_loot_inside_its_call() {
    let Some((mut rig, _rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    looting(&mut rig);
    let inside = key_body(&mut rig, "MOVEBACKWARD");
    rig.run(1);
    let after = rig.take();
    assert_eq!(
        (
            pin(&inside, &["LOOT_CLOSED"], &[]),
            pin(&after, &["LOOT_CLOSED"], &[])
        ),
        (vec!["LOOT_CLOSED".to_string()], Vec::<String>::new())
    );
}

/// A move key's body clears the AFK mark inside its call: the verb's mover sync (`0x5fc200` ->
/// `0x5fbbc0` at `0x5fc234`) reaches the move emitter's unforced clear (`0x5faf49`).
#[test]
fn a_move_keys_body_clears_afk_inside_its_call() {
    let Some((mut rig, _rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    rig.app
        .world_mut()
        .resource_mut::<crate::frames::chat::away::AfkMirror>()
        .0 = 1;
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.execute_binding("MOVEFORWARD", true)
    })
    .expect("a VM")
    .expect("the body runs");
    let in_call = !rig
        .app
        .world()
        .resource::<crate::frames::chat::away::AfkMirror>()
        .is_afk();
    rig.run(1);
    let after = !rig
        .app
        .world()
        .resource::<crate::frames::chat::away::AfkMirror>()
        .is_afk();
    assert_eq!((in_call, after), (true, true));
}

/// A move key's body stands a seated player inside its call: the mover sync's move emitter stands
/// before it moves (`0x5faf05`), sending the stand state then.
#[test]
fn a_move_keys_body_stands_inside_its_call() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    lua(&mut rig, "SitStandOrDescendStart()");
    rig.run(1);
    stands(&rx);
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.execute_binding("MOVEFORWARD", true)
    })
    .expect("a VM")
    .expect("the body runs");
    let in_call = stands(&rx);
    rig.run(1);
    assert_eq!((in_call, stands(&rx)), (1, 0));
}

/// Our body as the sheath toggle reads it: a model's driver and a sword in the main hand.
pub(super) fn armed(rig: &mut Rig) -> bevy::prelude::Entity {
    use bevy::prelude::{Entity, With};
    let world = rig.app.world_mut();
    let body = world
        .query_filtered::<Entity, With<benilla_session::net::Embodied>>()
        .single(world)
        .expect("our body");
    world.entity_mut(body).insert((
        crate::units::creature_anim::AnimDriver::default(),
        crate::units::creature_anim::Wielded {
            main: Some((2, 7)),
            main_sheath: 3,
            ..Default::default()
        },
    ));
    body
}

/// The sheath states the tap saw sent.
fn sheaths(rx: &Receiver<ClientCommand>) -> Vec<u32> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::SetSheathed { state } => Some(state),
            _ => None,
        })
        .collect()
}

/// The move packets' kinds the tap saw.
pub(super) fn moves(rx: &Receiver<ClientCommand>) -> Vec<benilla_session::net::MoveKind> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::Move { kind, .. } => Some(kind),
            _ => None,
        })
        .collect()
}

/// A wheel notch on `MOVEFORWARD`: the binding pass hands the notch's press and release to the
/// dispatch back to back (`isDown` 1 then 0), so `MoveForwardStart` and `MoveForwardStop` run in
/// one input pass; each queues its event inside its call (`0x6ecb50` at `0x72e669`, `0x6ecde0` at
/// `0x5faed9`), and the movement idle sends both, `START_FORWARD` then `STOP` (`0x6ef860` at
/// `0x6f0b58`).
#[test]
fn a_wheel_notch_on_move_forward_sends_its_start_then_its_stop() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(2);
    lua(&mut rig, r#"SetBinding("MOUSEWHEELUP", "MOVEFORWARD")"#);
    rig.run(1);
    rx.try_iter().count();
    // One notch up, over the world.
    rig.app
        .world_mut()
        .write_message(bevy::input::mouse::MouseWheel {
            unit: bevy::input::mouse::MouseScrollUnit::Line,
            x: 0.0,
            y: 1.0,
            window: bevy::prelude::Entity::PLACEHOLDER,
        });
    rig.run(1);
    let over_ui = rig.app.world().resource::<super::PointerOverUi>().0;
    assert!(!over_ui, "the pointer is over the world");
    assert_eq!(
        moves(&rx),
        [
            benilla_session::net::MoveKind::StartForward,
            benilla_session::net::MoveKind::Stop
        ]
    );
}

/// A notch over the stock interface with the pointer on `PlayerFrame`, a button with no
/// `OnMouseWheel`: 12340's walk passes it (`0x48fdb0`) and the world frame runs the binding
/// (`0x4f5cce`); over the quest log's list, whose scroll frame has one, no binding runs.
#[test]
fn a_wheel_notch_binds_over_a_stock_frame_with_no_wheel_script() {
    let Some((mut rig, _rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    lua(
        &mut rig,
        r#"zooms = 0 hooksecurefunc("CameraZoomIn", function() zooms = zooms + 1 end)
        ShowUIPanel(QuestLogFrame) QuestLogScrollFrame:Show()"#,
    );
    rig.run(2);
    let mut notch_over = |frame: &str| {
        let (x, y) = super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<(f32, f32)>(&format!(
                "local s = {frame}:GetEffectiveScale() local x, y = {frame}:GetCenter() \
                 zooms = 0 return x * s, y * s"
            ))
        })
        .expect("a VM")
        .expect("the frame has a rect");
        let world = rig.app.world_mut();
        let mut windows = world.query_filtered::<&mut bevy::window::Window, bevy::prelude::With<bevy::window::PrimaryWindow>>();
        let mut window = windows.single_mut(world).expect("the window");
        let (height, seam) = (window.height(), super::seam_scale(window.height()));
        window.set_cursor_position(Some(bevy::math::Vec2::new(x * seam, height - y * seam)));
        world.write_message(bevy::input::mouse::MouseWheel {
            unit: bevy::input::mouse::MouseScrollUnit::Line,
            x: 0.0,
            y: 1.0,
            window: bevy::prelude::Entity::PLACEHOLDER,
        });
        rig.run(1);
        let over_ui = rig.app.world().resource::<super::PointerOverUi>().0;
        assert!(over_ui, "the pointer is over {frame}");
        super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<i64>("return zooms"))
            .expect("a VM")
            .expect("the count reads")
    };
    assert_eq!(notch_over("PlayerFrame"), 1);
    assert_eq!(notch_over("QuestLogScrollFrame"), 0);
}

/// Two starts in one pass each queue inside their own key's dispatch, at the time the pass stamped
/// that key with as it took it (`0x868d77` stored at `0x868da9`, handed to the key handler at
/// `0x868dfb`, written to `0xb499a4` at `0x4943e2` and read at `0x5fc216`; `0x6ec090`), so they go
/// out in call order, against the axis order a key sample would send them in, each message at its
/// key's time on the packet clock: the update runs the executor at each event's time (`0x6f0a5e`,
/// `0x6ef860` -> `0x7413f0` -> `0x71f0c0`). The pass takes the second key only once the first's
/// dispatch, its binding body included (`0x563150` at `0x4f6b56`), has returned (`0x869f3f`-
/// `0x869fb6`): the first body holds that dispatch 20 ms on the wall clock, so the second key's
/// time is that much past the first's and past the frame's clock read.
#[test]
fn two_starts_in_one_pass_go_out_in_call_order_at_their_keys_stamps() {
    const HOLD_MS: u32 = 20;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::Automatic);
    lua(
        &mut rig,
        &format!(
            r#"SetBinding("F6", "STRAFELEFT") SetBinding("F7", "MOVEFORWARD")
            hooksecurefunc("StrafeLeftStart", function()
                local t = debugprofilestop()
                while debugprofilestop() - t < {HOLD_MS} do end
            end)"#
        ),
    );
    rig.run(2);
    // The rig streams no ground, so its settle hold, which runs every event at the update's own
    // time, is let go.
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .settling = false;
    rx.try_iter().count();
    use bevy::prelude::KeyCode;
    for key in [KeyCode::F6, KeyCode::F7] {
        super::frame_order_characterization_tests::key_code(&mut rig, key, true);
    }
    rig.run(1);
    let frame_ms = rig
        .app
        .world()
        .resource::<bevy::time::Time<bevy::time::Real>>()
        .elapsed()
        .as_millis() as u32;
    let stored = rig
        .app
        .world()
        .resource::<crate::runtime::async_clock::InputEventTime>()
        .0;
    let sent: Vec<_> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::Move { kind, time, .. } => Some((kind, time)),
            _ => None,
        })
        .collect();
    use benilla_session::net::MoveKind::{StartForward, StartStrafeLeft};
    assert_eq!(
        sent.iter().map(|s| s.0).collect::<Vec<_>>(),
        [StartStrafeLeft, StartForward],
        "exactly the two events, in call order: {sent:?}"
    );
    let times: Vec<u32> = sent.iter().map(|s| s.1.expect("a call's time")).collect();
    // Bounded on both sides: a time that ran back wraps far past the upper bound.
    let gap = times[1].wrapping_sub(times[0]);
    assert!(
        (HOLD_MS - 1..10_000).contains(&gap),
        "the second key taken after the first's whole dispatch, never running back: {times:?}"
    );
    let past = stored.wrapping_sub(frame_ms);
    assert!(
        (HOLD_MS - 1..10_000).contains(&past),
        "the store keeps the last key's time, past the frame's clock: {stored} vs {frame_ms}"
    );
}

/// `ToggleSheath()` sets the sheath inside its call (`0x6e23a0` at `0x51a6d1`), through the setter
/// that commits the state and sends `CMSG_SETSHEATHED` there (`0x736d30`): the read after the call
/// sees the drawn sword and the tap has the packet before the call returns. A second toggle in the
/// same chunk finds the draw the first started on the bones and makes no call (`0x6e23a0`), so
/// one packet goes, never two of the same state; the frame after sends nothing more.
#[test]
fn toggle_sheath_sets_and_sends_inside_its_call() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    let body = armed(&mut rig);
    rx.try_iter().count();
    lua(&mut rig, "ToggleSheath() ToggleSheath()");
    let sent = sheaths(&rx);
    let state = rig
        .app
        .world()
        .get::<crate::units::creature_anim::AnimDriver>(body)
        .and_then(|d| d.sheath_state());
    assert_eq!((sent, state), (vec![1], Some(1)));
}

/// The toggle's ranged candidate is cleared for a class flagged `0x8` (`0x6e2565`-`0x6e2586`): with
/// only the ranged slot filled a paladin's press makes no call, a warrior's draws it.
#[test]
fn a_relic_class_never_toggles_to_the_ranged_state() {
    use benilla_protocol::field::FIELD_UNIT_BYTES_0;
    for (class, want) in [(2u32, vec![]), (1, vec![2])] {
        let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
            return;
        };
        rig.run(1);
        let body = armed(&mut rig);
        let world = rig.app.world_mut();
        world
            .entity_mut(body)
            .insert(crate::units::creature_anim::Wielded {
                ranged: Some((4, 7)),
                ..Default::default()
            });
        world
            .get_mut::<benilla_session::net::ObjectStore>(body)
            .expect("our fields")
            .0
            .merge(benilla_protocol::ObjectFields::from_pairs(&[(
                FIELD_UNIT_BYTES_0,
                class << 8,
            )]));
        rx.try_iter().count();
        lua(&mut rig, "ToggleSheath()");
        assert_eq!(sheaths(&rx), want, "class {class}");
    }
}

/// `JumpOrAscendStart()` jumps inside its call (`0x5fbf80`): the stand, the AFK clear and the jump
/// start, which closes the loot there (`0x72eb80` -> `0x523640` at `0x72ebd2`) and queues the
/// jump's event (`0x6ecc20` -> `0x6ec090`), so no packet leaves in the call; the movement idle's
/// update sends it (`0x6ef860` at `0x6f0b58`).
#[test]
fn a_jump_closes_the_loot_inside_its_call_and_queues_its_event() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    looting(&mut rig);
    rx.try_iter().count();
    let inside = key_body(&mut rig, "JUMP");
    let owed = queued(&rig) == [MoveEvent::Jump];
    assert_eq!(
        (pin(&inside, &["LOOT_CLOSED"], &[]), owed, moves(&rx)),
        (vec!["LOOT_CLOSED".to_string()], true, Vec::new())
    );
}

/// The jump and the walk toggle act on the mover the global names (`0x5fbf80`, `0x5faae0`): with
/// none (`0x5fbfa6`, `0x5fab14`) they queue nothing, and a mover not our own body jumps as ours
/// does.
#[test]
fn the_jump_and_the_walk_toggle_act_on_the_mover_the_global_names() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(2);
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .settling = false;
    let global = |rig: &mut Rig, g: u64| {
        rig.app
            .world_mut()
            .insert_resource(crate::units::vehicle::MoverGlobal(g));
    };
    global(&mut rig, 0);
    key_body(&mut rig, "JUMP");
    key_body(&mut rig, "TOGGLERUN");
    assert_eq!(queued(&rig), [], "no mover, nothing queued");
    global(&mut rig, ME);
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .foreign_mover = Some(0xF130_0000_0000_0BB0);
    key_body(&mut rig, "JUMP");
    assert_eq!(queued(&rig), [MoveEvent::Jump], "the mover jumps");
}

/// `ToggleAutoRun()` flips the autorun bit and syncs inside its call (`0x5fc190`, the sync at
/// `0x5fc1ea`): the forward channel's start closes the loot there (`0x72e5d0` -> `0x523640` at
/// `0x72e653`), and its move start waits on the mover's queue for the movement idle.
#[test]
fn toggle_autorun_starts_the_run_inside_its_call() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    looting(&mut rig);
    rx.try_iter().count();
    let inside = key_body(&mut rig, "TOGGLEAUTORUN");
    let autorun = rig.app.world().resource::<crate::player::Player>().autorun;
    let owed = queued(&rig) == [MoveEvent::Start { forward: true }];
    assert_eq!(
        (
            pin(&inside, &["LOOT_CLOSED"], &[]),
            autorun,
            owed,
            moves(&rx)
        ),
        (vec!["LOOT_CLOSED".to_string()], true, true, Vec::new())
    );
}

/// `ToggleRun()` queues the walk toggle's event inside its call (`0x71ae50` -> `0x6ecf10`), which
/// the movement idle's update runs and sends; nothing leaves in the call. Each of these is called
/// from its binding, as its hardware gate asks.
#[test]
fn toggle_run_queues_its_event_inside_its_call() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    rx.try_iter().count();
    key_body(&mut rig, "TOGGLERUN");
    let owed = queued(&rig) == [MoveEvent::RunMode { run: false }];
    assert_eq!((owed, moves(&rx)), (true, Vec::new()));
}

/// A window deactivate clears the direction bits and syncs the mover (`0x5fc960`, the sync at
/// `0x5fc981`), whose stop clears the move's started bit (`0x5faede`): the next press of the key
/// starts again, and its start closes a loot opened in between (`0x5faf70` -> `0x72e5d0` ->
/// `0x523640` at `0x72e653`).
#[test]
fn a_key_pressed_again_after_a_focus_loss_starts_again() {
    let Some((mut rig, _rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(1);
    key_body(&mut rig, "MOVEBACKWARD");
    rig.app
        .world_mut()
        .write_message(bevy::input::keyboard::KeyboardFocusLost);
    rig.run(1);
    looting(&mut rig);
    let inside = key_body(&mut rig, "MOVEBACKWARD");
    assert_eq!(pin(&inside, &["LOOT_CLOSED"], &[]), ["LOOT_CLOSED"]);
}

/// A death syncs the mover from the health update (`0x73f330`, the sync at `0x73f3f3`): a mover
/// that may not move stops its channels and clears their started bits (`0x5fbcba`). The revive
/// syncs again (`0x73f42b`), and a key held through it starts the move there (`0x5faf70`), with
/// no call of the key's.
#[test]
fn a_key_held_through_a_death_starts_again_at_the_revive() {
    use benilla_protocol::field::FIELD_UNIT_HEALTH;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(1);
    let started = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::player::Player>()
            .synced
            .started()
    };
    key_body(&mut rig, "MOVEFORWARD");
    let held = started(&rig);
    rig.packets(vec![self_values(&[(FIELD_UNIT_HEALTH, 0)])], 2);
    let dead = started(&rig);
    rig.packets(vec![self_values(&[(FIELD_UNIT_HEALTH, 100)])], 2);
    assert_eq!(
        (held, dead, started(&rig)),
        ([1, 0, 0, 0], [0, 0, 0, 0], [1, 0, 0, 0])
    );
}

/// A stun's end syncs the mover inside the unit flags' handler (`0x73c36f` -> `0x728f70`, the sync at
/// `0x728f91`): a turn key held through the stun, whose sync stopped the turn (`0x5fbdc2`), starts
/// it again there, and the start closes a loot opened meanwhile (`0x72e8c5`), ahead of the field's
/// own script watch, linked after its type handler (`0x4d5661`, `0x4d567b`).
#[test]
fn a_stuns_end_with_a_key_held_closes_the_loot_inside_the_flags_handler() {
    use benilla_protocol::field::FIELD_UNIT_FLAGS;
    let Some((mut rig, _rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(1);
    key_body(&mut rig, "TURNLEFT");
    rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS, 0x4_0000)])], 2);
    looting(&mut rig);
    let seen = rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS, 0)])], 2);
    let order: Vec<&str> = seen
        .iter()
        .map(|s| s.event.as_str())
        .filter(|e| ["LOOT_CLOSED", "UNIT_FLAGS"].contains(e))
        .collect();
    assert_eq!(order, ["LOOT_CLOSED", "UNIT_FLAGS"]);
}

/// Feign death set stops the mover in the second flags' handler: its sync may neither move nor turn
/// (`0x73c5f3`, `0x73c611`, the sync at `0x73c620`), so a held move key's channel stops there
/// (`0x5fbcb5`) and its started bit clears (`0x5fbcba`). The stop holds, the key still held, since
/// no per-frame step re-reads the keys (`0x5fab70`): no start goes out again, and the bit's clear
/// syncs nothing (`0x73c5f7`). Flown, so the rig's body has no ground to wait for.
#[test]
fn feign_death_stops_a_held_move_in_its_handler() {
    use benilla_protocol::field::FIELD_UNIT_FLAGS_2;
    use benilla_session::net::MoveKind;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    airborne(&mut rig);
    rx.try_iter().count();
    key_body(&mut rig, "MOVEFORWARD");
    rig.run(3);
    let held = (started(&rig), moves(&rx));
    rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS_2, 0x1)])], 2);
    let feigned = (started(&rig), moves(&rx));
    rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS_2, 0)])], 3);
    let after = (started(&rig), moves(&rx));
    assert_eq!(
        (held, feigned, after),
        (
            ([1, 0, 0, 0], vec![MoveKind::StartForward]),
            ([0, 0, 0, 0], vec![MoveKind::Stop]),
            ([0, 0, 0, 0], Vec::new())
        )
    );
}

/// Our body flying in the open, its settle hold over: `CAN_FLY`, then `JUMP`'s take-off
/// (`0x5fc08a` -> `0x718860`), its key let go.
pub(super) fn airborne(rig: &mut Rig) {
    uncovered(rig);
    rig.run(1);
    rig.packets(
        vec![SessionEvent::MoveMode {
            guid: ME,
            counter: 1,
            mode: benilla_protocol::messages::MoveMode::CanFly,
            apply: true,
        }],
        2,
    );
    key_body(rig, "JUMP");
    rig.run(2);
    super::live::with_live_world(rig.app.world_mut(), |s| s.execute_binding("JUMP", false))
        .expect("a VM")
        .expect("the body runs");
    rig.run(1);
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .end_settle(true, 0.0);
    rig.run(1);
}

/// Each channel's started bit as the last sync left it: move, strafe, vertical, turn.
pub(super) fn started(rig: &Rig) -> [i8; 4] {
    rig.app
        .world()
        .resource::<crate::player::Player>()
        .synced
        .started()
}

/// Our body's position.
pub(super) fn pos(rig: &Rig) -> bevy::prelude::Vec3 {
    rig.app.world().resource::<crate::player::Player>().pos
}

/// `MOVEFORWARD` held with its move stopped: feign death's refused sync stopped it (`0x73c620`) and
/// the feign's clear syncs nothing (`0x73c5f7`), so the mover is free, the key held and its bit
/// clear until a site syncs.
pub(super) fn held_but_stopped(rig: &mut Rig) {
    use benilla_protocol::field::FIELD_UNIT_FLAGS_2;
    uncovered(rig);
    rig.run(1);
    key_body(rig, "MOVEFORWARD");
    rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS_2, 0x1)])], 1);
    rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS_2, 0)])], 1);
    assert_eq!(started(rig), [0, 0, 0, 0], "the feign stopped the move");
}

/// The events of `seen` among `names`, in order.
pub(super) fn among<'a>(seen: &'a [Seen], names: &[&str]) -> Vec<&'a str> {
    seen.iter()
        .map(|s| s.event.as_str())
        .filter(|e| names.contains(e))
        .collect()
}

/// The second flags' force-move bit moved syncs the mover (`0x73c7eb`, the sync at `0x73c817`),
/// whose move emitter takes forward with no key held (`0x5fae81`-`0x5fae8f`, `0x5faeec`): its start
/// closes an open loot inside the handler (`0x72e653`). The bit's clear syncs again and the
/// channel, now without a direction, stops (`0x5faed9`).
#[test]
fn the_force_move_bit_starts_the_move_with_no_key_inside_its_handler() {
    use benilla_protocol::field::FIELD_UNIT_FLAGS_2;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(1);
    looting(&mut rig);
    let set = rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS_2, 0x40)])], 1);
    let forced = started(&rig);
    rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS_2, 0)])], 1);
    assert_eq!(
        (among(&set, &["LOOT_CLOSED"]), forced, started(&rig)),
        (vec!["LOOT_CLOSED"], [1, 0, 0, 0], [0, 0, 0, 0])
    );
}

/// A root's and an unroot's ack each sync the mover as they go (`0x74167a`): the root's stops a
/// held key's move (`0x5fbcba`), and the unroot's starts it again with no call of the key's, its
/// start closing a loot opened meanwhile (`0x72e653`).
#[test]
fn a_key_held_through_a_root_starts_again_at_the_unroot_ack() {
    use benilla_protocol::messages::MoveMode;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let root = |counter, apply| SessionEvent::MoveMode {
        guid: ME,
        counter,
        mode: MoveMode::Root,
        apply,
    };
    uncovered(&mut rig);
    rig.run(1);
    key_body(&mut rig, "MOVEFORWARD");
    rig.run(1);
    rig.packets(vec![root(1, true)], 2);
    let rooted = started(&rig);
    looting(&mut rig);
    let seen = rig.packets(vec![root(2, false)], 2);
    assert_eq!(
        (rooted, among(&seen, &["LOOT_CLOSED"]), started(&rig)),
        ([0, 0, 0, 0], vec!["LOOT_CLOSED"], [1, 0, 0, 0])
    );
}

/// The unroot's ack syncs inside the movement idle's event step (`0x6f1490` -> `0x7413f0`, the sync
/// at `0x74167a`): its start's `LOOT_CLOSED` fires there, ahead of the `UNIT_AURA` the same
/// frame's aura packet queued for the UI idle's signal send (`0x614760`), which runs after it.
#[test]
fn an_unroot_acks_loot_close_fires_inside_the_movement_idle() {
    use benilla_protocol::messages::MoveMode;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let root = |counter, apply| SessionEvent::MoveMode {
        guid: ME,
        counter,
        mode: MoveMode::Root,
        apply,
    };
    uncovered(&mut rig);
    rig.run(1);
    key_body(&mut rig, "MOVEFORWARD");
    rig.run(1);
    rig.packets(vec![root(1, true)], 2);
    looting(&mut rig);
    let seen = rig.packets(
        vec![
            root(2, false),
            super::characterization_tests::own_aura(0, 133),
        ],
        1,
    );
    assert_eq!(
        among(&seen, &["LOOT_CLOSED", "UNIT_AURA"]),
        ["LOOT_CLOSED", "UNIT_AURA"]
    );
}

/// Each event of the movement idle's drain runs whole before the next (`0x7413f0`): the unroot's
/// ack syncs the mover at `0x74167a`, whose start closes the loot (`0x523640` at `0x72e653`), so
/// `CMSG_LOOT_RELEASE` goes out between the unroot's ack and the speed ack of the packet after it.
#[test]
fn an_unroot_acks_loot_close_goes_out_ahead_of_the_next_ack() {
    use benilla_protocol::messages::{MoveMode, SpeedKind};
    use benilla_session::net::ClientCommand;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let root = |counter, apply| SessionEvent::MoveMode {
        guid: ME,
        counter,
        mode: MoveMode::Root,
        apply,
    };
    uncovered(&mut rig);
    rig.run(1);
    key_body(&mut rig, "MOVEFORWARD");
    rig.run(1);
    rig.packets(vec![root(1, true)], 2);
    looting(&mut rig);
    rx.try_iter().count();
    rig.packets(
        vec![
            root(2, false),
            SessionEvent::ForceSpeedChange {
                guid: ME,
                kind: SpeedKind::Run,
                counter: 3,
                speed: 8.0,
            },
        ],
        1,
    );
    let sent: Vec<&str> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::MoveModeAck { .. } => Some("unroot ack"),
            ClientCommand::LootRelease { .. } => Some("loot release"),
            ClientCommand::ForceSpeedAck { .. } => Some("speed ack"),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["unroot ack", "loot release", "speed ack"]);
}

/// The unroot's ack is an event of the movement idle's executor (`0x6ef860`), whose sync
/// (`0x74167a`) queues the held key's start, which the executor runs in the same pass
/// (`0x6ef870`): `START_FORWARD` goes out in the unroot's own frame, behind its ack.
#[test]
fn an_unroot_acks_sync_start_goes_out_in_its_own_frame() {
    use benilla_protocol::messages::MoveMode;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let root = |counter, apply| SessionEvent::MoveMode {
        guid: ME,
        counter,
        mode: MoveMode::Root,
        apply,
    };
    uncovered(&mut rig);
    rig.run(1);
    key_body(&mut rig, "MOVEFORWARD");
    rig.run(1);
    rig.packets(vec![root(1, true)], 2);
    rx.try_iter().count();
    rig.packets(vec![root(2, false)], 1);
    let sent: Vec<String> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::MoveModeAck { .. } => Some("unroot ack".into()),
            ClientCommand::Move { kind, .. } => Some(format!("{kind:?}")),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["unroot ack", "StartForward"]);
}

/// A server's event is queued at the time its packet is handled (`0x86ae20` at `0x7307ab`,
/// `0x6ec090`), after the input pass's key press, and the executor runs the queue in time order
/// (`0x6ef860`): the press's `START_FORWARD` goes first, a full-speed turner's waiting turn start
/// (`0x7414f0`) behind that message (`0x721c20` at `0x741557`), and the speed ack last.
#[test]
fn a_waiting_turn_start_goes_behind_the_frames_start_ahead_of_its_ack() {
    use benilla_protocol::messages::SpeedKind;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    // Frames of 10 ms, inside the start's 100 ms wait however loaded the run.
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(10),
        ));
    rig.run(2);
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .set_move_flags2(0x8);
    key_body(&mut rig, "TURNLEFT");
    rig.run(1);
    assert!(moves(&rx).is_empty(), "the turn start waits");
    key_body(&mut rig, "MOVEFORWARD");
    rig.packets(
        vec![SessionEvent::ForceSpeedChange {
            guid: ME,
            kind: SpeedKind::Run,
            counter: 1,
            speed: 8.0,
        }],
        1,
    );
    let sent: Vec<String> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::ForceSpeedAck { .. } => Some("speed ack".into()),
            ClientCommand::Move { kind, .. } => Some(format!("{kind:?}")),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["StartForward", "StartTurnLeft", "speed ack"]);
}

/// A flight edge's report syncs the mover as it goes (`0x741659`): `JUMP` under `CAN_FLY` holds the
/// ascend bit, whose vertical channel the call's own sync refuses on the ground (`0x5facf3`), then
/// takes flight in the movement idle (`0x5fc08a` -> `0x718860`), and the report's sync starts the
/// held ascent.
#[test]
fn a_take_off_starts_the_held_ascent_at_its_report() {
    use benilla_protocol::messages::MoveMode;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(1);
    rig.packets(
        vec![SessionEvent::MoveMode {
            guid: ME,
            counter: 1,
            mode: MoveMode::CanFly,
            apply: true,
        }],
        2,
    );
    rx.try_iter().count();
    key_body(&mut rig, "JUMP");
    let grounded = started(&rig)[2];
    rig.run(2);
    assert_eq!(
        (
            grounded,
            moves(&rx).contains(&benilla_session::net::MoveKind::SetFly),
            started(&rig)[2]
        ),
        (0, true, 1)
    );
}

/// A same-map teleport's ack syncs the mover as it goes (`0x7415ce`): a held key whose move was
/// stopped starts again there, its start closing an open loot (`0x72e653`).
#[test]
fn a_teleport_ack_starts_a_held_key() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    held_but_stopped(&mut rig);
    looting(&mut rig);
    let seen = rig.packets(
        vec![SessionEvent::Teleport {
            guid: ME,
            counter: 1,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 0.0,
            transport: None,
        }],
        2,
    );
    assert_eq!(
        (among(&seen, &["LOOT_CLOSED"]), started(&rig)),
        (vec!["LOOT_CLOSED"], [1, 0, 0, 0])
    );
}

/// A teleport's receipt ends the movement under way and closes the loot (`0x72aec0` at
/// `0x72d33b`, `0x523640`); its ack goes out after, as the movement idle's drain runs its event
/// (`0x6ed686`).
#[test]
fn a_teleport_closes_the_loot_at_its_receipt_ahead_of_its_ack() {
    use benilla_session::net::ClientCommand;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    looting(&mut rig);
    rx.try_iter().count();
    rig.packets(
        vec![SessionEvent::Teleport {
            guid: ME,
            counter: 1,
            position: [-8949.95, -132.493, 83.5312],
            orientation: 0.0,
            transport: None,
        }],
        2,
    );
    let sent: Vec<&str> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::LootRelease { .. } => Some("loot release"),
            ClientCommand::TeleportAck { .. } => Some("teleport ack"),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["loot release", "teleport ack"]);
}

/// A knockback's receipt ends the movement under way and closes the loot in its handler
/// (`0x72d1b0`: the tracking clear at `0x72d1e9`, the close `0x523640` at `0x72d236`); its ack goes
/// out after, from the launch the movement idle flies.
#[test]
fn a_knockback_closes_the_loot_at_its_receipt_ahead_of_its_ack() {
    use benilla_session::net::ClientCommand;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    looting(&mut rig);
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .end_settle(true, 0.0);
    rx.try_iter().count();
    rig.packets(vec![knock_back()], 2);
    let sent: Vec<&str> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::LootRelease { .. } => Some("loot release"),
            ClientCommand::KnockBackAck { .. } => Some("knockback ack"),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["loot release", "knockback ack"]);
}

/// A knockback on our body, up and away.
pub(super) fn knock_back() -> SessionEvent {
    SessionEvent::KnockBack {
        guid: ME,
        counter: 1,
        launch: benilla_protocol::messages::JumpInfo {
            zspeed: -8.0,
            cos_angle: 1.0,
            sin_angle: 0.0,
            xy_speed: 4.0,
        },
    }
}

/// A server path on our mover syncs it where the path is built (`0x73c8e0`, the sync at
/// `0x73d18b`), whose mover on a spline may not move (`0x5fa08e`): a held key's move stops there.
/// The path's done syncs again after it goes (`0x71f210`, the sync at `0x71f28a`), and the key's
/// move starts with no call of its own. (A loot opened on the path closes at once, the body moving:
/// the window's open runs the move start's close.)
#[test]
fn a_server_path_stops_a_held_key_and_its_done_starts_it_again() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(1);
    key_body(&mut rig, "MOVEFORWARD");
    rig.run(1);
    let held = started(&rig);
    let start = benilla_assets::coords::bevy_to_wow(pos(&rig));
    let end = [start[0] + 1.0, start[1], start[2]];
    rig.packets(
        vec![SessionEvent::MonsterMove {
            guid: ME,
            transport: None,
            seat: -1,
            exit_voluntary: false,
            start,
            spline_id: 7,
            path: vec![start, end],
            facing: benilla_protocol::MonsterMoveFacing::None,
            stop: false,
            duration_ms: 200,
            flying: false,
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling: false,
            animation: None,
            cycle: None,
            spline_flags: 0,
            waypoints: vec![end],
        }],
        1,
    );
    let riding = started(&rig);
    // The path runs on the clock, so the frames wait it out.
    for _ in 0..300 {
        if started(&rig) != riding {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.run(1);
    }
    assert_eq!(
        (held, riding, started(&rig)),
        ([1, 0, 0, 0], [0, 0, 0, 0], [1, 0, 0, 0])
    );
}

/// A server path on our mover runs in the movement idle at the clock the idle read as it started
/// (`0x86ae20` at `0x6f1492`), the same read the body's update runs at (`0x6f13e0` -> `0x6f09f0` at
/// `0x6f147f`), never the frame's clock: with the frame held 20 ms on the wall clock between its
/// clock read and the idle, the path's update lands that much past the frame's clock.
#[test]
fn a_server_path_runs_at_the_idles_clock_read() {
    const HOLD_MS: u32 = 20;
    fn hold() {
        std::thread::sleep(std::time::Duration::from_millis(u64::from(HOLD_MS)));
    }
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(1);
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::Automatic)
        .add_systems(bevy::prelude::PreUpdate, hold);
    rig.run(1);
    let start = benilla_assets::coords::bevy_to_wow(pos(&rig));
    let end = [start[0] + 20.0, start[1], start[2]];
    rig.packets(
        vec![SessionEvent::MonsterMove {
            guid: ME,
            transport: None,
            seat: -1,
            exit_voluntary: false,
            start,
            spline_id: 7,
            path: vec![start, end],
            facing: benilla_protocol::MonsterMoveFacing::None,
            stop: false,
            duration_ms: 5000,
            flying: false,
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling: false,
            animation: None,
            cycle: None,
            spline_flags: 0,
            waypoints: vec![end],
        }],
        1,
    );
    rig.run(1);
    let world = rig.app.world();
    let player = world.resource::<crate::player::Player>();
    assert!(player.driven.path.is_some(), "the path is under way");
    let frame_ms = world
        .resource::<bevy::time::Time<bevy::time::Real>>()
        .elapsed()
        .as_millis() as u32;
    let ran = player.driven.last_ms.expect("the path ran");
    assert!(
        ran.wrapping_sub(frame_ms) >= HOLD_MS - 1 && ran.wrapping_sub(frame_ms) < 10_000,
        "the path ran at the idle's read: {ran} vs the frame's {frame_ms}"
    );
}

/// A monster move on our player is on its block from its receipt (`0x73c8e0` from `0x73f64e`),
/// so a far sight engaged later in the same poll finds its live path at the mover setter's gate
/// (`0x7290c1`-`0x7290d8`) and skips the flush and `CMSG_MOVE_NOT_ACTIVE_MOVER` (`0x7290fd`):
/// only the claim of the vehicle goes (`0x729157`). The same holds for a path on the ground and
/// for a seat's path onto the vehicle.
#[test]
fn a_path_in_the_setters_poll_skips_the_hand_over() {
    const VEHICLE: u64 = 0xF150_0000_0000_0042;
    for transport in [None, Some(VEHICLE)] {
        let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
            return;
        };
        rig.run(1);
        rig.packets(
            vec![
                super::characterization_tests::npc_create(VEHICLE, 0),
                SessionEvent::ClientControl {
                    mover: VEHICLE,
                    allow_move: true,
                },
            ],
            2,
        );
        rx.try_iter().count();
        let start = match transport {
            None => benilla_assets::coords::bevy_to_wow(pos(&rig)),
            Some(_) => [0.0; 3],
        };
        let end = [start[0] + 1.0, start[1], start[2]];
        rig.packets(
            vec![
                SessionEvent::MonsterMove {
                    guid: ME,
                    transport,
                    seat: if transport.is_some() { 0 } else { -1 },
                    exit_voluntary: false,
                    start,
                    spline_id: 9,
                    path: vec![start, end],
                    facing: benilla_protocol::MonsterMoveFacing::None,
                    stop: false,
                    duration_ms: 1000,
                    flying: false,
                    run_mode: true,
                    arc: None,
                    facing_fixed: false,
                    falling: false,
                    animation: None,
                    cycle: None,
                    spline_flags: 0,
                    waypoints: vec![end],
                },
                farsight(VEHICLE),
            ],
            1,
        );
        let claims: Vec<String> = rx
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::SetActiveMover { guid } => Some(format!("set {guid:#x}")),
                ClientCommand::NotActiveMover { guid, .. } => Some(format!("not {guid:#x}")),
                _ => None,
            })
            .collect();
        assert_eq!(claims, [format!("set {VEHICLE:#x}")], "{transport:?}");
    }
}

/// A forced speed is queued on our mover in its handler's step (`0x86ae20` at `0x7307ab`,
/// `0x6edb30`), so a control update later in the same poll that takes the mover away flushes it at
/// the setter (`0x6ee920` at `0x7290dc`): the speed applied and acked (`0x6ed0f0` -> `0x6ed70a`)
/// ahead of `CMSG_MOVE_NOT_ACTIVE_MOVER` (`0x7290fd`), and a time sync queued in its own handler
/// (`0x6ef370` at `0x6dc059`) answered in the flush in wire order (`0x6ed62b`).
#[test]
fn a_speed_in_the_setters_poll_is_acked_ahead_of_the_hand_over() {
    use benilla_protocol::messages::SpeedKind;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(2);
    rx.try_iter().count();
    rig.packets(
        vec![
            SessionEvent::ForceSpeedChange {
                guid: ME,
                kind: SpeedKind::Run,
                counter: 3,
                speed: 9.0,
            },
            SessionEvent::TimeSyncReq { counter: 4 },
            SessionEvent::ClientControl {
                mover: ME,
                allow_move: false,
            },
        ],
        1,
    );
    let sent: Vec<String> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::ForceSpeedAck { counter, .. } => Some(format!("speed ack {counter}")),
            ClientCommand::TimeSyncResp { counter, .. } => Some(format!("time sync {counter}")),
            ClientCommand::NotActiveMover { .. } => Some("not".into()),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["speed ack 3", "time sync 4", "not"]);
}

/// The mover setter syncs the new mover ahead of its tail (`0x729010`, the sync at `0x729205`, the
/// tail `0x747f40`): a held key's stopped move starts there, its loot close ahead of the tail's
/// `VEHICLE_UPDATE`.
#[test]
fn the_mover_setter_syncs_ahead_of_its_tail() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    held_but_stopped(&mut rig);
    looting(&mut rig);
    crate::units::vehicle::mover_disabled(rig.app.world_mut(), ME);
    crate::units::vehicle::set_active_mover(rig.app.world_mut(), ME);
    rig.run(1);
    let seen = rig.take();
    assert_eq!(
        (
            among(&seen, &["LOOT_CLOSED", "VEHICLE_UPDATE"]),
            started(&rig)
        ),
        (vec!["LOOT_CLOSED", "VEHICLE_UPDATE"], [1, 0, 0, 0])
    );
}

/// Our create's mover init syncs ahead of the setter's tail (`0x717c50`, the sync at `0x717ccb`):
/// a held key's stopped move starts there, its loot close ahead of the tail's `VEHICLE_UPDATE`.
#[test]
fn our_creates_mover_init_syncs_ahead_of_its_tail() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    held_but_stopped(&mut rig);
    looting(&mut rig);
    crate::units::vehicle::mover_disabled(rig.app.world_mut(), ME);
    crate::units::vehicle::take_own_mover(rig.app.world_mut(), ME);
    rig.run(1);
    let seen = rig.take();
    assert_eq!(
        (
            among(&seen, &["LOOT_CLOSED", "VEHICLE_UPDATE"]),
            started(&rig)
        ),
        (vec!["LOOT_CLOSED", "VEHICLE_UPDATE"], [1, 0, 0, 0])
    );
}

/// Our `PLAYER_FARSIGHT` as a values delta.
fn farsight(guid: u64) -> SessionEvent {
    use benilla_protocol::field::FIELD_PLAYER_FARSIGHT;
    self_values(&[
        (FIELD_PLAYER_FARSIGHT, guid as u32),
        (FIELD_PLAYER_FARSIGHT + 1, (guid >> 32) as u32),
    ])
}

/// Far sight's engage syncs the mover after it sets the bit (`0x6e298e`-`0x6e29b5`, the sync at
/// `0x6e2a3d`), and the bit refuses the active player's move (`0x5fa0ad`): a held key's move stops.
/// The release clears the bit and syncs again (`0x6e2a5f`, the sync at `0x6e2aef`): the move starts
/// with no call of the key's, closing a loot opened meanwhile (`0x72e653`).
#[test]
fn far_sight_stops_a_held_key_and_its_release_starts_it_again() {
    const EYE: u64 = 0x0000_0000_0000_0777;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(1);
    rig.packets(
        vec![super::characterization_tests::player_create_with(EYE, &[])],
        2,
    );
    key_body(&mut rig, "MOVEFORWARD");
    rig.run(1);
    rig.packets(vec![farsight(EYE)], 2);
    let viewing = started(&rig);
    looting(&mut rig);
    let seen = rig.packets(vec![farsight(0)], 2);
    assert_eq!(
        (viewing, among(&seen, &["LOOT_CLOSED"]), started(&rig)),
        ([0, 0, 0, 0], vec!["LOOT_CLOSED"], [1, 0, 0, 0])
    );
}

/// The far-sight toggle with our `PLAYER_FARSIGHT` naming an object not held syncs past the
/// camera's reset (`0x6e28e6`-`0x6e28ff`, the sync at `0x6e294d`): a held key's stopped move starts
/// there, closing an open loot (`0x72e653`).
#[test]
fn far_sight_on_an_unheld_object_syncs_the_mover() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    held_but_stopped(&mut rig);
    looting(&mut rig);
    rig.packets(vec![farsight(0x0000_0000_0000_0999)], 1);
    let unheld = crate::player::far_sight::switch_view(rig.app.world_mut(), true);
    rig.run(1);
    let seen = rig.take();
    assert!(!unheld, "the unheld leg");
    assert_eq!(
        (among(&seen, &["LOOT_CLOSED"]), started(&rig)),
        (vec!["LOOT_CLOSED"], [1, 0, 0, 0])
    );
}

/// `SMSG_STANDSTATE_UPDATE` to standing syncs the mover in its handler (`0x73f540` -> `0x73f060` ->
/// `0x6e2b30`, the sync at `0x6e2b71`): a held key's stopped move starts there, closing an open
/// loot (`0x72e653`) ahead of the next packet's event; a sit syncs nothing (`0x6e2b60`).
#[test]
fn a_server_stand_syncs_the_mover() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    held_but_stopped(&mut rig);
    rig.packets(vec![SessionEvent::StandStateUpdate { state: 1 }], 2);
    let seated = started(&rig);
    looting(&mut rig);
    let seen = rig.packets(
        vec![
            SessionEvent::StandStateUpdate { state: 0 },
            self_values(&[(FIELD_PLAYER_BYTES_2, 1 << 16)]),
        ],
        2,
    );
    assert_eq!(
        (
            seated,
            among(&seen, &["LOOT_CLOSED", "PLAYERBANKBAGSLOTS_CHANGED"]),
            started(&rig)
        ),
        (
            [0, 0, 0, 0],
            vec!["LOOT_CLOSED", "PLAYERBANKBAGSLOTS_CHANGED"],
            [1, 0, 0, 0]
        )
    );
}

/// The stand-state setter's local apply to standing syncs the mover (`0x6dcb40` -> `0x73f060` ->
/// `0x6e2b30`, the sync at `0x6e2b71`): `SitStandOrDescendStart` from a seat stands (`0x51b22f`),
/// and a held key's stopped move starts inside the call, closing an open loot (`0x72e653`).
#[test]
fn the_stand_setters_stand_syncs_the_mover_inside_its_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    held_but_stopped(&mut rig);
    rig.packets(vec![SessionEvent::StandStateUpdate { state: 1 }], 2);
    rig.packets(vec![self_values(&[(FIELD_UNIT_BYTES_1, 1)])], 2);
    looting(&mut rig);
    let inside = lua(&mut rig, "SitStandOrDescendStart()");
    assert_eq!(
        (among(&inside, &["LOOT_CLOSED"]), started(&rig)),
        (vec!["LOOT_CLOSED"], [1, 0, 0, 0])
    );
}

/// A seated body's move key: the move emitter's stand (`0x5faf05` -> `0x71a360` -> `0x6dcb40`)
/// changes the stand to standing, whose sync (`0x6e2b71`) runs the emitters again inside it and owns
/// the move's start; the outer emitter then finds its bit set and starts nothing (`0x5faf62`). The
/// loot closes once, and inside the key's call.
#[test]
fn a_seated_move_keys_stand_owns_the_start() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(1);
    rig.packets(vec![SessionEvent::StandStateUpdate { state: 1 }], 2);
    rig.packets(vec![self_values(&[(FIELD_UNIT_BYTES_1, 1)])], 2);
    looting(&mut rig);
    let inside = key_body(&mut rig, "MOVEFORWARD");
    rig.run(1);
    let after = rig.take();
    assert_eq!(
        (
            among(&inside, &["LOOT_CLOSED"]),
            among(&after, &["LOOT_CLOSED"]),
            started(&rig)
        ),
        (vec!["LOOT_CLOSED"], Vec::<&str>::new(), [1, 0, 0, 0])
    );
}

/// Each axis's key closes an open loot in its start, inside the key's call: the move
/// (`0x72e5d0` -> `0x523640` at `0x72e653`), strafe (`0x72e703`) and turn (`0x72e8c5`) starts the
/// sync's emitters reach (`0x5faf70`, `0x5fb071`, `0x5fb169`); the key's Stop clears its bit
/// before the next.
#[test]
fn each_axis_keys_start_closes_the_loot_inside_its_call() {
    let Some((mut rig, _rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let mut seen = Vec::new();
    for command in [
        "MOVEFORWARD",
        "MOVEBACKWARD",
        "STRAFELEFT",
        "STRAFERIGHT",
        "TURNLEFT",
        "TURNRIGHT",
    ] {
        looting(&mut rig);
        let inside = key_body(&mut rig, command);
        super::live::with_live_world(rig.app.world_mut(), |s| s.execute_binding(command, false))
            .expect("a VM")
            .expect("the body runs");
        seen.push((command, pin(&inside, &["LOOT_CLOSED"], &[])));
    }
    let closed = vec!["LOOT_CLOSED".to_string()];
    assert_eq!(
        seen,
        [
            ("MOVEFORWARD", closed.clone()),
            ("MOVEBACKWARD", closed.clone()),
            ("STRAFELEFT", closed.clone()),
            ("STRAFERIGHT", closed.clone()),
            ("TURNLEFT", closed.clone()),
            ("TURNRIGHT", closed),
        ]
    );
}

/// The drunk wobble on a moving swimmer, the world frame's display update (`0x6deb30` at
/// `0x4f875a`): its facing set, then its pitch set, queued on the mover's events at the clock the
/// world frame read (`0x86ae20` at `0x4f8752`; `0x72ea50` at `0x6dec05`, `0x72ead0` at `0x6dec5e`,
/// each onto `0x6ec090`), the pitch set closing the loot inside the step (`0x523640` at
/// `0x72eb53`); the next movement idle runs both (`0x6ef860` at `0x6f0b58`), and the camera's
/// facing-relative yaw turns with the facing the set applies.
#[test]
fn a_drunk_swimmers_wobble_queues_its_facing_then_its_pitch_at_the_world_frames_read() {
    use benilla_protocol::field::FIELD_PLAYER_BYTES_3;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.packets(vec![self_values(&[(FIELD_PLAYER_BYTES_3, 100 << 8)])], 1);
    looting(&mut rig);
    rig.take();
    let world = rig.app.world_mut();
    {
        let mut p = world.resource_mut::<crate::player::Player>();
        p.driven.block.flags |=
            benilla_movement::flags::FORWARD | benilla_movement::flags::SWIMMING;
        assert!(p.driven.queue.is_empty());
    }
    let cam_yaw = |world: &mut bevy::prelude::World| {
        let mut q = world.query::<&crate::player::FlyCam>();
        q.single(world).expect("the camera").yaw()
    };
    let (cam_before, facing_before) = (
        cam_yaw(world),
        world.resource::<crate::player::Player>().facing(),
    );
    // The wobble reads the running clock itself, so its read lies between these two.
    let before = crate::runtime::async_clock::now(world);
    crate::ui_host::script_calls::in_call_step(world, crate::player::wobble_mover);
    let after = crate::runtime::async_clock::now(world);
    let p = world.resource::<crate::player::Player>();
    let pitch = p.mover_pitch();
    let [(t0, MoveEvent::Facing(facing)), (t1, MoveEvent::Pitch(set))] = p.driven.queue.timed()[..]
    else {
        panic!("a facing then a pitch: {:?}", p.driven.queue.timed());
    };
    assert_eq!((t0, set), (t1, pitch), "both sets carry the one read");
    assert!(
        (before..=after).contains(&t0),
        "the read is the wobble's own: {t0} in {before}..={after}"
    );
    assert_ne!(facing, facing_before, "the wobble veers");
    assert_eq!(
        p.facing(),
        facing_before,
        "the facing takes the set as it runs"
    );
    let inside = lua(&mut rig, "");
    assert_eq!(
        pin(&inside, &["LOOT_CLOSED"], &[]),
        ["LOOT_CLOSED"],
        "the pitch set closed the loot inside the step"
    );
    rig.run(1);
    let veer = crate::units::creature_anim::wrap_pi(
        rig.app.world().resource::<crate::player::Player>().facing() - facing_before,
    );
    let p = rig.app.world().resource::<crate::player::Player>();
    let left: Vec<_> = p.driven.queue.timed();
    assert!(
        left.iter().all(|(t, _)| *t != t0),
        "the movement idle ran both: {left:?}"
    );
    assert!(veer.abs() > 1e-6, "the set turned the body");
    let carried = crate::units::creature_anim::wrap_pi(cam_yaw(rig.app.world_mut()) - cam_before);
    assert!(
        (carried - veer).abs() < 1e-4,
        "the camera turns with the veer {veer}: {carried}"
    );
}

/// The mouse look's facing set is queued at the relative move's read in the input pass (`0x5fba60`
/// at `0x512ce7` -> `0x6023d0` at `0x5fbbb4`, `0x86ae20` at `0x6025aa`, `0x5fb260` at `0x6025c5`),
/// ahead of a forced speed change a packet handler later in the frame queues at its own read
/// (`0x86ae20` at `0x7307ab`): the queue runs the facing first (`0x6ec090`), so the speed's ack
/// carries the facing the look set.
#[test]
fn a_look_turn_is_queued_ahead_of_a_same_frame_speed_change() {
    use benilla_protocol::messages::SpeedKind;
    use bevy::prelude::IntoScheduleConfigs;
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    // The wall clock runs, and the input pass ends 5 ms ahead of the poll.
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::Automatic)
        .add_systems(
            bevy::prelude::Update,
            (|| std::thread::sleep(std::time::Duration::from_millis(5)))
                .in_set(crate::game_loop::GameLoop::Input)
                .after(crate::runtime::bindings::BindingSet),
        );
    rig.run(2);
    {
        let world = rig.app.world_mut();
        world.resource_mut::<crate::player::Player>().settling = false;
        let mut q = world.query::<&mut bevy::window::Window>();
        for mut w in q.iter_mut(world) {
            w.focused = true;
        }
    }
    lua(&mut rig, "MouselookStart()");
    rig.run(1);
    rx.try_iter().count();
    let before = rig.app.world().resource::<crate::player::Player>().facing();
    rig.app
        .world_mut()
        .write_message(bevy::input::mouse::MouseMotion {
            delta: bevy::prelude::Vec2::new(-300.0, 0.0),
        });
    rig.packets(
        vec![SessionEvent::ForceSpeedChange {
            guid: ME,
            kind: SpeedKind::Run,
            counter: 3,
            speed: 9.0,
        }],
        1,
    );
    let after = rig.app.world().resource::<crate::player::Player>().facing();
    let turned = |a: f32, b: f32| crate::units::creature_anim::wrap_pi(a - b).abs() > 1e-3;
    assert!(turned(after, before), "the look turned the body");
    let acked: Vec<f32> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::ForceSpeedAck { orientation, .. } => Some(orientation),
            _ => None,
        })
        .collect();
    assert_eq!(acked.len(), 1, "one ack: {acked:?}");
    assert!(
        !turned(acked[0], after),
        "the ack carries the look's facing {after}, not {before}: {}",
        acked[0]
    );
}

/// Each relative move is its own input event in the window's order (`0x86a627`-`0x86a661`, posted
/// through `0x868d40`), handled as the pass takes it (`0x512cd0` -> `0x5fba60` at `0x512ce7`) at its
/// own clock read (`0x6025aa`), its facing set made there (`0x5fb260` at `0x6025c5`): a move, a key
/// whose binding holds 20 ms, then a move, in one pass, give the second move a time past the key's
/// whole dispatch, and each move's facing set goes out at its own time around the key's start.
#[test]
fn each_relative_move_is_handled_at_its_own_read_in_the_windows_order() {
    use bevy::input::keyboard::{Key, KeyboardInput, NativeKey};
    use bevy::input::mouse::MouseMotion;
    use bevy::prelude::*;
    use bevy::window::WindowEvent;
    const HOLD_MS: u32 = 20;
    #[derive(Resource, Default)]
    struct Burst(bool);
    fn deliver(
        mut burst: ResMut<Burst>,
        mut plane: ResMut<ButtonInput<KeyCode>>,
        mut keys: MessageWriter<KeyboardInput>,
        mut moves: MessageWriter<MouseMotion>,
        mut window: MessageWriter<WindowEvent>,
    ) {
        if !std::mem::take(&mut burst.0) {
            return;
        }
        let motion = MouseMotion {
            delta: Vec2::new(-200.0, 0.0),
        };
        let key = KeyboardInput {
            key_code: KeyCode::F7,
            logical_key: Key::Unidentified(NativeKey::Unidentified),
            state: bevy::input::ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        };
        moves.write(motion);
        window.write(WindowEvent::MouseMotion(motion));
        plane.press(KeyCode::F7);
        keys.write(key.clone());
        window.write(WindowEvent::KeyboardInput(key));
        moves.write(motion);
        window.write(WindowEvent::MouseMotion(motion));
    }
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::Automatic)
        .init_resource::<Burst>()
        .add_systems(
            PreUpdate,
            deliver.after(crate::ui_host::loading_screen::input::CoverInput),
        );
    lua(
        &mut rig,
        &format!(
            r#"SetBinding("F7", "MOVEFORWARD")
            hooksecurefunc("MoveForwardStart", function()
                local t = debugprofilestop()
                while debugprofilestop() - t < {HOLD_MS} do end
            end)"#
        ),
    );
    rig.run(2);
    {
        let world = rig.app.world_mut();
        world.resource_mut::<crate::player::Player>().settling = false;
        let mut q = world.query::<&mut bevy::window::Window>();
        for mut w in q.iter_mut(world) {
            w.focused = true;
        }
    }
    lua(&mut rig, "MouselookStart()");
    rig.run(1);
    rx.try_iter().count();
    rig.app.world_mut().resource_mut::<Burst>().0 = true;
    rig.run(1);
    let sent: Vec<_> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::Move { kind, time, .. } => Some((kind, time.unwrap_or_default())),
            _ => None,
        })
        .collect();
    use benilla_session::net::MoveKind::{SetFacing, StartForward};
    assert_eq!(
        sent.iter().map(|s| s.0).collect::<Vec<_>>(),
        [SetFacing, StartForward, SetFacing],
        "each move's facing set around the key's start: {sent:?}"
    );
    let (face1, start, face2) = (sent[0].1, sent[1].1, sent[2].1);
    assert!(
        start.wrapping_sub(face1) < HOLD_MS / 2,
        "the first move's set at its read, ahead of the key: {sent:?}"
    );
    assert!(
        (HOLD_MS - 1..10_000).contains(&face2.wrapping_sub(start)),
        "the second move's set at its own read, past the key's dispatch: {sent:?}"
    );
}

/// A server path without `0x400` on our mover refuses the camera's body turn (`0x5fb260` checks
/// `0x5fa6b0` at `0x5fb266`, whose `0x5fa70a`-`0x5fa721` return false): a look turn under the path
/// leaves the facing the path's, queues no set and never writes the block from outside.
#[test]
fn a_look_turn_under_a_server_path_leaves_the_body_alone() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(2);
    {
        let world = rig.app.world_mut();
        world.resource_mut::<crate::player::Player>().settling = false;
        let mut q = world.query::<&mut bevy::window::Window>();
        for mut w in q.iter_mut(world) {
            w.focused = true;
        }
    }
    lua(&mut rig, "MouselookStart()");
    rig.run(1);
    let start = benilla_assets::coords::bevy_to_wow(pos(&rig));
    let end = [start[0] + 30.0, start[1] + 30.0, start[2]];
    rig.packets(
        vec![SessionEvent::MonsterMove {
            guid: ME,
            transport: None,
            seat: -1,
            exit_voluntary: false,
            start,
            spline_id: 7,
            path: vec![start, end],
            facing: benilla_protocol::MonsterMoveFacing::Angle(1.0),
            stop: false,
            duration_ms: 60_000,
            flying: false,
            run_mode: true,
            arc: None,
            facing_fixed: false,
            falling: false,
            animation: None,
            cycle: None,
            spline_flags: 0,
            waypoints: vec![end],
        }],
        1,
    );
    let facing = |rig: &Rig| {
        let p = rig.app.world().resource::<crate::player::Player>();
        (p.facing(), p.driven.block.facing)
    };
    let before = facing(&rig);
    assert!(rig
        .app
        .world()
        .resource::<crate::player::Player>()
        .server_riding());
    for _ in 0..3 {
        rig.app
            .world_mut()
            .write_message(bevy::input::mouse::MouseMotion {
                delta: bevy::prelude::Vec2::new(-300.0, 0.0),
            });
        rig.run(1);
        assert_eq!(facing(&rig), before, "the path keeps the facing");
        assert!(
            !queued(&rig)
                .iter()
                .any(|e| matches!(e, MoveEvent::Facing(_))),
            "no facing set: {:?}",
            queued(&rig)
        );
    }
}

/// A look session in a rig with the window focused and the body ours to turn, then the tap
/// drained.
fn looking(rig: &mut Rig, rx: &Receiver<ClientCommand>) {
    rig.run(2);
    {
        let world = rig.app.world_mut();
        world.resource_mut::<crate::player::Player>().settling = false;
        let mut q = world.query::<&mut bevy::window::Window>();
        for mut w in q.iter_mut(world) {
            w.focused = true;
        }
    }
    lua(rig, "MouselookStart()");
    rig.run(1);
    rx.try_iter().count();
}

/// The move messages the tap saw, by kind, in their order.
fn move_kinds(rx: &Receiver<ClientCommand>) -> Vec<benilla_session::net::MoveKind> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::Move { kind, .. } => Some(kind),
            _ => None,
        })
        .collect()
}

/// The camera's yaw, set by hand.
fn set_camera_yaw(rig: &mut Rig, yaw: f32) {
    use bevy::prelude::With;
    let world = rig.app.world_mut();
    let mut q = world.query_filtered::<&mut crate::player::FlyCam, With<bevy::prelude::Camera>>();
    q.single_mut(world)
        .expect("the camera")
        .set_yaw_for_test(yaw);
}

/// A button's binding runs at its message's place among the window's messages (`0x869e00` takes
/// one per call, pumping the next only once the last one's dispatch returned, `0x869f3f`-`0x869fb6`):
/// a button press bound to a move posted ahead of a relative move starts the move first, and the
/// move's facing set (`0x6023d0` at `0x5fbbb4`) goes out after it.
#[test]
fn a_button_press_ahead_of_a_relative_move_starts_its_move_first() {
    use bevy::input::mouse::{MouseButtonInput, MouseMotion};
    use bevy::prelude::*;
    use bevy::window::WindowEvent;
    #[derive(Resource, Default)]
    struct Burst(bool);
    fn deliver(
        mut burst: ResMut<Burst>,
        mut edges: MessageWriter<MouseButtonInput>,
        mut moves: MessageWriter<MouseMotion>,
        mut window: MessageWriter<WindowEvent>,
    ) {
        if !std::mem::take(&mut burst.0) {
            return;
        }
        // `BUTTON4`, the rear thumb button: winit's `Back`.
        let press = MouseButtonInput {
            button: MouseButton::Back,
            state: bevy::input::ButtonState::Pressed,
            window: Entity::PLACEHOLDER,
        };
        let motion = MouseMotion {
            delta: Vec2::new(-200.0, 0.0),
        };
        edges.write(press);
        window.write(WindowEvent::MouseButtonInput(press));
        moves.write(motion);
        window.write(WindowEvent::MouseMotion(motion));
    }
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.app.init_resource::<Burst>().add_systems(First, deliver);
    lua(&mut rig, r#"SetBinding("BUTTON4", "MOVEFORWARD")"#);
    looking(&mut rig, &rx);
    rig.app.world_mut().resource_mut::<Burst>().0 = true;
    rig.run(1);
    use benilla_session::net::MoveKind::{SetFacing, StartForward};
    assert_eq!(move_kinds(&rx), [StartForward, SetFacing]);
}

/// Each input message is handled whole before the next is taken: the input pass takes one message
/// (`0x869e00` at `0x480455`, `0x480491`) and dispatches it (`0x480130` at `0x480478`) to the UI's
/// handlers and, through the world frame, its binding (`0x563150`), before taking the next. A key
/// press then a click over a frame runs the key's binding ahead of the frame's `OnMouseDown`; the
/// reverse order runs the `OnMouseDown` first.
#[test]
fn a_key_and_a_click_over_a_frame_are_handled_whole_in_their_order() {
    use bevy::input::keyboard::{Key, KeyboardInput, NativeKey};
    use bevy::input::mouse::MouseButtonInput;
    use bevy::prelude::*;
    use bevy::window::WindowEvent;
    /// The burst's order: `true` for the key first.
    #[derive(Resource, Default)]
    struct Burst(Option<bool>);
    fn deliver(
        mut burst: ResMut<Burst>,
        mut keys: MessageWriter<KeyboardInput>,
        mut edges: MessageWriter<MouseButtonInput>,
        mut window: MessageWriter<WindowEvent>,
    ) {
        let Some(key_first) = burst.0.take() else {
            return;
        };
        let key = KeyboardInput {
            key_code: KeyCode::F7,
            logical_key: Key::Unidentified(NativeKey::Unidentified),
            state: bevy::input::ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        };
        let click = MouseButtonInput {
            button: MouseButton::Left,
            state: bevy::input::ButtonState::Pressed,
            window: Entity::PLACEHOLDER,
        };
        if key_first {
            keys.write(key.clone());
            window.write(WindowEvent::KeyboardInput(key.clone()));
        }
        edges.write(click);
        window.write(WindowEvent::MouseButtonInput(click));
        if !key_first {
            keys.write(key.clone());
            window.write(WindowEvent::KeyboardInput(key));
        }
    }
    let mut orders = Vec::new();
    for key_first in [true, false] {
        let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
            return;
        };
        uncovered(&mut rig);
        rig.app.init_resource::<Burst>().add_systems(First, deliver);
        lua(
            &mut rig,
            r#"SetBinding("F7", "MOVEFORWARD")
            CHARZ_ORDER = {}
            hooksecurefunc("MoveForwardStart", function()
                CHARZ_ORDER[#CHARZ_ORDER + 1] = "BINDING"
            end)
            local f = CreateFrame("Frame", "CharzClicks", UIParent)
            f:SetAllPoints(UIParent)
            f:EnableMouse(true)
            f:SetScript("OnMouseDown", function()
                CHARZ_ORDER[#CHARZ_ORDER + 1] = "OnMouseDown"
            end)
            f:Show()"#,
        );
        rig.run(2);
        {
            let world = rig.app.world_mut();
            world.resource_mut::<crate::player::Player>().settling = false;
            let mut q = world.query::<&mut bevy::window::Window>();
            for mut w in q.iter_mut(world) {
                w.focused = true;
                let centre = Vec2::new(w.width(), w.height()) / 2.0;
                w.set_cursor_position(Some(centre));
            }
        }
        rig.run(1);
        rig.app.world_mut().resource_mut::<Burst>().0 = Some(key_first);
        rig.run(1);
        let order = super::live::with_live_world(rig.app.world_mut(), |s| {
            s.eval::<Vec<String>>("return CHARZ_ORDER")
        })
        .expect("a VM")
        .expect("the log reads");
        orders.push(order);
    }
    assert_eq!(
        orders,
        [["BINDING", "OnMouseDown"], ["OnMouseDown", "BINDING"]],
        "each message's handlers and binding before the next message"
    );
}

/// A held look with a still mouse syncs nothing: 12340 syncs the free look's facing only per
/// relative move (`0x5fbbb4`), on the bit set that holds both channels (`0x5fa2bc`), on a stand
/// (`0x5faf21`) and in the input control's step's joystick branch under `[ic+4] & 0x6000000`
/// (`0x5faba2`, `0x5fabaf`, `0x5fac29`), which needs a joystick (none here), so a camera turned
/// off the body stays off it until the next of those.
#[test]
fn a_held_look_with_a_still_mouse_syncs_no_facing() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    looking(&mut rig, &rx);
    let facing = rig.app.world().resource::<crate::player::Player>().facing();
    set_camera_yaw(&mut rig, facing + 0.5);
    rig.run(2);
    assert_eq!(
        rig.app.world().resource::<crate::player::Player>().facing(),
        facing,
        "the body keeps its facing"
    );
    assert_eq!(move_kinds(&rx), [], "no facing set goes out");
}

/// The bit set that first holds both mouse channels syncs the free look's facing inside its call
/// (`0x5fa170`: was-both at `0x5fa1e9`-`0x5fa1f2`, the sync past `0x5fa110` at `0x5fa2bc`), ahead of
/// the move start its caller's mover sync queues: the queue holds the camera's facing, then the
/// start. The facing goes in at the sync's own clock read (`0x86ae20` at `0x6025aa`), the start at
/// the input event's time, and the queue keeps time order (`0x6ec090`), so call order shows only
/// within one millisecond: the clock is stepped by hand, still between frames.
#[test]
fn both_mouse_channels_held_face_the_camera_inside_the_call() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(10),
        ));
    looking(&mut rig, &rx);
    key_body(&mut rig, "TURNORACTION");
    let facing = rig.app.world().resource::<crate::player::Player>().facing();
    let cam = crate::units::creature_anim::wrap_pi(facing + 0.5);
    set_camera_yaw(&mut rig, cam);
    key_body(&mut rig, "CAMERAORSELECTORMOVE");
    let events = queued(&rig);
    let Some(MoveEvent::Facing(set)) = events.first().copied() else {
        panic!("the facing set first: {events:?}");
    };
    assert!(
        (crate::units::creature_anim::wrap_pi(set - cam)).abs() < 1e-5,
        "{set} vs {cam}"
    );
    assert!(
        events[1..].contains(&MoveEvent::Start { forward: true }),
        "then the start: {events:?}"
    );
}

/// A relative move turns the look as the pass takes it (`0x5fba60` at `0x512ce7` -> `0x6020b0`), so
/// a binding later in the same pass reads the camera it left: a move, then a key whose binding sets
/// the second mouse bit and syncs the body to the camera (`0x6023d0` at `0x5fa2bc`), leave the body
/// facing the camera as the move turned it, not as it stood before the pass.
#[test]
fn a_binding_after_a_relative_move_reads_the_camera_the_move_turned() {
    use bevy::input::keyboard::{Key, KeyboardInput, NativeKey};
    use bevy::input::mouse::MouseMotion;
    use bevy::prelude::*;
    use bevy::window::WindowEvent;
    #[derive(Resource, Default)]
    struct Burst(bool);
    fn deliver(
        mut burst: ResMut<Burst>,
        mut plane: ResMut<ButtonInput<KeyCode>>,
        mut keys: MessageWriter<KeyboardInput>,
        mut moves: MessageWriter<MouseMotion>,
        mut window: MessageWriter<WindowEvent>,
    ) {
        if !std::mem::take(&mut burst.0) {
            return;
        }
        let motion = MouseMotion {
            delta: Vec2::new(-200.0, 0.0),
        };
        let key = KeyboardInput {
            key_code: KeyCode::F7,
            logical_key: Key::Unidentified(NativeKey::Unidentified),
            state: bevy::input::ButtonState::Pressed,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        };
        moves.write(motion);
        window.write(WindowEvent::MouseMotion(motion));
        plane.press(KeyCode::F7);
        keys.write(key.clone());
        window.write(WindowEvent::KeyboardInput(key));
    }
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.app.init_resource::<Burst>().add_systems(
        PreUpdate,
        deliver.after(crate::ui_host::loading_screen::input::CoverInput),
    );
    lua(&mut rig, r#"SetBinding("F7", "CAMERAORSELECTORMOVE")"#);
    looking(&mut rig, &rx);
    key_body(&mut rig, "TURNORACTION");
    rig.run(1);
    let facing = rig.app.world().resource::<crate::player::Player>().facing();
    set_camera_yaw(&mut rig, crate::units::creature_anim::wrap_pi(facing + 0.5));
    rig.app.world_mut().resource_mut::<Burst>().0 = true;
    rig.run(1);
    let cam = {
        let world = rig.app.world_mut();
        let mut q = world.query_filtered::<&crate::player::FlyCam, With<Camera>>();
        q.single(world).expect("the camera").yaw()
    };
    let now = rig.app.world().resource::<crate::player::Player>().facing();
    let off = |a: f32, b: f32| crate::units::creature_anim::wrap_pi(a - b).abs();
    assert!(off(cam, facing + 0.5) > 0.1, "the move turned the camera");
    assert!(
        off(now, cam) < 1e-4,
        "the body faces the turned camera: {now} vs {cam}"
    );
}

/// The bit set that first holds a mouse bit enables the free look (`0x5fa242`-`0x5fa264`): motion
/// the pass took before it was the cursor's, and turns nothing; motion after it turns the look.
#[test]
fn motion_before_the_press_that_starts_the_look_turns_nothing() {
    use bevy::input::mouse::{MouseButtonInput, MouseMotion};
    use bevy::prelude::*;
    use bevy::window::WindowEvent;
    #[derive(Resource, Default)]
    struct Burst(Option<bool>);
    fn deliver(
        mut burst: ResMut<Burst>,
        mut edges: MessageWriter<MouseButtonInput>,
        mut moves: MessageWriter<MouseMotion>,
        mut window: MessageWriter<WindowEvent>,
    ) {
        let Some(after) = burst.0.take() else {
            return;
        };
        let press = MouseButtonInput {
            button: MouseButton::Right,
            state: bevy::input::ButtonState::Pressed,
            window: Entity::PLACEHOLDER,
        };
        let motion = MouseMotion {
            delta: Vec2::new(-200.0, 0.0),
        };
        if after {
            edges.write(press);
            window.write(WindowEvent::MouseButtonInput(press));
        }
        moves.write(motion);
        window.write(WindowEvent::MouseMotion(motion));
        if !after {
            edges.write(press);
            window.write(WindowEvent::MouseButtonInput(press));
        }
    }
    let mut turned = Vec::new();
    for after in [false, true] {
        let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
            return;
        };
        uncovered(&mut rig);
        rig.app.init_resource::<Burst>().add_systems(First, deliver);
        lua(&mut rig, r#"SetBinding("BUTTON2", "TURNORACTION")"#);
        rig.run(2);
        {
            let world = rig.app.world_mut();
            world.resource_mut::<crate::player::Player>().settling = false;
            let mut q = world.query::<&mut bevy::window::Window>();
            for mut w in q.iter_mut(world) {
                w.focused = true;
                let centre = Vec2::new(w.width(), w.height()) / 2.0;
                w.set_cursor_position(Some(centre));
            }
        }
        rig.run(1);
        let yaw = |rig: &mut Rig| {
            let world = rig.app.world_mut();
            let mut q = world.query_filtered::<&crate::player::FlyCam, With<Camera>>();
            q.single(world).expect("the camera").yaw()
        };
        let before = yaw(&mut rig);
        rig.app.world_mut().resource_mut::<Burst>().0 = Some(after);
        rig.run(1);
        let looking = rig
            .app
            .world()
            .resource::<crate::player::CameraControl>()
            .is_looking();
        assert!(looking, "the press started the look");
        turned.push(crate::units::creature_anim::wrap_pi(yaw(&mut rig) - before).abs() > 0.1);
    }
    assert_eq!(turned, [false, true]);
}

/// The relative move reads the mouse bits as the pass's bindings leave them: the clear of the last
/// one puts the mouse back to the cursor (`0x512dc0` at `0x5fa569`), so motion after the release
/// turns nothing, a `MouselookStart`'s bit going with the button's (`0x5fa450` at `0x5fc6a3`);
/// motion ahead of it turns the look.
#[test]
fn motion_after_the_release_that_ends_the_look_turns_nothing() {
    use bevy::input::mouse::{MouseButtonInput, MouseMotion};
    use bevy::prelude::*;
    use bevy::window::WindowEvent;
    #[derive(Resource, Default)]
    struct Burst(Option<(bool, bool)>);
    fn deliver(
        mut burst: ResMut<Burst>,
        mut edges: MessageWriter<MouseButtonInput>,
        mut moves: MessageWriter<MouseMotion>,
        mut window: MessageWriter<WindowEvent>,
    ) {
        let Some((pressed, after)) = burst.0.take() else {
            return;
        };
        let edge = MouseButtonInput {
            button: MouseButton::Right,
            state: if pressed {
                bevy::input::ButtonState::Pressed
            } else {
                bevy::input::ButtonState::Released
            },
            window: Entity::PLACEHOLDER,
        };
        if pressed {
            edges.write(edge);
            window.write(WindowEvent::MouseButtonInput(edge));
            return;
        }
        let motion = MouseMotion {
            delta: Vec2::new(-200.0, 0.0),
        };
        if after {
            edges.write(edge);
            window.write(WindowEvent::MouseButtonInput(edge));
        }
        moves.write(motion);
        window.write(WindowEvent::MouseMotion(motion));
        if !after {
            edges.write(edge);
            window.write(WindowEvent::MouseButtonInput(edge));
        }
    }
    let mut turned = Vec::new();
    for (after, scripted) in [(true, false), (false, false), (true, true), (false, true)] {
        let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
            return;
        };
        uncovered(&mut rig);
        rig.app.init_resource::<Burst>().add_systems(First, deliver);
        lua(&mut rig, r#"SetBinding("BUTTON2", "TURNORACTION")"#);
        rig.run(2);
        {
            let world = rig.app.world_mut();
            world.resource_mut::<crate::player::Player>().settling = false;
            let mut q = world.query::<&mut bevy::window::Window>();
            for mut w in q.iter_mut(world) {
                w.focused = true;
                let centre = Vec2::new(w.width(), w.height()) / 2.0;
                w.set_cursor_position(Some(centre));
            }
        }
        rig.run(1);
        // `MouselookStart`'s bit set, which engages the look in its call (`0x6047e0` at `0x5fa264`).
        if scripted {
            crate::player::mover_sync::mouselook(rig.app.world_mut(), true);
        }
        rig.app.world_mut().resource_mut::<Burst>().0 = Some((true, after));
        rig.run(2);
        let looking = |rig: &Rig| {
            rig.app
                .world()
                .resource::<crate::player::CameraControl>()
                .is_looking()
        };
        assert!(looking(&rig), "the press started the look");
        let yaw = |rig: &mut Rig| {
            let world = rig.app.world_mut();
            let mut q = world.query_filtered::<&crate::player::FlyCam, With<Camera>>();
            q.single(world).expect("the camera").yaw()
        };
        let before = yaw(&mut rig);
        rig.app.world_mut().resource_mut::<Burst>().0 = Some((false, after));
        rig.run(1);
        assert!(!looking(&rig), "the release ended the look");
        turned.push(crate::units::creature_anim::wrap_pi(yaw(&mut rig) - before).abs() > 0.1);
    }
    assert_eq!(turned, [false, true, false, true]);
}

/// A press, its release and motion in one pass: the release's clear puts the mouse back to the
/// cursor (`0x512dc0` at `0x5fa569`) before any look is engaged, so the motion is the cursor's
/// and turns nothing, the idle's look included.
#[test]
fn motion_after_a_press_and_its_release_in_one_pass_turns_nothing() {
    use bevy::input::mouse::{MouseButtonInput, MouseMotion};
    use bevy::prelude::*;
    use bevy::window::WindowEvent;
    #[derive(Resource, Default)]
    struct Burst(Option<bool>);
    fn deliver(
        mut burst: ResMut<Burst>,
        mut edges: MessageWriter<MouseButtonInput>,
        mut moves: MessageWriter<MouseMotion>,
        mut window: MessageWriter<WindowEvent>,
    ) {
        let Some(release_first) = burst.0.take() else {
            return;
        };
        let edge = |state| MouseButtonInput {
            button: MouseButton::Right,
            state,
            window: Entity::PLACEHOLDER,
        };
        let press = edge(bevy::input::ButtonState::Pressed);
        let release = edge(bevy::input::ButtonState::Released);
        let motion = MouseMotion {
            delta: Vec2::new(-200.0, 0.0),
        };
        edges.write(press);
        window.write(WindowEvent::MouseButtonInput(press));
        if release_first {
            edges.write(release);
            window.write(WindowEvent::MouseButtonInput(release));
        }
        moves.write(motion);
        window.write(WindowEvent::MouseMotion(motion));
        if !release_first {
            edges.write(release);
            window.write(WindowEvent::MouseButtonInput(release));
        }
    }
    let mut turned = Vec::new();
    for release_first in [true, false] {
        let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
            return;
        };
        uncovered(&mut rig);
        rig.app.init_resource::<Burst>().add_systems(First, deliver);
        lua(&mut rig, r#"SetBinding("BUTTON2", "TURNORACTION")"#);
        rig.run(2);
        {
            let world = rig.app.world_mut();
            world.resource_mut::<crate::player::Player>().settling = false;
            let mut q = world.query::<&mut bevy::window::Window>();
            for mut w in q.iter_mut(world) {
                w.focused = true;
                let centre = Vec2::new(w.width(), w.height()) / 2.0;
                w.set_cursor_position(Some(centre));
            }
        }
        rig.run(1);
        let yaw = |rig: &mut Rig| {
            let world = rig.app.world_mut();
            let mut q = world.query_filtered::<&crate::player::FlyCam, With<Camera>>();
            q.single(world).expect("the camera").yaw()
        };
        let before = yaw(&mut rig);
        rig.app.world_mut().resource_mut::<Burst>().0 = Some(release_first);
        rig.run(2);
        turned.push(crate::units::creature_anim::wrap_pi(yaw(&mut rig) - before).abs() > 0.1);
    }
    assert_eq!(turned, [false, true]);
}

/// The bit set that first holds a mouse bit enables the free look inside its call (`0x6047e0` at
/// `0x5fa264`), so a relative move after it turns the look as the pass takes it (`0x5fba60` at
/// `0x512ce7`): a right press, motion, then a left press in one pass leave the body facing the
/// camera the motion turned, the left press's sync (`0x6023d0` at `0x5fa2bc`) reading it.
#[test]
fn a_press_then_motion_then_the_other_press_in_one_pass_face_the_turned_camera() {
    use bevy::input::mouse::{MouseButtonInput, MouseMotion};
    use bevy::prelude::*;
    use bevy::window::WindowEvent;
    #[derive(Resource, Default)]
    struct Burst(bool);
    fn deliver(
        mut burst: ResMut<Burst>,
        mut edges: MessageWriter<MouseButtonInput>,
        mut moves: MessageWriter<MouseMotion>,
        mut window: MessageWriter<WindowEvent>,
    ) {
        if !std::mem::take(&mut burst.0) {
            return;
        }
        let press = |button| MouseButtonInput {
            button,
            state: bevy::input::ButtonState::Pressed,
            window: Entity::PLACEHOLDER,
        };
        let motion = MouseMotion {
            delta: Vec2::new(-200.0, 0.0),
        };
        edges.write(press(MouseButton::Right));
        window.write(WindowEvent::MouseButtonInput(press(MouseButton::Right)));
        moves.write(motion);
        window.write(WindowEvent::MouseMotion(motion));
        edges.write(press(MouseButton::Left));
        window.write(WindowEvent::MouseButtonInput(press(MouseButton::Left)));
    }
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.app.init_resource::<Burst>().add_systems(First, deliver);
    lua(&mut rig, r#"SetBinding("BUTTON2", "TURNORACTION")"#);
    lua(&mut rig, r#"SetBinding("BUTTON1", "CAMERAORSELECTORMOVE")"#);
    rig.run(2);
    {
        let world = rig.app.world_mut();
        world.resource_mut::<crate::player::Player>().settling = false;
        let mut q = world.query::<&mut bevy::window::Window>();
        for mut w in q.iter_mut(world) {
            w.focused = true;
            let centre = Vec2::new(w.width(), w.height()) / 2.0;
            w.set_cursor_position(Some(centre));
        }
    }
    rig.run(1);
    let yaw = |rig: &mut Rig| {
        let world = rig.app.world_mut();
        let mut q = world.query_filtered::<&crate::player::FlyCam, With<Camera>>();
        q.single(world).expect("the camera").yaw()
    };
    // The camera off the body, so the left press's sync has a facing to set either way.
    let facing = rig.app.world().resource::<crate::player::Player>().facing();
    set_camera_yaw(&mut rig, crate::units::creature_anim::wrap_pi(facing + 0.5));
    let before = yaw(&mut rig);
    rig.app.world_mut().resource_mut::<Burst>().0 = true;
    rig.run(2);
    let cam = yaw(&mut rig);
    let now = rig.app.world().resource::<crate::player::Player>().facing();
    let off = |a: f32, b: f32| crate::units::creature_anim::wrap_pi(a - b).abs();
    assert!(off(cam, before) > 0.1, "the motion turned the camera");
    assert!(
        off(now, cam) < 1e-4,
        "the body faces the turned camera: {now} vs {cam}"
    );
}

/// `TurnOrActionStop` clears the one turn bit whoever set it (`0x5fa450` at `0x5fc6a3`): a
/// `MouselookStart`'s with no button ends inside the call, `IsMouselooking` answering it there,
/// and a held right button's ends its look.
#[test]
fn turn_or_action_stop_ends_a_scripted_look_and_a_held_buttons() {
    use bevy::input::mouse::MouseButtonInput;
    use bevy::prelude::*;
    use bevy::window::WindowEvent;
    #[derive(Resource, Default)]
    struct Press(bool);
    fn deliver(
        mut press: ResMut<Press>,
        mut edges: MessageWriter<MouseButtonInput>,
        mut window: MessageWriter<WindowEvent>,
    ) {
        if std::mem::take(&mut press.0) {
            let edge = MouseButtonInput {
                button: MouseButton::Right,
                state: bevy::input::ButtonState::Pressed,
                window: Entity::PLACEHOLDER,
            };
            edges.write(edge);
            window.write(WindowEvent::MouseButtonInput(edge));
        }
    }
    let mut ended = Vec::new();
    for button in [false, true] {
        let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
            return;
        };
        uncovered(&mut rig);
        rig.app.init_resource::<Press>().add_systems(First, deliver);
        lua(&mut rig, r#"SetBinding("BUTTON2", "TURNORACTION")"#);
        rig.run(2);
        {
            let world = rig.app.world_mut();
            world.resource_mut::<crate::player::Player>().settling = false;
            let mut q = world.query::<&mut bevy::window::Window>();
            for mut w in q.iter_mut(world) {
                w.focused = true;
                let centre = Vec2::new(w.width(), w.height()) / 2.0;
                w.set_cursor_position(Some(centre));
            }
        }
        rig.run(1);
        if button {
            rig.app.world_mut().resource_mut::<Press>().0 = true;
        } else {
            key_event(&mut rig);
            super::live::with_live_world(rig.app.world_mut(), |s| {
                s.run_binding("MouselookStart()")
            })
            .expect("a VM")
            .expect("the body runs");
        }
        rig.run(2);
        let looking = |rig: &Rig| {
            rig.app
                .world()
                .resource::<crate::player::CameraControl>()
                .is_looking()
        };
        assert!(looking(&rig), "the look is on (button {button})");
        key_event(&mut rig);
        let answers = super::live::with_live_world(rig.app.world_mut(), |s| {
            let before = s.eval::<Option<i32>>("return IsMouselooking()")?;
            s.run_binding("TurnOrActionStop()")?;
            mlua::Result::Ok((before, s.eval::<Option<i32>>("return IsMouselooking()")?))
        })
        .expect("a VM")
        .expect("the body runs");
        assert_eq!(
            answers,
            (Some(1), None),
            "IsMouselooking answers the look before the call and its clear in it (button {button})"
        );
        rig.run(2);
        ended.push(!looking(&rig));
    }
    assert_eq!(ended, [true, true]);
}

/// Each axis's key starts its channel in its call and its Stop stops it there: the sync's move,
/// strafe and turn emitters set their started bits on the start (`0x5faf70`, `0x5fb071`,
/// `0x5fb169`) and clear them on the stop (`0x5faede`, `0x5fb004`, `0x5fb0ff`).
#[test]
fn each_axis_key_starts_and_stops_its_channel_in_its_call() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    uncovered(&mut rig);
    rig.run(1);
    let started = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::player::Player>()
            .synced
            .started()
    };
    let mut seen = Vec::new();
    for command in [
        "MOVEFORWARD",
        "MOVEBACKWARD",
        "STRAFELEFT",
        "STRAFERIGHT",
        "TURNLEFT",
        "TURNRIGHT",
    ] {
        key_body(&mut rig, command);
        let on = started(&rig);
        super::live::with_live_world(rig.app.world_mut(), |s| s.execute_binding(command, false))
            .expect("a VM")
            .expect("the body runs");
        seen.push((command, on, started(&rig)));
    }
    let off = [0; 4];
    assert_eq!(
        seen,
        [
            ("MOVEFORWARD", [1, 0, 0, 0], off),
            ("MOVEBACKWARD", [-1, 0, 0, 0], off),
            ("STRAFELEFT", [0, 1, 0, 0], off),
            ("STRAFERIGHT", [0, -1, 0, 0], off),
            ("TURNLEFT", [0, 0, 0, 1], off),
            ("TURNRIGHT", [0, 0, 0, -1], off),
        ]
    );
}

/// A seated player's move key under the mouse look stands it and faces the camera inside the call:
/// the move emitter's stand syncs the free look's facing (`0x5faf05`, then `0x6023d0` at
/// `0x5faf21`); with no look the facing stays.
#[test]
fn a_seated_move_under_the_look_faces_the_camera_inside_its_call() {
    use bevy::prelude::With;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let mut seen = Vec::new();
    for look in [false, true] {
        rig.run(1);
        lua(&mut rig, "SitStandOrDescendStart()");
        rig.run(1);
        if look {
            lua(&mut rig, "MouselookStart()");
        }
        let facing = rig.app.world().resource::<crate::player::Player>().facing();
        let world = rig.app.world_mut();
        let cam = {
            let mut q =
                world.query_filtered::<&mut crate::player::FlyCam, With<bevy::prelude::Camera>>();
            let mut cam = q.single_mut(world).expect("the camera");
            cam.set_yaw_for_test(facing + 1.0);
            facing + 1.0
        };
        key_body(&mut rig, "MOVEFORWARD");
        let now = rig.app.world().resource::<crate::player::Player>().facing();
        seen.push((look, now == cam, now == facing));
        key_event(&mut rig);
        super::live::with_live_world(rig.app.world_mut(), |s| {
            s.execute_binding("MOVEFORWARD", false)?;
            s.run("MouselookStop()")
        })
        .expect("a VM")
        .expect("the body runs");
    }
    assert_eq!(seen, [(false, false, true), (true, true, false)]);
}

/// The rig streams no terrain, so its loading cover never drops on its own: it is down from the
/// next frame on, as a live login's is by now.
pub(super) fn uncovered(rig: &mut Rig) {
    use bevy::prelude::ResMut;
    rig.app.add_systems(
        bevy::prelude::First,
        |mut screen: ResMut<crate::ui_host::loading_screen::LoadingScreen>| {
            if screen.covering() {
                *screen = crate::ui_host::loading_screen::LoadingScreen::default();
            }
        },
    );
}
