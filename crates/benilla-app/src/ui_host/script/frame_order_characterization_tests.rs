//! Characterization of one frame's order (#1368): two kinds of work in the same frame, a key press
//! and a packet, a binding and an `OnUpdate`, a press's refusal line and a handler's event, and the
//! packets each sends, read off the `login_full` tap. 12340 runs a frame as input (`0x480410` at
//! `0x47f12d`), the network poll (`0x47dc20` at `0x47f149`), the posted events (`0x480bd0`), the
//! idle (`0x47dbc0` at `0x47f15b`) and the paint (`0x47dc50` at `0x47f163`).

use benilla_protocol::field::{
    FIELD_PLAYER_BYTES_2, FIELD_PLAYER_FIELD_COINAGE, FIELD_UNIT_BYTES_1,
};
use benilla_protocol::SessionEvent;
use bevy::input::keyboard::{Key, KeyboardInput, NativeKey};
use bevy::input::ButtonState;
use bevy::prelude::*;
use crossbeam_channel::Receiver;

use super::characterization_tests::{npc_create, pin, self_values, Rig, ME, OBJECT_TYPE_PLAYER};
use benilla_session::net::ClientCommand;

/// The banker the refusal scenario opens.
const BANKER: u64 = 0xF130_0000_0200_0001;
/// Sprint and Evasion: no power cost and no target.
const SPRINT: u32 = 2983;
const EVASION: u32 = 5277;

/// The keys the next frame delivers, in arrival order, `true` for a press.
#[derive(Resource, Default)]
struct RigKeys(Vec<(KeyCode, bool)>);

/// Deliver the frame's keys as the OS does, the message and the button plane, after the loading
/// screen's swallow: the rig streams no terrain, so its cover never drops, where a live login's
/// does once the world around it is resident.
fn deliver_keys(
    mut keys: ResMut<RigKeys>,
    mut plane: ResMut<ButtonInput<KeyCode>>,
    mut out: MessageWriter<KeyboardInput>,
) {
    for (code, down) in keys.0.drain(..) {
        if down {
            plane.press(code);
        } else {
            plane.release(code);
        }
        out.write(KeyboardInput {
            key_code: code,
            logical_key: Key::Unidentified(NativeKey::Unidentified),
            state: if down {
                ButtonState::Pressed
            } else {
                ButtonState::Released
            },
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        });
    }
}

/// `F6`, down or up, in the next frame.
fn key(rig: &mut Rig, down: bool) {
    key_code(rig, KeyCode::F6, down);
}

/// `code`, down or up, in the next frame, after the keys already queued for it.
pub(super) fn key_code(rig: &mut Rig, code: KeyCode, down: bool) {
    if !rig.app.world().contains_resource::<RigKeys>() {
        rig.app.init_resource::<RigKeys>().add_systems(
            PreUpdate,
            deliver_keys.after(crate::ui_host::loading_screen::input::CoverInput),
        );
    }
    rig.app
        .world_mut()
        .resource_mut::<RigKeys>()
        .0
        .push((code, down));
}

/// Run `chunk` with the `World` lent, as a script call between frames runs.
fn lua(rig: &mut Rig, chunk: &str) {
    super::live::with_live_world(rig.app.world_mut(), |s| s.run(chunk))
        .expect("a VM")
        .expect("the chunk runs");
}

/// A shown keyboard frame whose key down logs `PRESS <key>` into the observer's log and runs `then`.
fn press_frame(rig: &mut Rig, then: &str) {
    lua(
        rig,
        &format!(
            r#"local f = CreateFrame("Frame", "CharzKeys", UIParent)
               f:SetAllPoints(UIParent)
               f:EnableKeyboard(true)
               f:SetScript("OnKeyDown", function(_, k)
                   CHARZ_LOG[#CHARZ_LOG + 1] = "PRESS\t" .. k .. "\t"
                   {then}
               end)
               f:Show()"#
        ),
    );
}

/// Our purchased bank bag slots, `PLAYER_BYTES_2` byte 2.
fn bank_slots(n: u32) -> SessionEvent {
    self_values(&[(FIELD_PLAYER_BYTES_2, n << 16)])
}

/// The casts and the time-sync answers the tap saw, in send order.
fn sends(rx: &Receiver<ClientCommand>) -> Vec<String> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::CastSpell { spell_id, .. } => Some(format!("cast {spell_id}")),
            ClientCommand::TimeSyncResp { counter, .. } => Some(format!("time sync {counter}")),
            _ => None,
        })
        .collect()
}

/// A key press and a packet's event in one frame: the input pass (`0x480410` at `0x47f12d`) runs
/// the press before the poll runs the packet's handler (`0x47dc20` at `0x47f149`).
#[test]
fn a_press_and_a_packets_event_in_one_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    press_frame(&mut rig, "");
    rig.run(1);
    rig.take();
    key(&mut rig, true);
    let seen = rig.packets(vec![bank_slots(1)], 1);
    key(&mut rig, false);
    rig.run(1);
    assert_eq!(
        pin(&seen, &["PRESS", "PLAYERBANKBAGSLOTS_CHANGED"], &[]),
        ["PRESS F6", "PLAYERBANKBAGSLOTS_CHANGED"]
    );
}

/// A press whose call refuses (`PurchaseSlot` short of the price) and a packet's event in one frame:
/// the refusal line shows inside the press's call (`0x57bc2a` -> `0x57bc2c`), in the input pass
/// before the poll, so it reads the slot count the packet has not yet moved.
#[test]
fn a_presss_refusal_line_and_a_handlers_event_in_one_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(
        vec![
            npc_create(BANKER, 0x20000),
            SessionEvent::ShowBank { banker: BANKER },
            bank_slots(1),
            self_values(&[(FIELD_PLAYER_FIELD_COINAGE, 0)]),
        ],
        2,
    );
    press_frame(&mut rig, "PurchaseSlot()");
    rig.run(1);
    rig.take();
    key(&mut rig, true);
    let seen = rig.packets(vec![bank_slots(2)], 1);
    key(&mut rig, false);
    rig.run(1);
    assert_eq!(
        pin(
            &seen,
            &["PRESS", "UI_ERROR_MESSAGE", "PLAYERBANKBAGSLOTS_CHANGED"],
            &["bankslots"]
        ),
        [
            "PRESS F6 | bankslots=?",
            "UI_ERROR_MESSAGE You can't afford that. | bankslots=1",
            "PLAYERBANKBAGSLOTS_CHANGED | bankslots=2",
        ]
    );
}

/// The tapped client with Sprint and Evasion in the book and `F6` bound to Sprint.
fn caster() -> Option<(Rig, Receiver<ClientCommand>)> {
    let (mut rig, rx) = Rig::login_tapped(
        vec![SessionEvent::SpellBook {
            spell_ids: vec![SPRINT, EVASION],
            cooldowns: Vec::new(),
        }],
        &[OBJECT_TYPE_PLAYER],
    )?;
    lua(&mut rig, r#"SetBindingSpell("F6", "Sprint")"#);
    rig.run(1);
    sends(&rx);
    Some((rig, rx))
}

/// A binding's cast (a `SPELL` binding casts on the key's release) and an `OnUpdate`'s cast in one
/// frame, read off the tap: the input pass runs the binding before the paint's layer update runs
/// the `OnUpdate` (`0x47f12d` before `0x47f163` -> `0x495320`).
#[test]
fn a_bindings_cast_and_an_on_update_cast_in_one_frame() {
    let Some((mut rig, rx)) = caster() else {
        return;
    };
    lua(
        &mut rig,
        r#"local f = CreateFrame("Frame")
           f:SetScript("OnUpdate", function()
               if CHARZ_CAST then CHARZ_CAST = nil CastSpellByName("Evasion") end
           end)"#,
    );
    key(&mut rig, true);
    rig.run(1);
    key(&mut rig, false);
    lua(&mut rig, "CHARZ_CAST = true");
    rig.run(1);
    assert_eq!(
        sends(&rx),
        [format!("cast {SPRINT}"), format!("cast {EVASION}")],
        "the binding's cast goes out ahead of the OnUpdate's"
    );
}

/// A binding's cast and a handler's send (the time sync's answer) in one frame, read off the tap:
/// the binding casts in the input pass, before the poll's handler answers (`0x47f12d` before
/// `0x47f149`).
#[test]
fn a_bindings_cast_and_a_handlers_send_in_one_frame() {
    let Some((mut rig, rx)) = caster() else {
        return;
    };
    key(&mut rig, true);
    rig.run(1);
    key(&mut rig, false);
    rig.send(SessionEvent::TimeSyncReq { counter: 7 });
    rig.run(1);
    assert_eq!(
        sends(&rx),
        [format!("cast {SPRINT}"), "time sync 7".to_string()]
    );
}

/// The idle's handler list (`0x4804f0`) as 12340 keeps it: the console's at 7.0 ahead of all
/// (`0x76601d`); the glue idle from process start
/// (`0x4dbb27`) runs behind every later registration; the world init registers the zone sounds'
/// idle and the water sounds' at 0.0 (`0x4055e7` -> `0x4c9bd7`, `0x4c9bdf` -> `0x4d2747`), equal
/// priorities running last-registered first (`0x4804f0`), so the water sounds run ahead of the
/// zone sounds; after a fresh login the client idle runs ahead of the UI idle, the UI init
/// (`0x4055f6`) registering before the world entry (`0x40566e`); a `/reload` re-registers the UI
/// idle inside its shutdown and init (`0x52b03e`, `0x52b043`), in front of the client idle; and a
/// character with no auto-ranged spell enters melee, which registers nothing (`0x6e4a94` ->
/// `0x6e2610`).
#[test]
fn the_idle_lists_order_after_a_login_a_reload_and_an_attack() {
    use crate::game_loop::{IdleHandler, IdleList};
    use IdleHandler::{Client, Console, Glue, Movement, Ui, WaterSounds, WorldFrame, ZoneSounds};
    const MOB: u64 = 0xF130_0000_0300_0001;
    // A human (faction template 1) against a monster (14), hostile to all.
    let Some(mut rig) = Rig::login(&[
        OBJECT_TYPE_PLAYER,
        (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
    ]) else {
        return;
    };
    let order = |rig: &Rig| rig.app.world().resource::<IdleList>().order();
    assert_eq!(
        order(&rig),
        [
            Console,
            Movement,
            Client,
            Ui,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame
        ],
        "a fresh login"
    );
    lua(&mut rig, "ReloadUI()");
    rig.run(3);
    assert_eq!(
        order(&rig),
        [
            Console,
            Movement,
            Ui,
            Client,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame
        ],
        "after a /reload"
    );
    rig.packets(
        vec![
            npc_create(MOB, 0),
            SessionEvent::ObjectValues {
                guid: MOB,
                fields: benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE,
                    14,
                )]),
            },
        ],
        2,
    );
    let mob = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&MOB];
    {
        let mut selection = rig
            .app
            .world_mut()
            .resource_mut::<crate::target::Selection>();
        selection.target = Some(mob);
        selection.guid = Some(MOB);
    }
    lua(&mut rig, "StartAttack()");
    rig.run(1);
    assert_eq!(
        order(&rig),
        [
            Console,
            Movement,
            Ui,
            Client,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame
        ],
        "a melee attack"
    );
    rig.packets(
        vec![SessionEvent::AttackStop {
            attacker: ME,
            victim: MOB,
            face_victim: false,
        }],
        1,
    );
    assert_eq!(
        order(&rig),
        [
            Console,
            Movement,
            Ui,
            Client,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame
        ],
        "the attack stopped"
    );
}

/// The idles that ran, in run order.
#[derive(Resource, Default)]
struct IdleTurns(Vec<&'static str>);

fn movement_turn(mut turns: ResMut<IdleTurns>) {
    turns.0.push("movement");
}

fn client_turn(mut turns: ResMut<IdleTurns>) {
    turns.0.push("client");
}

fn ui_turn(mut turns: ResMut<IdleTurns>) {
    turns.0.push("ui");
}

fn world_frame_turn(mut turns: ResMut<IdleTurns>) {
    turns.0.push("world frame");
}

/// The movement idle (`0x6f1490`) runs ahead of the client and UI idles in every frame: it
/// registers at 2.0 (`0x4015d3`, from `0x405662`), above their 0.0 (`0x40566e`, `0x52ae4f`), and
/// the list runs by priority first (`0x4804f0`), so a `/reload`'s re-registration of the UI idle
/// never passes it; the world frame's idle (-1000.0, `0x4fae91`) runs behind them all.
#[test]
fn the_movement_idle_runs_ahead_of_the_client_and_ui_idles() {
    use crate::game_loop::{IdleHandler, IdleWork};
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.app
        .init_resource::<IdleTurns>()
        .add_systems(
            IdleWork(IdleHandler::Movement),
            movement_turn.before(crate::player::PlayerControlSet),
        )
        .add_systems(IdleWork(IdleHandler::Client), client_turn)
        .add_systems(IdleWork(IdleHandler::Ui), ui_turn)
        .add_systems(IdleWork(IdleHandler::WorldFrame), world_frame_turn);
    let frame = |rig: &mut Rig| {
        rig.app.world_mut().resource_mut::<IdleTurns>().0.clear();
        rig.run(1);
        rig.app.world().resource::<IdleTurns>().0.clone()
    };
    assert_eq!(
        frame(&mut rig),
        ["movement", "client", "ui", "world frame"],
        "a fresh login"
    );
    lua(&mut rig, "ReloadUI()");
    rig.run(3);
    assert_eq!(
        frame(&mut rig),
        ["movement", "ui", "client", "world frame"],
        "after a /reload"
    );
}

/// Auto Shot, the hunter's auto-ranged spell (`AttributesEx4 & 0x1000000`).
const AUTO_SHOT: u32 = 75;
/// The monster the hunter scenarios attack.
const PREY: u64 = 0xF130_0000_0300_0002;

/// The tapped client as a level-80 hunter who knows Auto Shot, `autoRangedCombat` at its default.
fn hunter() -> Option<(Rig, Receiver<ClientCommand>)> {
    let (mut rig, rx) = Rig::login_tapped(
        vec![SessionEvent::SpellBook {
            spell_ids: vec![AUTO_SHOT],
            cooldowns: Vec::new(),
        }],
        &[
            OBJECT_TYPE_PLAYER,
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
        ],
    )?;
    rig.run(1);
    Some((rig, rx))
}

/// A hostile monster `yards` ahead of us on our facing (+X), selected.
pub(super) fn prey_ahead(rig: &mut Rig, yards: f32) {
    let mut create = npc_create(PREY, 0);
    if let SessionEvent::ObjectCreate { position, .. } = &mut create {
        *position = [-8949.95 + yards, -132.493, 83.5312];
    }
    rig.packets(
        vec![
            create,
            SessionEvent::ObjectValues {
                guid: PREY,
                fields: benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE,
                    14,
                )]),
            },
        ],
        2,
    );
    let prey = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&PREY];
    let mut selection = rig
        .app
        .world_mut()
        .resource_mut::<crate::target::Selection>();
    selection.target = Some(prey);
    selection.guid = Some(PREY);
}

/// The attack's sends the tap saw, in send order.
fn attack_sends(rx: &Receiver<ClientCommand>) -> Vec<String> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::AttackSwing { .. } => Some("swing".to_string()),
            ClientCommand::AttackStop => Some("stop".to_string()),
            ClientCommand::CastSpell { spell_id, .. } => Some(format!("cast {spell_id}")),
            ClientCommand::CancelAutoRepeat => Some("cancel repeat".to_string()),
            _ => None,
        })
        .collect()
}

/// The idle list's handlers in run order: the movement idle (2.0, `0x4015d3`) leads, the world
/// frame's (-1000.0, `0x4fae91`) trails (`0x4804f0`).
fn idle_order(rig: &Rig) -> Vec<crate::game_loop::IdleHandler> {
    rig.app
        .world()
        .resource::<crate::game_loop::IdleList>()
        .order()
}

/// The auto-repeat signals among `seen`.
fn repeat_signals(seen: &[super::characterization_tests::Seen]) -> Vec<String> {
    pin(
        seen,
        &["START_AUTOREPEAT_SPELL", "STOP_AUTOREPEAT_SPELL"],
        &[],
    )
}

/// A hunter's `StartAttack` on a monster in melee reach, two frames: with `autoRangedCombat` on and
/// Auto Shot known the combat-mode enter takes its auto-ranged path and registers auto-combat in
/// front of the 0.0 handlers (`0x6e4995`-`0x6e49a3`, `0x6e4b3a`), whose idle swings once in melee
/// reach (`0x6e2c61` -> `0x6e2c8c`) and not again while the swing is sent (`0x71af90`).
#[test]
fn a_hunters_attack_in_melee_reach() {
    use crate::game_loop::IdleHandler::{
        AutoCombat, Client, Console, Glue, Movement, Ui, WaterSounds, WorldFrame, ZoneSounds,
    };
    let Some((mut rig, rx)) = hunter() else {
        return;
    };
    prey_ahead(&mut rig, 1.0);
    attack_sends(&rx);
    lua(&mut rig, "StartAttack()");
    rig.run(2);
    assert_eq!(
        idle_order(&rig),
        [
            Console,
            Movement,
            AutoCombat,
            Client,
            Ui,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame,
        ]
    );
    assert_eq!(attack_sends(&rx), ["swing"]);
}

/// A hunter's `SetCVar("autoRangedCombat", "0")` then `StartAttack` in one call, monster in melee
/// reach: the set stores the row inside its call and the enter reads it live
/// (`[0xbd091c]` at `0x6e4995`), so the zero term takes the melee enter (`0x6e4a94` -> `0x6e4a99`)
/// and auto-combat never registers; the swing goes out.
#[test]
fn a_hunters_auto_ranged_off_then_attack_in_one_call_enters_melee() {
    use crate::game_loop::IdleHandler::{
        Client, Console, Glue, Movement, Ui, WaterSounds, WorldFrame, ZoneSounds,
    };
    let Some((mut rig, rx)) = hunter() else {
        return;
    };
    prey_ahead(&mut rig, 1.0);
    attack_sends(&rx);
    lua(
        &mut rig,
        r#"SetCVar("autoRangedCombat", "0") StartAttack()"#,
    );
    rig.run(2);
    assert_eq!(
        idle_order(&rig),
        [
            Console,
            Movement,
            Client,
            Ui,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame,
        ]
    );
    assert_eq!(attack_sends(&rx), ["swing"]);
}

/// A hunter's `StartAttack` on a monster 20 yards ahead, two frames, then `StopAttack`: the
/// enter registers auto-combat (`0x6e4b3a`); beyond melee reach its idle takes Auto Shot up as the
/// auto-ranged spell, `START_AUTOREPEAT_SPELL` (`0x6e2d77` -> `0x7fe167`), and casts it facing the
/// monster, standing, inside its range (`0x6e2de7`); the cast's refusal shows once, its repeat
/// next frame inside 3 s silent (`0x80840b`). `StopAttack` tears the mode down: the spell's clear,
/// `STOP_AUTOREPEAT_SPELL` (`0x6e16a5` -> `0x7fe176`), and the unregister (`0x6e16e5`); no swing
/// was sent, so no stop goes out (`0x6e167a`-`0x6e168c`).
#[test]
fn a_hunters_attack_at_range() {
    use crate::game_loop::IdleHandler::{
        AutoCombat, Client, Console, Glue, Movement, Ui, WaterSounds, WorldFrame, ZoneSounds,
    };
    let Some((mut rig, rx)) = hunter() else {
        return;
    };
    prey_ahead(&mut rig, 20.0);
    attack_sends(&rx);
    rig.take();
    lua(&mut rig, "StartAttack()");
    let seen = rig.packets(Vec::new(), 2);
    assert_eq!(
        idle_order(&rig),
        [
            Console,
            Movement,
            AutoCombat,
            Client,
            Ui,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame,
        ]
    );
    assert_eq!(attack_sends(&rx), Vec::<String>::new());
    assert_eq!(
        pin(&seen, &["UI_ERROR_MESSAGE", "START_AUTOREPEAT_SPELL"], &[]),
        [
            "START_AUTOREPEAT_SPELL",
            "UI_ERROR_MESSAGE Must have a Ranged Weapon equipped"
        ]
    );
    lua(&mut rig, "StopAttack()");
    let seen = rig.packets(Vec::new(), 1);
    assert_eq!(
        idle_order(&rig),
        [
            Console,
            Movement,
            Client,
            Ui,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame,
        ]
    );
    assert_eq!(attack_sends(&rx), Vec::<String>::new());
    assert_eq!(repeat_signals(&seen), ["STOP_AUTOREPEAT_SPELL"]);
}

/// A hunter's Auto Shot press (`CastSpellByName`) on a monster 20 yards ahead, two frames: the
/// spell click hands the auto-ranged spell to the attack icon (`0x540598` -> `0x80da80`,
/// `0x80db30` -> `0x72c2b0`), whose enter registers auto-combat (`0x72c406` -> `0x6e4b3a`); its idle
/// then takes Auto Shot up and casts it, as [`a_hunters_attack_at_range`]. An `SMSG_ATTACKSTOP`
/// leaves the mode standing (`0x756770` calls no teardown).
#[test]
fn a_hunters_auto_shot_press_at_range() {
    use crate::game_loop::IdleHandler::{
        AutoCombat, Client, Console, Glue, Movement, Ui, WaterSounds, WorldFrame, ZoneSounds,
    };
    let Some((mut rig, rx)) = hunter() else {
        return;
    };
    prey_ahead(&mut rig, 20.0);
    attack_sends(&rx);
    rig.take();
    lua(&mut rig, r#"CastSpellByName("Auto Shot")"#);
    let seen = rig.packets(Vec::new(), 2);
    assert_eq!(
        idle_order(&rig),
        [
            Console,
            Movement,
            AutoCombat,
            Client,
            Ui,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame,
        ]
    );
    assert_eq!(
        (
            attack_sends(&rx),
            pin(&seen, &["UI_ERROR_MESSAGE", "START_AUTOREPEAT_SPELL"], &[])
        ),
        (
            Vec::<String>::new(),
            vec![
                "START_AUTOREPEAT_SPELL".to_string(),
                "UI_ERROR_MESSAGE Must have a Ranged Weapon equipped".to_string()
            ]
        )
    );
    rig.packets(
        vec![SessionEvent::AttackStop {
            attacker: ME,
            victim: PREY,
            face_victim: false,
        }],
        1,
    );
    assert_eq!(
        idle_order(&rig),
        [
            Console,
            Movement,
            AutoCombat,
            Client,
            Ui,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame,
        ]
    );
}

/// The camera's yaw as the rig holds it, and as the seated transform shows it.
fn camera_yaws(rig: &mut Rig) -> (f32, f32) {
    let mut q = rig.app.world_mut().query_filtered::<(
        &Transform,
        &crate::player::camera::FlyCam,
    ), With<benilla_world::view::WorldCamera>>();
    let (t, cam) = q.single(rig.app.world()).expect("the world camera");
    (cam.yaw(), t.rotation.to_euler(EulerRot::YXZ).0)
}

/// The angle from `a` to `b`, in `(-pi, pi]`.
fn turn(a: f32, b: f32) -> f32 {
    let d = (b - a).rem_euclid(std::f32::consts::TAU);
    if d > std::f32::consts::PI {
        d - std::f32::consts::TAU
    } else {
        d
    }
}

/// A camera call from an `OnUpdate` (`FlipCameraYaw`, `SetView`) shows in the same frame: the layer update (`0x495320`) runs
/// every `OnUpdate`, then the world update (`0x4fa5f0`, from the render `0x4fb080` -> `0x4faf90`)
/// places the camera (`0x607b00` at `0x4fa7bc`).
#[test]
fn an_on_updates_camera_call_shows_in_the_same_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    lua(
        &mut rig,
        r#"local f = CreateFrame("Frame", "CharzView", UIParent)
           f:SetScript("OnUpdate", function()
               if CHARZ_FLIP then CHARZ_FLIP = nil; FlipCameraYaw(180) end
               if CHARZ_VIEW then CHARZ_VIEW = nil; SetView(2) end
           end)
           f:Show()"#,
    );
    rig.run(2);
    let (held, shown) = camera_yaws(&mut rig);
    assert!(turn(held, shown).abs() < 0.05, "seated: {held} vs {shown}");
    lua(&mut rig, "CHARZ_FLIP = true");
    rig.run(1);
    let (held_after, shown_after) = camera_yaws(&mut rig);
    assert!(
        turn(held_after, shown_after).abs() < 0.05,
        "the flip is seated in its own frame: held {held_after}, shown {shown_after}"
    );
    assert!(
        (turn(shown, shown_after).abs() - std::f32::consts::PI).abs() < 0.2,
        "the camera turned half round in the frame: {shown} -> {shown_after}"
    );
    // `SetView` snaps the yaw to the view's, behind the character, in the frame it is called.
    lua(&mut rig, "CHARZ_VIEW = true");
    rig.run(1);
    let (held_view, shown_view) = camera_yaws(&mut rig);
    assert!(
        turn(held_view, shown_view).abs() < 0.05,
        "the view is seated in its own frame: held {held_view}, shown {shown_view}"
    );
    assert!(
        turn(shown, shown_view).abs() < 0.2,
        "SetView(2) turned the camera back in the frame: {shown_after} -> {shown_view}, from {shown}"
    );
}

/// The follow style each frame's camera update read, captured just ahead of it.
#[derive(Resource, Default)]
struct SeatStyles(Vec<crate::player::camera::FollowStyle>);

fn capture_seat_style(cfg: Res<crate::player::camera::FollowConfig>, mut seen: ResMut<SeatStyles>) {
    seen.0.push(cfg.style);
}

/// A camera CVar an `OnUpdate` sets reaches the camera in the same frame: `SetCVar` writes inside
/// its call in the layer update (`0x495320`), and the camera update (`0x607b00` at `0x4fa7bc`, in
/// the world update `0x4fa5f0`) reads `cameraSmoothStyle` after it.
#[test]
fn an_on_updates_camera_cvar_reaches_the_camera_in_the_same_frame() {
    use crate::player::camera::FollowStyle;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.app.init_resource::<SeatStyles>().add_systems(
        Update,
        capture_seat_style
            .in_set(crate::game_loop::WorldStep::Camera)
            .before(crate::player::CameraSeatSet),
    );
    lua(
        &mut rig,
        r#"local f = CreateFrame("Frame", "CharzCvar", UIParent)
           f:SetScript("OnUpdate", function()
               if CHARZ_STYLE then SetCVar("cameraSmoothStyle", CHARZ_STYLE); CHARZ_STYLE = nil end
           end)
           f:Show()"#,
    );
    rig.run(1);
    lua(&mut rig, r#"CHARZ_STYLE = "2""#);
    rig.run(1);
    lua(&mut rig, r#"CHARZ_STYLE = "0""#);
    rig.run(1);
    let seen = &rig.app.world().resource::<SeatStyles>().0;
    assert_eq!(
        seen[seen.len() - 2..],
        [FollowStyle::Always, FollowStyle::Never],
        "each frame's camera update reads the style its OnUpdate set: {seen:?}"
    );
}

/// The UI idle's sit leg sends its stand-state change inside the idle's call (`0x52b31b` ->
/// `0x6dcb40`), ahead of the AFK mark's `/afk` (`0x52b349`), both in the frame the idle reaches
/// five minutes; read off the tap. The leg reads the echoed stand byte (`0x52b2ea`) and the setter
/// compares nothing to the current state, so each idle sends again until the echo lands.
#[test]
fn the_idle_sit_leaves_in_the_ui_idles_turn() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    rx.try_iter().count();
    // Five minutes and a second with no input, in one frame of the real clock.
    rig.app
        .insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_secs(301),
        ));
    let mut frames = Vec::new();
    for _ in 0..3 {
        rig.run(1);
        rig.app
            .insert_resource(bevy::time::TimeUpdateStrategy::Automatic);
        let idle: Vec<String> = rx
            .try_iter()
            .filter_map(|c| match c {
                ClientCommand::StandStateChange { state } => Some(format!("stand {state}")),
                ClientCommand::Chat {
                    kind: benilla_session::net::ChatKind::Afk,
                    ..
                } => Some("afk".to_string()),
                _ => None,
            })
            .collect();
        frames.push(idle);
    }
    let first = frames
        .iter()
        .position(|f| !f.is_empty())
        .expect("the idle legs ran");
    assert_eq!(frames[first], ["stand 1", "afk"], "{frames:?}");
    assert!(
        frames[first + 1..].iter().all(|f| f == &["stand 1"]),
        "the sit again each idle before the echo, the AFK once: {frames:?}"
    );
    rig.packets(vec![self_values(&[(FIELD_UNIT_BYTES_1, 1)])], 1);
    rx.try_iter().count();
    rig.run(2);
    assert_eq!(stands_sent(&rx), 0, "the echo ends the leg");
}

/// The stand-state sends the tap saw.
fn stands_sent(rx: &Receiver<ClientCommand>) -> usize {
    rx.try_iter()
        .filter(|c| matches!(c, ClientCommand::StandStateChange { .. }))
        .count()
}

/// Hearthstone: a 10 s cast its caster's movement interrupts.
const HEARTHSTONE: u32 = 8690;

/// The tapped client with Hearthstone in the book, `F7` bound to it, `F6` to `MOVEFORWARD` and `F8`
/// to `TURNLEFT`.
fn hearth_caster() -> Option<(Rig, Receiver<ClientCommand>)> {
    let (mut rig, rx) = Rig::login_tapped(
        vec![SessionEvent::SpellBook {
            spell_ids: vec![HEARTHSTONE],
            cooldowns: Vec::new(),
        }],
        &[OBJECT_TYPE_PLAYER],
    )?;
    lua(
        &mut rig,
        r#"SetBindingSpell("F7", "Hearthstone")
           SetBinding("F6", "MOVEFORWARD")
           SetBinding("F8", "TURNLEFT")"#,
    );
    rig.run(1);
    rx.try_iter().count();
    Some((rig, rx))
}

/// The casts and their cancels the tap saw, in send order.
fn casts_and_cancels(rx: &Receiver<ClientCommand>) -> Vec<String> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::CastSpell { spell_id, .. } => Some(format!("cast {spell_id}")),
            ClientCommand::CancelCast { spell_id, .. } => Some(format!("cancel {spell_id}")),
            _ => None,
        })
        .collect()
}

/// A move key ends the running cast inside the move verb's call, in its input pass:
/// `MoveForwardStart` sets its bit, then runs the cast abort (`0x5fc22a` -> `0x5faa40` ->
/// `0x806620` -> `0x806200`) before the pass goes on; a turn key's start runs none. The rig's
/// loading cover holds the body still, so only the verb's abort can end the cast.
#[test]
fn a_move_key_ends_the_cast_in_its_input_pass() {
    let Some((mut rig, rx)) = hearth_caster() else {
        return;
    };
    key_code(&mut rig, KeyCode::F7, true);
    rig.run(1);
    // The cast on the release, then a turn, in one pass.
    key_code(&mut rig, KeyCode::F7, false);
    key_code(&mut rig, KeyCode::F8, true);
    rig.run(1);
    assert_eq!(
        casts_and_cancels(&rx),
        [format!("cast {HEARTHSTONE}")],
        "a turn's start runs no abort"
    );
    key_code(&mut rig, KeyCode::F8, false);
    key_code(&mut rig, KeyCode::F6, true);
    rig.run(1);
    assert_eq!(
        casts_and_cancels(&rx),
        [format!("cancel {HEARTHSTONE}")],
        "the move's start ends the cast in its own pass"
    );
}

/// A cast behind a move key in one input pass is not the one the move's abort ends: the abort runs
/// inside the move verb's call (`0x5fc22a`), before the cast is made.
#[test]
fn a_cast_behind_a_move_key_survives_the_moves_abort() {
    let Some((mut rig, rx)) = hearth_caster() else {
        return;
    };
    key_code(&mut rig, KeyCode::F7, true);
    rig.run(1);
    key_code(&mut rig, KeyCode::F6, true);
    key_code(&mut rig, KeyCode::F7, false);
    rig.run(1);
    assert_eq!(casts_and_cancels(&rx), [format!("cast {HEARTHSTONE}")]);
}

/// A move key pressed during a cast, ahead of a packet whose handler sends: the key's call ends
/// the cast there (`0x5fc22a`) and only queues its move start on the mover (`0x5faf70` ->
/// `0x72e5d0` -> `0x6ecb50` -> `0x6ec090`), so nothing else of the key leaves in the call; the
/// poll's handler sends next, and the movement idle's update sends the start after the poll in
/// the same frame (`0x6ef860` at `0x6f0b58`).
#[test]
fn a_move_key_during_a_cast_sends_its_cancel_in_the_call_and_queues_its_start() {
    let Some((mut rig, rx)) = hearth_caster() else {
        return;
    };
    lua(
        &mut rig,
        r#"local f = CreateFrame("Frame")
           f:RegisterEvent("PLAYERBANKBAGSLOTS_CHANGED")
           f:SetScript("OnEvent", function() SendChatMessage("hi", "SAY") end)"#,
    );
    key_code(&mut rig, KeyCode::F7, true);
    rig.run(1);
    key_code(&mut rig, KeyCode::F7, false);
    rig.run(1);
    rx.try_iter().count();
    let sent = |rx: &Receiver<ClientCommand>| -> Vec<&'static str> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::CancelCast { .. } => Some("cancel"),
                ClientCommand::Chat { .. } => Some("say"),
                ClientCommand::Move { .. } => Some("move"),
                _ => None,
            })
            .collect()
    };
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.execute_binding("MOVEFORWARD", true)
    })
    .expect("a VM")
    .expect("the body runs");
    let in_call = sent(&rx);
    rig.packets(vec![self_values(&[(FIELD_PLAYER_BYTES_2, 1 << 16)])], 1);
    assert_eq!((in_call, sent(&rx)), (vec!["cancel"], vec!["say", "move"]));
}

/// The AFK mirror each frame's movement idle read, captured just ahead of our control.
#[derive(Resource, Default)]
struct ControlAfk(Vec<u32>);

fn capture_control_afk(
    afk: Res<crate::frames::chat::away::AfkMirror>,
    mut seen: ResMut<ControlAfk>,
) {
    seen.0.push(afk.0);
}

/// An AFK player's move key clears the AFK inside its call, ahead of the movement idle that sends
/// the move start, as `MoveForwardStart`'s sync (`0x5fc234` -> `0x5fbbc0` -> `0x5fae70`) calls the
/// AFK clear (`0x5faf49`) before the move start (`0x5faf70`). The AFK packet is out and the mirror
/// clear when the press's frame reaches our control.
#[test]
fn an_afk_players_move_key_clears_the_afk_ahead_of_the_move_start() {
    let Some((mut rig, rx)) = hearth_caster() else {
        return;
    };
    rig.app.init_resource::<ControlAfk>().add_systems(
        crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
        capture_control_afk.before(crate::player::PlayerControlSet),
    );
    rig.app
        .world_mut()
        .resource_mut::<crate::frames::chat::away::AfkMirror>()
        .0 = 2;
    rig.run(1);
    rx.try_iter().count();
    key_code(&mut rig, KeyCode::F6, true);
    rig.run(1);
    let afk_sent = rx
        .try_iter()
        .filter(|c| {
            matches!(
                c,
                ClientCommand::Chat {
                    kind: benilla_session::net::ChatKind::Afk,
                    ..
                }
            )
        })
        .count();
    assert_eq!(afk_sent, 1, "the AFK clear goes out in the press's frame");
    let seen = &rig.app.world().resource::<ControlAfk>().0;
    assert_eq!(
        seen[seen.len() - 2..],
        [2, 0],
        "the press's movement idle reads the AFK already cleared: {seen:?}"
    );
}

/// The tap, and how many commands stood on it each time the UI idle's unique signals went out.
#[derive(Resource)]
struct TapAtFlush(Receiver<ClientCommand>, Vec<usize>);

fn count_at_flush(mut tap: ResMut<TapAtFlush>) {
    let n = tap.0.len();
    tap.1.push(n);
}

/// A held move key's start goes out in the movement idle, ahead of the UI idle's unique signals in
/// the same frame: the key's call only queues the start on the mover (`0x5faf70` -> `0x72e5d0`),
/// the movement idle at 2.0 (`0x6f1490`, registered at `0x4015d3`) sends it from its update
/// (`0x6ef860` at `0x6f0b58`), and the UI idle at 0.0 (`0x52af40`) sends the signals after it
/// (`0x52b247` -> `0x614760`). The input control's per-frame step (`0x5fab70`) reads no key, so the
/// held key sends no second start.
#[test]
fn a_held_keys_move_start_goes_out_ahead_of_the_ui_idles_signals() {
    let Some((mut rig, rx)) = hearth_caster() else {
        return;
    };
    rig.app
        .insert_resource(TapAtFlush(rx.clone(), Vec::new()))
        .add_systems(
            crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Ui),
            count_at_flush.after(super::live::flush_unique_signals),
        );
    rig.run(1);
    rx.try_iter().count();
    let frame = |rig: &mut Rig| {
        rig.app.world_mut().resource_mut::<TapAtFlush>().1.clear();
        rig.run(1);
        let at_flush = rig.app.world().resource::<TapAtFlush>().1.clone();
        let moves: Vec<usize> = rx
            .try_iter()
            .enumerate()
            .filter(|(_, c)| matches!(c, ClientCommand::Move { .. }))
            .map(|(i, _)| i)
            .collect();
        (moves, at_flush)
    };
    key_code(&mut rig, KeyCode::F6, true);
    let (pressed, at_flush) = frame(&mut rig);
    assert_eq!(at_flush.len(), 1, "one UI idle a frame");
    assert!(
        pressed.len() == 1 && pressed[0] < at_flush[0],
        "the start is on the tap when the signals go out: moves at {pressed:?}, {} commands at \
         the flush",
        at_flush[0]
    );
    let (held, _) = frame(&mut rig);
    assert!(
        held.is_empty(),
        "the held key starts nothing again: {held:?}"
    );
    key_code(&mut rig, KeyCode::F6, false);
    rig.run(1);
}

/// The mouse speed each frame's movement idle read, captured just ahead of our control.
#[derive(Resource, Default)]
struct ControlSpeeds(Vec<f32>);

fn capture_control_speed(
    look: Res<crate::player::camera::LookConfig>,
    mut seen: ResMut<ControlSpeeds>,
) {
    seen.0.push(look.sensitivity);
}

/// A press's `SetCVar` on a row the controls read reaches the movement idle in the same frame: the
/// set stores inside its call in the input pass (`0x480410`), and the movement idle (`0x6f1490`)
/// reads the row after it.
#[test]
fn a_presss_mouse_speed_reaches_the_movement_idle_in_the_same_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.app.init_resource::<ControlSpeeds>().add_systems(
        crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
        capture_control_speed.before(crate::player::PlayerControlSet),
    );
    press_frame(&mut rig, r#"SetCVar("mouseSpeed", "0.5")"#);
    rig.run(1);
    key(&mut rig, true);
    rig.run(1);
    key(&mut rig, false);
    let seen = &rig.app.world().resource::<ControlSpeeds>().0;
    assert_eq!(
        seen.last().copied(),
        Some(0.5),
        "the press's frame reads the new speed: {seen:?}"
    );
}

/// A hunter's `StartAttack` at range, then one frame with `SMSG_CANCEL_COMBAT` between two packets
/// that raise an event: the cancel's handler tears the combat mode down in its turn (`0x6e2231` ->
/// `0x6e1660`), whose auto-ranged spell's clear signals `STOP_AUTOREPEAT_SPELL` (`0x6e16a5` ->
/// `0x7fe176`) between the two packets' events, and unregisters auto-combat (`0x6e16e5`).
#[test]
fn a_cancel_combats_teardown_signals_in_its_packets_turn() {
    use crate::game_loop::IdleHandler::{
        AutoCombat, Client, Console, Glue, Movement, Ui, WaterSounds, WorldFrame, ZoneSounds,
    };
    let Some((mut rig, _rx)) = hunter() else {
        return;
    };
    prey_ahead(&mut rig, 20.0);
    lua(&mut rig, "StartAttack()");
    rig.run(2);
    assert_eq!(
        idle_order(&rig),
        [
            Console,
            Movement,
            AutoCombat,
            Client,
            Ui,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame,
        ]
    );
    rig.take();
    let seen = rig.packets(
        vec![bank_slots(1), SessionEvent::CancelCombat, bank_slots(2)],
        1,
    );
    assert_eq!(
        pin(
            &seen,
            &["PLAYERBANKBAGSLOTS_CHANGED", "STOP_AUTOREPEAT_SPELL"],
            &["bankslots"]
        ),
        [
            "PLAYERBANKBAGSLOTS_CHANGED | bankslots=1",
            "STOP_AUTOREPEAT_SPELL | bankslots=1",
            "PLAYERBANKBAGSLOTS_CHANGED | bankslots=2",
        ]
    );
    assert_eq!(
        idle_order(&rig),
        [
            Console,
            Movement,
            Client,
            Ui,
            WaterSounds,
            ZoneSounds,
            Glue,
            WorldFrame,
        ]
    );
}

/// A hunter in melee whom the server attacks back, then one frame with `SMSG_CANCEL_COMBAT` between
/// two time syncs, read off the tap: the teardown's stop (`0x6e1690`) goes out in the cancel's turn,
/// in the poll, while each time sync is queued on our player's movement in its handler
/// (`0x6ef370` at `0x6dc059`) and answered at the movement idle in queue order (`0x6e9bb0` at
/// `0x6f0638`): the stop, then both answers.
#[test]
fn a_cancel_combats_stop_goes_out_in_its_packets_turn() {
    let Some((mut rig, rx)) = hunter() else {
        return;
    };
    prey_ahead(&mut rig, 1.0);
    lua(&mut rig, "StartAttack()");
    rig.run(2);
    rig.packets(
        vec![SessionEvent::AttackStart {
            attacker: ME,
            victim: PREY,
        }],
        1,
    );
    attack_sends(&rx);
    rig.packets(
        vec![
            SessionEvent::TimeSyncReq { counter: 7 },
            SessionEvent::CancelCombat,
            SessionEvent::TimeSyncReq { counter: 8 },
        ],
        1,
    );
    let sent: Vec<String> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::AttackStop => Some("stop".to_string()),
            ClientCommand::TimeSyncResp { counter, .. } => Some(format!("time sync {counter}")),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["stop", "time sync 7", "time sync 8"]);
}

/// A sit in melee tears the combat mode down inside the setter's call: the setter sends
/// (`0x6dcc84`), and its local apply's melee test (`0x71af90` at `0x6e2b93`) runs the teardown
/// (`0x6e1660`), whose stop goes out before the call returns (`0x6e1690`).
#[test]
fn a_sit_in_melee_stops_the_attack_inside_its_call() {
    let Some((mut rig, rx)) = hunter() else {
        return;
    };
    prey_ahead(&mut rig, 1.0);
    lua(&mut rig, "StartAttack()");
    rig.run(2);
    rig.packets(
        vec![SessionEvent::AttackStart {
            attacker: ME,
            victim: PREY,
        }],
        1,
    );
    rx.try_iter().count();
    lua(&mut rig, "SitStandOrDescendStart()");
    let sent: Vec<String> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::AttackStop => Some("stop".to_string()),
            ClientCommand::StandStateChange { state } => Some(format!("stand {state}")),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["stand 1", "stop"]);
}

/// A hunter's `StartAttack` at range with no ranged weapon: auto-combat's cast of Auto Shot fails
/// and the line shows once; the auto-ranged spell's kept reason makes every later failure on it a
/// repeat at any time (`0x8083eb`-`0x808405`), so it stays silent past 3 s. `StopAttack`'s teardown
/// clears the reason (`0x6e16d2` -> `0x7fe190`), so the next attack's failure shows again once the
/// timed test (`0x80840b`) lets it.
#[test]
fn the_auto_ranged_reason_keeps_the_line_silent_until_the_teardown() {
    let Some((mut rig, _rx)) = hunter() else {
        return;
    };
    let at = |rig: &mut Rig, ms: u32| {
        rig.app
            .world_mut()
            .resource_mut::<crate::frames::action::LastFailure>()
            .set_clock_ms(ms);
    };
    let lines =
        |seen: &[super::characterization_tests::Seen]| pin(seen, &["UI_ERROR_MESSAGE"], &[]);
    prey_ahead(&mut rig, 20.0);
    at(&mut rig, 10_000);
    rig.take();
    lua(&mut rig, "StartAttack()");
    let seen = rig.packets(Vec::new(), 2);
    assert_eq!(
        lines(&seen),
        ["UI_ERROR_MESSAGE Must have a Ranged Weapon equipped"]
    );
    at(&mut rig, 20_000);
    let seen = rig.packets(Vec::new(), 1);
    assert_eq!(
        lines(&seen),
        Vec::<String>::new(),
        "past 3 s, still a repeat"
    );
    lua(&mut rig, "StopAttack()");
    rig.run(1);
    at(&mut rig, 30_000);
    lua(&mut rig, "StartAttack()");
    let seen = rig.packets(Vec::new(), 2);
    assert_eq!(
        lines(&seen),
        ["UI_ERROR_MESSAGE Must have a Ranged Weapon equipped"],
        "the teardown cleared the kept reason"
    );
}

/// A hunter's `StartAttack` at range with no ranged weapon keeps Auto Shot's failure reason; the
/// prey stepping into melee reach makes auto-combat's idle take the melee enter (`0x6e2c8c` ->
/// `0x6e2610`), whose tail clears the reason (`0x6e2862` -> `0x7fe190`), so the failure at range
/// again shows its line once the timed test (`0x80840b`) lets it.
#[test]
fn the_melee_enter_clears_the_auto_ranged_reason() {
    let Some((mut rig, rx)) = hunter() else {
        return;
    };
    let at = |rig: &mut Rig, ms: u32| {
        rig.app
            .world_mut()
            .resource_mut::<crate::frames::action::LastFailure>()
            .set_clock_ms(ms);
    };
    // Put the prey `yards` from us along the line it stands on.
    let place = |rig: &mut Rig, yards: f32| {
        let world = rig.app.world_mut();
        let me = world
            .query_filtered::<&Transform, With<benilla_session::net::SelfPlayer>>()
            .single(world)
            .unwrap()
            .translation;
        let prey = world.resource::<benilla_session::net::GuidIndex>().0[&PREY];
        let mut t = world.get_mut::<Transform>(prey).unwrap();
        let way = (t.translation - me).normalize();
        t.translation = me + way * yards;
    };
    let lines =
        |seen: &[super::characterization_tests::Seen]| pin(seen, &["UI_ERROR_MESSAGE"], &[]);
    prey_ahead(&mut rig, 20.0);
    at(&mut rig, 10_000);
    rig.take();
    lua(&mut rig, "StartAttack()");
    let seen = rig.packets(Vec::new(), 2);
    assert_eq!(
        lines(&seen),
        ["UI_ERROR_MESSAGE Must have a Ranged Weapon equipped"]
    );
    attack_sends(&rx);
    place(&mut rig, 1.0);
    rig.packets(Vec::new(), 1);
    assert_eq!(attack_sends(&rx), ["swing"], "the melee enter's swing");
    place(&mut rig, 20.0);
    at(&mut rig, 20_000);
    let seen = rig.packets(Vec::new(), 2);
    assert_eq!(
        lines(&seen),
        ["UI_ERROR_MESSAGE Must have a Ranged Weapon equipped"],
        "the melee enter cleared the kept reason"
    );
}

/// `UnitGUID`'s string for `guid`.
fn guid_text(guid: u64) -> String {
    format!("0x{guid:016X}")
}

/// The selection, the greeting and the stand state the tap saw, in send order.
fn click_sends(rx: &Receiver<ClientCommand>) -> Vec<&'static str> {
    rx.try_iter()
        .filter_map(|c| match c {
            ClientCommand::SetSelection { .. } => Some("select"),
            ClientCommand::GossipHello { .. } => Some("hello"),
            ClientCommand::StandStateChange { .. } => Some("stand"),
            _ => None,
        })
        .collect()
}

/// A right click on a gossip NPC against the same frame's `OnUpdate`, which reads the target and
/// sends a stand state inside its call: what the `OnUpdate` reads, then the sends in tap order.
fn right_click_on_a_gossiper() -> Option<(String, Vec<&'static str>)> {
    let (mut rig, rx) = Rig::login_around_tapped(
        Vec::new(),
        &[OBJECT_TYPE_PLAYER],
        vec![npc_create(
            BANKER,
            super::characterization_tests::GOSSIP_NPC,
        )],
    )?;
    lua(
        &mut rig,
        r#"local f = CreateFrame("Frame")
           f:SetScript("OnUpdate", function()
               if CHARZ_CLICK then
                   CHARZ_CLICK = nil
                   CHARZ_SAW = UnitGUID("target") or "nil"
                   SitStandOrDescendStart()
               end
           end)"#,
    );
    rig.run(1);
    click_sends(&rx);
    let npc = rig
        .app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0[&BANKER];
    super::input_characterization_tests::right_click(
        &mut rig,
        crate::target::PressPick {
            hovered: crate::target::Hovered {
                target: Some(npc),
                guid: Some(BANKER),
                distance: 4.0,
                ..Default::default()
            },
            ..Default::default()
        },
    );
    lua(&mut rig, "CHARZ_CLICK = true");
    rig.run(1);
    let saw = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<String>("return CHARZ_SAW or 'unrun'")
    })
    .expect("a VM")
    .expect("the chunk runs");
    Some((saw, click_sends(&rx)))
}

/// A right click on an NPC: the binding's default action runs whole in the input pass (`0x5fa68d`
/// -> `0x4f7880`, from `0x480410` at `0x47f12d`), the object click selecting and greeting in one
/// call (`0x4f79a7` -> `0x527870` -> `0x5277b0`), before the paint's layer update runs the
/// `OnUpdate` (`0x47f163` -> `0x495320`).
#[test]
fn a_right_click_on_an_npc_against_the_frames_on_update() {
    let Some((saw, sends)) = right_click_on_a_gossiper() else {
        return;
    };
    assert_eq!(
        (saw.as_str(), sends),
        (guid_text(BANKER).as_str(), vec!["select", "hello", "stand"]),
        "the OnUpdate reads the clicked NPC, and the click's sends lead its own"
    );
}

/// The human intro (`CinematicSequences.dbc` 81).
const HUMAN_INTRO: u32 = 81;

/// A cinematic begins at its fade's end (`0x527fe0`), called from the fading layer's paint
/// (`0x5ed120` at `0x5ed429`; its layer z 10.0, `0x5ed53e`), which the paint (`0x4a8720`) draws
/// after the UI's (z 1.0, `0x495f97`): in the begin's frame the `OnUpdate` runs first, with
/// `InCinematic()` already 1 (the flag the trigger set), and its send leaves ahead of the
/// begin's first shot announce; `CINEMATIC_START` fires behind them (`0x527fec`).
#[test]
fn a_cinematic_begins_after_the_frames_on_update() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    lua(
        &mut rig,
        r#"local f = CreateFrame("Frame")
        f:SetScript("OnUpdate", function()
            CHARZ_LOG[#CHARZ_LOG + 1] = "ONUPDATE\t" .. tostring(InCinematic()) .. "\t"
            RequestTimePlayed()
        end)"#,
    );
    rig.run(1);
    rig.take();
    rx.try_iter().count();
    rig.send(SessionEvent::CinematicTriggered {
        cinematic_id: HUMAN_INTRO,
    });
    let watched = |c: ClientCommand| match c {
        ClientCommand::PlayedTime { .. } => Some("played time"),
        ClientCommand::NextCinematicCamera => Some("next camera"),
        _ => None,
    };
    // The rig streams no terrain, so its cover never finishes its load on its own: the load is in
    // where the fading screen's paint reads it, as a live login's is by now, and our create has
    // dropped the client's screen (`0x6e81d3`), so the UI paints.
    rig.app.add_systems(
        PostUpdate,
        (|mut screen: ResMut<crate::ui_host::loading_screen::LoadingScreen>| {
            *screen = crate::ui_host::loading_screen::LoadingScreen::test_loaded();
            screen.see_through();
        })
        .after(crate::ui_host::loading_screen::LoadingCoverLayer)
        .before(crate::game_world::cinematic::FadeLayer),
    );
    for _ in 0..600 {
        rig.run(1);
        let sent: Vec<&str> = rx.try_iter().filter_map(watched).collect();
        let seen = rig.take();
        if seen.iter().any(|s| s.event == "CINEMATIC_START") {
            assert_eq!(
                pin(&seen, &["ONUPDATE", "CINEMATIC_START"], &[]),
                ["ONUPDATE 1", "CINEMATIC_START"]
            );
            assert_eq!(sent, ["played time", "next camera"]);
            return;
        }
        assert!(
            !sent.contains(&"next camera"),
            "no announce before the begin's frame"
        );
    }
    let w = rig.app.world();
    let c = w.resource::<crate::game_world::cinematic::Cinematic>();
    panic!(
        "the cinematic did not begin: in progress {}, waiting {}, holds {}, covering {}, black {:?}",
        c.in_progress(),
        c.is_waiting(),
        c.holds_loading_screen(),
        w.resource::<crate::ui_host::loading_screen::LoadingScreen>().covering(),
        w.get_resource::<crate::ui_host::screen_fade::ScreenFade>().map(|f| f.is_black()),
    );
}

/// The area-trigger check is a client timer (`0x6dbe30`), run by the event timers at the loop's
/// head (`0x481100` at `0x47f113`): a claim due this frame is on the wire before the answer the
/// same frame's packet handler sends in the poll (`0x47dc20` at `0x47f149`).
#[test]
fn a_due_area_trigger_claim_goes_out_before_the_frames_packet_answers() {
    let Some((mut rig, rx)) = Rig::login_tapped(Vec::new(), &[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.run(1);
    let world = rig.app.world_mut();
    world.insert_resource(benilla_world::world_map::CurrentMap(0));
    world.insert_resource(crate::game_world::area_trigger::InsideTrigger::default());
    {
        let mut player = world.resource_mut::<crate::player::Player>();
        player.active = true;
        // Inside the Stockades door (101).
        player.pos = benilla_assets::coords::wow_to_bevy([-8763.73, 847.11, 86.97]);
    }
    world.insert_resource(crate::game_world::area_trigger::AreaTriggerTimer::due_at(
        0.0,
    ));
    let _ = rx.try_iter().count();
    rig.packets(vec![SessionEvent::TimeSyncReq { counter: 9 }], 1);
    let sent: Vec<String> = rx
        .try_iter()
        .filter_map(|c| match c {
            ClientCommand::AreaTrigger { trigger_id } => Some(format!("claim {trigger_id}")),
            ClientCommand::TimeSyncResp { counter, .. } => Some(format!("time sync {counter}")),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["claim 101", "time sync 9"]);
}

/// The speaker whose bubble the world frame's work watches for.
#[derive(Resource)]
struct BubbleSpeaker(Entity);

/// What the world frame's work read of the chat bubbles' active set, each frame after its
/// `OnUpdate`.
#[derive(Resource, Default)]
struct BubbleAtWorldFrame(Vec<bool>);

fn read_bubble_active(
    active: Res<crate::units::chat_bubble::BubblesActive>,
    speaker: Res<BubbleSpeaker>,
    mut seen: ResMut<BubbleAtWorldFrame>,
) {
    seen.0.push(active.0.contains(&speaker.0));
}

/// The chat bubbles' world step (`0x4fa057` -> `0x56d050`) runs in the world frame's work after
/// its own `OnUpdate` (`0x4fa052`), so a read there sees the active set this frame's step wrote
/// `[true, true]` over two frames.
#[test]
fn the_chat_bubbles_world_step_against_the_world_frames_on_update() {
    const SPEAKER: u64 = 0xF130_0000_0B00_0011;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let world = rig.app.world_mut();
    let me = world
        .query_filtered::<&Transform, With<benilla_session::net::SelfPlayer>>()
        .single(world)
        .expect("our body")
        .translation;
    let speaker = world
        .spawn((
            benilla_session::net::NetEntity {
                kind: benilla_protocol::EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            },
            benilla_session::net::Guid(SPEAKER),
            Transform::from_translation(me + Vec3::new(5.0, 0.0, 0.0)),
        ))
        .id();
    rig.app
        .insert_resource(BubbleSpeaker(speaker))
        .init_resource::<BubbleAtWorldFrame>()
        .add_systems(
            crate::game_loop::WorldFrameWork,
            read_bubble_active.after(crate::target::WorldPick),
        );
    rig.run(1);
    rig.app
        .world_mut()
        .resource_mut::<BubbleAtWorldFrame>()
        .0
        .clear();
    crate::units::chat_bubble::spawn_bubble(
        rig.app.world_mut(),
        SPEAKER,
        benilla_ui::frames::chat::event::ChatEventKind::Say,
        "hello there",
    );
    rig.run(2);
    assert_eq!(
        rig.app.world().resource::<BubbleAtWorldFrame>().0,
        [true, true],
        "the world frame's slot after its OnUpdate sees this frame's step"
    );
}

/// What the plate focus resource held as the world frame's work began, ahead of the focus pick.
#[derive(Resource, Default)]
struct PlateHoverAtWork(Vec<Option<Entity>>);

fn read_plate_hover_at_work(
    hover: Option<Res<crate::units::vplates::PlateHover>>,
    mut seen: ResMut<PlateHoverAtWork>,
) {
    seen.0.push(hover.and_then(|h| h.0));
}

/// The nameplate focus pick (`0x4fa0e3`, `0x4fa0ee`) runs in the world frame's slot after its
/// `OnUpdate` (`0x4fa052`) and before the frames later in the walk: with the pointer on a plate
/// whose unit has no world geometry, the world frame's work starts with no plate focus (the pick
/// is not earlier), the hooked `OnUpdate` reads no mouseover, the pick sets the focus, and a
/// `WorldFrame` child's `OnUpdate` reads the plate's unit in the same frame.
#[test]
fn the_nameplate_focus_against_the_world_frames_on_update() {
    const PAL: u64 = 0x51;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    rig.packets(vec![npc_create(PAL, 0)], 2);
    lua(
        &mut rig,
        r#"CHARZ_FOCUS = {}
           WorldFrame:EnableMouse(true)
           WorldFrame:HookScript("OnUpdate", function()
               CHARZ_FOCUS[#CHARZ_FOCUS + 1] = "wf " .. tostring(UnitGUID("mouseover"))
           end)
           local child = CreateFrame("Frame", nil, WorldFrame)
           child:SetScript("OnUpdate", function()
               CHARZ_FOCUS[#CHARZ_FOCUS + 1] = "child " .. tostring(UnitGUID("mouseover"))
           end)"#,
    );
    rig.app
        .insert_resource(PlateHoverAtWork::default())
        .add_systems(
            crate::game_loop::WorldFrameWork,
            read_plate_hover_at_work.before(crate::target::WorldPick),
        );
    super::live::with_live_world(rig.app.world_mut(), |s| {
        crate::units::vplates::test_plate::walk(s, &[PAL]);
        s.resolve();
        s.mouse_move(500.0, 384.0);
    })
    .expect("a VM");
    rig.run(1);
    let log = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<Vec<String>>("local t = CHARZ_FOCUS CHARZ_FOCUS = {} return t")
    })
    .expect("a VM")
    .expect("the log");
    assert_eq!(
        log,
        ["wf nil".to_string(), format!("child {}", guid_text(PAL)),]
    );
    assert_eq!(
        rig.app.world().resource::<PlateHoverAtWork>().0,
        [None],
        "the world frame's work begins before the pick sets the plate focus"
    );
    assert!(
        rig.app
            .world()
            .resource::<crate::units::vplates::PlateHover>()
            .0
            .is_some(),
        "and the pick runs later in the world frame's work"
    );
}

/// What the bubbles' render read of the active set, each frame, just ahead of its draw.
#[derive(Resource, Default)]
struct BubbleAtDraw(Vec<bool>);

fn read_bubble_at_draw(
    active: Res<crate::units::chat_bubble::BubblesActive>,
    speaker: Res<BubbleSpeaker>,
    mut seen: ResMut<BubbleAtDraw>,
) {
    seen.0.push(active.0.contains(&speaker.0));
}

/// The chat bubbles' world step (`0x4fa057` -> `0x56d050`) is done in the world frame's slot of
/// the walk, so the paint's bubble render (`0x56c340`) after the walk draws the set this frame's
/// step left: a line's first frame is already live ahead of the draw.
#[test]
fn the_bubbles_render_reads_the_world_steps_set_of_the_same_frame() {
    const SPEAKER: u64 = 0xF130_0000_0B00_0012;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let world = rig.app.world_mut();
    let me = world
        .query_filtered::<&Transform, With<benilla_session::net::SelfPlayer>>()
        .single(world)
        .expect("our body")
        .translation;
    let speaker = world
        .spawn((
            benilla_session::net::NetEntity {
                kind: benilla_protocol::EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            },
            benilla_session::net::Guid(SPEAKER),
            Transform::from_translation(me + Vec3::new(0.0, 0.0, 4.0)),
        ))
        .id();
    rig.app
        .insert_resource(BubbleSpeaker(speaker))
        .init_resource::<BubbleAtDraw>()
        .add_systems(
            PostUpdate,
            read_bubble_at_draw.before(crate::units::chat_bubble::BubbleSet),
        );
    rig.run(1);
    rig.app.world_mut().resource_mut::<BubbleAtDraw>().0.clear();
    crate::units::chat_bubble::spawn_bubble(
        rig.app.world_mut(),
        SPEAKER,
        benilla_ui::frames::chat::event::ChatEventKind::Say,
        "well met",
    );
    rig.run(1);
    assert_eq!(rig.app.world().resource::<BubbleAtDraw>().0, [true]);
}
