//! Characterization of follow (#1284): `FollowUnit` arms and fires inside its call, and every stop
//! of an armed follow fires `AUTOFOLLOW_END` at its own step.

use benilla_protocol::field::{
    FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_HEALTH, FIELD_UNIT_LEVEL, FIELD_UNIT_MAXHEALTH,
};
use benilla_protocol::messages::ObjectType;
use benilla_protocol::{EntityKind, ObjectFields, SessionEvent};

use super::characterization_tests::{pin, Rig, OBJECT_TYPE_PLAYER};

const NEAR: u64 = 0x21;
const FAR: u64 = 0x22;
const OTHER: u64 = 0x23;

/// A player in view at `position`.
fn player(guid: u64, position: [f32; 3]) -> SessionEvent {
    SessionEvent::ObjectCreate {
        guid,
        kind: EntityKind::Player,
        display_id: None,
        position,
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
        fields: ObjectFields::from_pairs(&[
            OBJECT_TYPE_PLAYER,
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_MAXHEALTH, 100),
            (FIELD_UNIT_LEVEL, 80),
            (FIELD_UNIT_FACTIONTEMPLATE, 1),
        ])
        .into_created(ObjectType::Player),
    }
}

fn name_answer(guid: u64, name: &str) -> SessionEvent {
    SessionEvent::PlayerName {
        guid,
        name: name.into(),
        realm: String::new(),
        race: 1,
        class: 1,
        gender: 0,
        declensions: None,
    }
}

/// `NEAR` and `OTHER` 5 yards off and `FAR` 50, all named.
fn followable() -> Option<Rig> {
    let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_UNIT_FACTIONTEMPLATE, 1)])?;
    rig.packets(
        vec![
            name_answer(NEAR, "Galas"),
            name_answer(FAR, "Erdrin"),
            name_answer(OTHER, "Borin"),
            player(NEAR, [-8945.0, -132.5, 83.5]),
            player(FAR, [-8900.0, -132.5, 83.5]),
            player(OTHER, [-8945.0, -130.5, 83.5]),
        ],
        2,
    );
    rig.take();
    Some(rig)
}

/// Run `chunk` with the `World` lent, as a click's script call, and answer `LOG` after it: what a
/// listener saw inside the call.
fn call(rig: &mut Rig, chunk: &str) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| {
        s.run(
            "LOG = {} \
             if not WATCH then \
               WATCH = CreateFrame('Frame') \
               for _, e in ipairs({ 'AUTOFOLLOW_BEGIN', 'AUTOFOLLOW_END', 'UI_ERROR_MESSAGE' }) do \
                 WATCH:RegisterEvent(e) end \
               WATCH:SetScript('OnEvent', function(_, e, a1) LOG[#LOG + 1] = e .. ':' .. tostring(a1) end) \
             end",
        )?;
        s.run(chunk)?;
        s.eval::<String>("return table.concat(LOG, ',')")
    })
    .expect("a VM")
    .expect("the chunk runs")
}

/// `FollowUnit` (`0x5224c0`) arms inside its call: `AUTOFOLLOW_BEGIN` with the name before the
/// call returns (`0x72b62a`); following the same player again ends the armed follow first
/// (`0x727439`), then begins it again.
#[test]
fn follow_unit_begins_inside_its_call_and_a_refollow_ends_first() {
    let Some(mut rig) = followable() else {
        return;
    };
    assert_eq!(
        call(&mut rig, "FollowUnit('Galas')"),
        "AUTOFOLLOW_BEGIN:Galas"
    );
    assert_eq!(
        call(&mut rig, "FollowUnit('Galas')"),
        "AUTOFOLLOW_END:nil,AUTOFOLLOW_BEGIN:Galas"
    );
}

/// The leash past 30 yards (`0x715cd0`) runs after the arm's cancel: an armed follow's
/// `AUTOFOLLOW_END`, then the line, and no `BEGIN`.
#[test]
fn a_followee_too_far_ends_the_armed_follow_then_shows_its_line() {
    let Some(mut rig) = followable() else {
        return;
    };
    call(&mut rig, "FollowUnit('Galas')");
    let log = call(&mut rig, "FollowUnit('Erdrin')");
    assert!(
        log.starts_with("AUTOFOLLOW_END:nil,UI_ERROR_MESSAGE:"),
        "{log}"
    );
    assert!(!log.contains("BEGIN"), "{log}");
    assert_eq!(
        call(&mut rig, "FollowUnit('Erdrin')")
            .matches("END")
            .count(),
        0,
        "nothing armed: the line alone"
    );
}

/// A followee gone from view ends the follow at the tick (`0x731832`): one `AUTOFOLLOW_END`, and
/// none again.
#[test]
fn a_followee_gone_ends_the_follow_at_the_tick() {
    let Some(mut rig) = followable() else {
        return;
    };
    call(&mut rig, "FollowUnit('Galas')");
    rig.run(1);
    rig.take();
    let seen = rig.packets(vec![SessionEvent::ObjectDestroyed(NEAR)], 3);
    assert_eq!(
        pin(&seen, &["AUTOFOLLOW_END", "AUTOFOLLOW_BEGIN"], &[]),
        ["AUTOFOLLOW_END"]
    );
}

/// A follow a listener arms while one ends goes with it: the tracking clear (`0x7272c0`) raises
/// `AUTOFOLLOW_END` with the follow still armed (`0x727306`), so the arm inside it ends that one too
/// (`0x727439`), and the clear then idles the cell (`0x7273c7`-`0x7273e5`).
#[test]
fn a_follow_armed_while_one_ends_goes_with_it() {
    let Some(mut rig) = followable() else {
        return;
    };
    call(
        &mut rig,
        "FollowUnit('Galas') \
         local f, again = CreateFrame('Frame'), true \
         f:RegisterEvent('AUTOFOLLOW_END') \
         f:SetScript('OnEvent', function() if again then again = false FollowUnit('Galas') end end)",
    );
    let world = rig.app.world_mut();
    super::live::with_live_world(world, |s| s.run("LOG = {}"))
        .expect("a VM")
        .expect("the log clears");
    crate::player::mover_sync::end_auto_move(world);
    assert_eq!(
        world.resource::<crate::player::FollowState>().guid,
        None,
        "nothing is followed after the clear"
    );
    let log =
        super::live::with_live_world(world, |s| s.eval::<String>("return table.concat(LOG, ',')"))
            .expect("a VM")
            .expect("the log");
    assert_eq!(
        log,
        "AUTOFOLLOW_END:nil,AUTOFOLLOW_END:nil,AUTOFOLLOW_BEGIN:Galas"
    );
}

/// Follow `Galas`, with a listener that follows him once more inside the next `AUTOFOLLOW_END`.
fn follow_with_a_refollowing_listener(rig: &mut Rig) {
    call(
        rig,
        "FollowUnit('Galas') \
         local f, again = CreateFrame('Frame'), true \
         f:RegisterEvent('AUTOFOLLOW_END') \
         f:SetScript('OnEvent', function() if again then again = false FollowUnit('Galas') end end)",
    );
}

/// An arm's cancel (`0x727400`) signals with the old follow still armed (`0x727439`) and clears the
/// cell (`0x727448`-`0x727466`) before the arm writes it: a follow a listener arms inside the
/// `AUTOFOLLOW_END` gives way to the one the call asked for.
#[test]
fn a_follow_armed_in_an_arms_cancel_gives_way_to_the_arm() {
    let Some(mut rig) = followable() else {
        return;
    };
    follow_with_a_refollowing_listener(&mut rig);
    assert_eq!(
        call(&mut rig, "FollowUnit('Borin')"),
        "AUTOFOLLOW_END:nil,AUTOFOLLOW_END:nil,AUTOFOLLOW_BEGIN:Galas,AUTOFOLLOW_BEGIN:Borin"
    );
    assert_eq!(
        rig.app
            .world()
            .resource::<crate::player::FollowState>()
            .guid,
        Some(OTHER)
    );
}

/// The same for a click-to-move walk, whose arm is the same one (`0x727400`).
#[test]
fn a_follow_armed_in_a_walks_cancel_gives_way_to_the_walk() {
    let Some(mut rig) = followable() else {
        return;
    };
    follow_with_a_refollowing_listener(&mut rig);
    let world = rig.app.world_mut();
    super::live::with_live_world(world, |s| s.run("LOG = {}"))
        .expect("a VM")
        .expect("the log clears");
    world.resource_mut::<crate::player::Approach>().enabled = true;
    let armed = world
        .run_system_cached(|mut auto: crate::player::AutoMove| {
            auto.walk_to_ground(bevy::prelude::Vec3::ZERO)
        })
        .expect("the arm runs");
    assert!(armed);
    assert_eq!(world.resource::<crate::player::FollowState>().guid, None);
    assert!(world.resource::<crate::player::Approach>().active());
    let log =
        super::live::with_live_world(world, |s| s.eval::<String>("return table.concat(LOG, ',')"))
            .expect("a VM")
            .expect("the log");
    assert_eq!(
        log,
        "AUTOFOLLOW_END:nil,AUTOFOLLOW_END:nil,AUTOFOLLOW_BEGIN:Galas"
    );
}

/// A port's teardown idles an armed follow with no event (`0x6e71bf` -> `0x734b50`, `0x734c06`): the leave runs, the followee despawns and the next body enters, and `AUTOFOLLOW_END` never fires; a follow still armed would end at the despawn's tick.
#[test]
fn a_port_idles_an_armed_follow_with_no_end() {
    let Some(mut rig) = followable() else {
        return;
    };
    call(&mut rig, "FollowUnit('Galas')");
    rig.run(1);
    rig.take();
    let port = SessionEvent::Worldport {
        map_id: 0,
        position: [-8949.95, -132.493, 83.5312],
        orientation: 0.0,
        needs_ack: true,
    };
    let mut seen = rig.packets(vec![port], 3);
    seen.extend(rig.packets(
        vec![super::characterization_tests::self_create(&[
            OBJECT_TYPE_PLAYER,
        ])],
        4,
    ));
    assert_eq!(
        pin(
            &seen,
            &[
                "AUTOFOLLOW_END",
                "PLAYER_LEAVING_WORLD",
                "PLAYER_ENTERING_WORLD"
            ],
            &[],
        ),
        ["PLAYER_LEAVING_WORLD", "PLAYER_ENTERING_WORLD"]
    );
}

/// Whether each frame's movement idle saw a follow armed, read just ahead of our control.
#[derive(bevy::prelude::Resource, Default)]
struct ControlSeesFollow(Vec<bool>);

fn capture_follow(
    follow: bevy::prelude::Res<crate::player::FollowState>,
    mut seen: bevy::prelude::ResMut<ControlSeesFollow>,
) {
    seen.0.push(follow.guid.is_some());
}

/// [`followable`] following `NEAR`, with `F6` bound to `MOVEBACKWARD` and `F9` to `TOGGLEAUTORUN`.
fn following() -> Option<Rig> {
    use bevy::prelude::IntoScheduleConfigs;
    let mut rig = followable()?;
    rig.app.init_resource::<ControlSeesFollow>().add_systems(
        crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
        capture_follow.before(crate::player::PlayerControlSet),
    );
    call(
        &mut rig,
        r#"SetBinding("F6", "MOVEBACKWARD") SetBinding("F9", "TOGGLEAUTORUN")"#,
    );
    call(&mut rig, "FollowUnit('Galas')");
    rig.run(2);
    rig.take();
    Some(rig)
}

fn control_saw_follow(rig: &Rig) -> bool {
    *rig.app
        .world()
        .resource::<ControlSeesFollow>()
        .0
        .last()
        .expect("the movement idle ran")
}

/// A move key ends a follow inside its call in the press's input pass (`0x5fc290` -> `0x5fbbc0` at
/// `0x5fc2c4` -> `0x5fae70` at `0x5fbd7f` -> `0x72e5d0` at `0x5faf70` -> `0x7272c0` at
/// `0x72e606`). `AUTOFOLLOW_END` fires in the press's frame, and that frame's movement idle
/// (`0x6f1490`) already sees no follow, so its control reads the key alone.
#[test]
fn a_move_key_ends_the_follow_ahead_of_the_movement_idle() {
    let Some(mut rig) = following() else {
        return;
    };
    assert!(control_saw_follow(&rig), "the follow is armed");
    super::frame_order_characterization_tests::key_code(&mut rig, bevy::prelude::KeyCode::F6, true);
    let seen = rig.packets(Vec::new(), 1);
    assert_eq!(
        pin(&seen, &["AUTOFOLLOW_END", "AUTOFOLLOW_BEGIN"], &[]),
        ["AUTOFOLLOW_END"]
    );
    assert!(
        !control_saw_follow(&rig),
        "the press's movement idle runs with the follow already ended"
    );
}

/// Autorun's on edge ends a follow in the press's input pass (12340: `0x5fc190` sets the bit, and
/// its sync at `0x5fc1ea` starts the move), ahead of the movement idle; its off edge stops the move
/// and ends nothing.
#[test]
fn autoruns_on_edge_ends_the_follow_and_its_off_edge_does_not() {
    let Some(mut rig) = following() else {
        return;
    };
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .autorun = true;
    super::frame_order_characterization_tests::key_code(&mut rig, bevy::prelude::KeyCode::F9, true);
    let seen = rig.packets(Vec::new(), 1);
    assert!(
        pin(&seen, &["AUTOFOLLOW_END"], &[]).is_empty(),
        "the off edge ends nothing"
    );
    assert!(control_saw_follow(&rig));
    super::frame_order_characterization_tests::key_code(
        &mut rig,
        bevy::prelude::KeyCode::F9,
        false,
    );
    rig.run(1);
    rig.app
        .world_mut()
        .resource_mut::<crate::player::Player>()
        .autorun = false;
    super::frame_order_characterization_tests::key_code(&mut rig, bevy::prelude::KeyCode::F9, true);
    let seen = rig.packets(Vec::new(), 1);
    assert_eq!(pin(&seen, &["AUTOFOLLOW_END"], &[]), ["AUTOFOLLOW_END"]);
    assert!(!control_saw_follow(&rig));
}

/// Whether each frame's control saw the walk's forward steering, read just ahead of it.
#[derive(bevy::prelude::Resource, Default)]
struct ControlSeesSteer(Vec<bool>);

fn capture_steer(
    player: bevy::prelude::Res<crate::player::Player>,
    mut seen: bevy::prelude::ResMut<ControlSeesSteer>,
) {
    seen.0.push(player.auto_forward());
}

/// A follow begun between frames walks from the world frame's idle (`0x4f8730`, -1000.0, its walk
/// `0x7317a0` at `0x6deb8c`), behind the movement idle (`0x6f1490`, 2.0) whose control reads the
/// walk's steering: the first frame's control has none, the second frame's moves forward.
#[test]
fn a_follow_begun_between_frames_reaches_control_in_the_second_frame() {
    use bevy::prelude::IntoScheduleConfigs;
    const MID: u64 = 0x23;
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER, (FIELD_UNIT_FACTIONTEMPLATE, 1)]) else {
        return;
    };
    rig.packets(
        vec![
            name_answer(MID, "Meran"),
            player(MID, [-8935.0, -132.5, 83.5]),
        ],
        3,
    );
    rig.app.init_resource::<ControlSeesSteer>().add_systems(
        crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
        capture_steer.before(crate::player::PlayerControlSet),
    );
    rig.run(1);
    assert_eq!(
        call(&mut rig, "FollowUnit('Meran')"),
        "AUTOFOLLOW_BEGIN:Meran"
    );
    let start = rig.app.world().resource::<ControlSeesSteer>().0.len();
    rig.run(3);
    assert_eq!(
        rig.app.world().resource::<ControlSeesSteer>().0[start..],
        [false, true, true],
        "control steers from the second frame"
    );
}

/// Feign death while a follow walks with a move key held: the refused sync clears the tracking
/// (`0x7272c0` at `0x5fbc88`), whose walk stop syncs again inside it (`0x71aee0` at `0x727397`,
/// `0x5fbe10` at `0x71af18`, the sync at `0x5fbe64`); the refused sync's own stops run after that
/// nested sync, so the hold stands and the key's move stays stopped. Flown, so the rig's body has
/// no ground to wait for.
#[test]
fn a_feign_while_following_with_a_key_held_holds_the_stop() {
    use super::characterization_tests::self_values;
    use super::input_characterization_tests::{airborne, key_body, moves, started};
    use benilla_protocol::field::FIELD_UNIT_FLAGS_2;
    use benilla_session::net::MoveKind;
    const MID: u64 = 0x23;
    let Some((mut rig, rx)) = Rig::login_tapped(
        Vec::new(),
        &[OBJECT_TYPE_PLAYER, (FIELD_UNIT_FACTIONTEMPLATE, 1)],
    ) else {
        return;
    };
    airborne(&mut rig);
    rig.packets(
        vec![
            name_answer(MID, "Meran"),
            player(MID, [-8935.0, -132.5, 83.5]),
        ],
        3,
    );
    key_body(&mut rig, "MOVEFORWARD");
    rig.run(1);
    assert_eq!(
        call(&mut rig, "FollowUnit('Meran')"),
        "AUTOFOLLOW_BEGIN:Meran"
    );
    rig.run(2);
    let walking = rig
        .app
        .world()
        .resource::<crate::player::Player>()
        .auto_forward();
    rx.try_iter().count();
    let feigned = rig.packets(vec![self_values(&[(FIELD_UNIT_FLAGS_2, 0x1)])], 3);
    let player = rig.app.world().resource::<crate::player::Player>();
    assert_eq!(
        (
            walking,
            pin(&feigned, &["AUTOFOLLOW_END"], &[]).len(),
            player.synced.started() == [0; 4],
            started(&rig),
            moves(&rx).last().copied(),
        ),
        (true, 1, true, [0, 0, 0, 0], Some(MoveKind::Stop))
    );
}

/// A move key's body then a follow, in one call: the key's move start ends no follow yet armed
/// inside its mover sync (`0x5fc290` -> `0x5fbbc0` at `0x5fc2c4` -> `0x72e5d0` -> `0x7272c0` at
/// `0x72e606`), so the follow armed after it in the same call stands.
#[test]
fn a_move_key_then_a_follow_in_one_call_keeps_the_follow() {
    let Some(mut rig) = followable() else {
        return;
    };
    let inside = super::live::with_live_world(rig.app.world_mut(), |s| {
        assert!(s.execute_binding("MOVEBACKWARD", true)?);
        s.run("FollowUnit('Galas')")
    });
    inside.expect("a VM").expect("the chunk runs");
    let after = rig.packets(Vec::new(), 1);
    assert_eq!(
        pin(&after, &["AUTOFOLLOW_END", "AUTOFOLLOW_BEGIN"], &[]),
        ["AUTOFOLLOW_BEGIN Galas"]
    );
}

/// Feign death's refused sync holds the keys' stop (`0x73c620`), and its clear syncs nothing
/// (`0x73c5f7`), but a follow begun after it walks at once: the walk's start sets its input bit,
/// whose change syncs the mover again (`0x72ecf0` -> `0x5fbe10` at `0x72ed0b`, the sync at
/// `0x5fbe64`), and starts the move itself (`0x72e5d0` at `0x72ed2d`).
#[test]
fn a_follow_after_a_feign_walks_at_once() {
    use super::characterization_tests::self_values;
    use super::input_characterization_tests::{moves, uncovered};
    use benilla_protocol::field::FIELD_UNIT_FLAGS_2;
    use benilla_session::net::MoveKind;
    const MID: u64 = 0x23;
    let Some((mut rig, rx)) = Rig::login_tapped(
        Vec::new(),
        &[OBJECT_TYPE_PLAYER, (FIELD_UNIT_FACTIONTEMPLATE, 1)],
    ) else {
        return;
    };
    uncovered(&mut rig);
    rig.packets(
        vec![
            name_answer(MID, "Meran"),
            player(MID, [-8935.0, -132.5, 83.5]),
        ],
        3,
    );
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
    rx.try_iter().count();
    assert_eq!(
        call(&mut rig, "FollowUnit('Meran')"),
        "AUTOFOLLOW_BEGIN:Meran"
    );
    rig.run(4);
    assert!(halted, "the feign's refused sync holds the stop");
    assert_eq!(moves(&rx), [MoveKind::StartForward]);
}

/// Whether the last frame's control saw the walk's forward steering.
fn control_saw_steer(rig: &Rig) -> bool {
    *rig.app
        .world()
        .resource::<ControlSeesSteer>()
        .0
        .last()
        .expect("the movement idle ran")
}

/// [`following`], with each frame's control's view of the walk's forward steering captured.
fn following_steered() -> Option<Rig> {
    use bevy::prelude::IntoScheduleConfigs;
    let mut rig = following()?;
    rig.app.init_resource::<ControlSeesSteer>().add_systems(
        crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
        capture_steer.before(crate::player::PlayerControlSet),
    );
    rig.run(1);
    assert!(control_saw_steer(&rig), "the follow walks");
    Some(rig)
}

/// Our own attack round ends a walking follow inside its handler, through the tracking clear with
/// both flags (`0x7272c0(1, 1)` at `0x7569b6`): `AUTOFOLLOW_END` (`0x727306`), then the walk's bit
/// cleared with its sync (`0x71aee0` at `0x727397`), so the round's frame's movement idle
/// (`0x6f1490`) already steers no walk.
#[test]
fn our_own_round_ends_the_follows_walk_ahead_of_the_movement_idle() {
    let Some(mut rig) = following_steered() else {
        return;
    };
    let seen = rig.packets(vec![super::characterization_tests::swing(NEAR, 1)], 1);
    assert_eq!(
        (
            pin(&seen, &["AUTOFOLLOW_END"], &[]),
            control_saw_steer(&rig)
        ),
        (vec!["AUTOFOLLOW_END".to_string()], false)
    );
}

/// The mover setter clears the outgoing mover's tracking with its stop leg (`0x729010`,
/// `0x7272c0(0, 1)` at `0x72908d`): a lost control's store of no mover (`0x72cca0` -> `0x729010` at
/// `0x72cd0f`) ends a walking follow inside the call, its walk's bit already clear as it returns.
#[test]
fn the_mover_setter_ends_a_walking_follow_inside_its_call() {
    let Some(mut rig) = following_steered() else {
        return;
    };
    call(&mut rig, "");
    crate::units::vehicle::set_active_mover(rig.app.world_mut(), 0);
    let log = super::live::with_live_world(rig.app.world_mut(), |s| {
        s.eval::<String>("return table.concat(LOG, ',')")
    })
    .expect("a VM")
    .expect("the chunk runs");
    let player = rig.app.world().resource::<crate::player::Player>();
    assert_eq!(
        (
            log.as_str(),
            player.auto_forward(),
            rig.app
                .world()
                .resource::<crate::player::FollowState>()
                .guid
        ),
        ("AUTOFOLLOW_END:nil", false, None)
    );
}

/// A lost control stores no mover in its handler (`0x72d0b0` -> `0x72cca0`, the setter at
/// `0x72cd0f`), after the flag's `PLAYER_CONTROL_LOST` (`0x71c930` at `0x72ccb0`): the setter's
/// tracking clear (`0x72908d`) fires `AUTOFOLLOW_END` there, and the frame's movement idle
/// (`0x6f1490`) already sees no follow.
#[test]
fn a_lost_control_ends_the_follow_at_its_receipt_ahead_of_the_movement_idle() {
    let Some(mut rig) = following() else {
        return;
    };
    assert!(control_saw_follow(&rig), "the follow is armed");
    let revoke = SessionEvent::ClientControl {
        mover: super::characterization_tests::ME,
        allow_move: false,
    };
    let seen = rig.packets(vec![revoke], 1);
    assert_eq!(
        (
            pin(&seen, &["PLAYER_CONTROL_LOST", "AUTOFOLLOW_END"], &[]),
            control_saw_follow(&rig),
            rig.app
                .world()
                .resource::<crate::units::vehicle::MoverGlobal>()
                .0
        ),
        (
            vec![
                "PLAYER_CONTROL_LOST".to_string(),
                "AUTOFOLLOW_END".to_string()
            ],
            false,
            0
        )
    );
}

/// A knockback's receipt ends a follow in its handler (`0x72d1b0`, the tracking clear at
/// `0x72d1e9`): `AUTOFOLLOW_END` fires there, and the frame's movement idle (`0x6f1490`), which
/// flies the launch and sends its ack, already sees no follow.
#[test]
fn a_knockback_ends_the_follow_at_its_receipt_ahead_of_the_movement_idle() {
    let Some(mut rig) = following() else {
        return;
    };
    assert!(control_saw_follow(&rig), "the follow is armed");
    let seen = rig.packets(vec![super::input_characterization_tests::knock_back()], 1);
    assert_eq!(
        (
            pin(&seen, &["AUTOFOLLOW_END"], &[]),
            control_saw_follow(&rig)
        ),
        (vec!["AUTOFOLLOW_END".to_string()], false)
    );
}

/// A pitch set of our mover clears the tracking ahead of its event (`0x72eb06`):
/// `AUTOFOLLOW_END` fires inside the call and the walk stops. `VehicleAimIncrement` makes one on
/// foot (`0x5fb4b0` -> `0x72ead0`), the sky click's arm another (`0x72f160`). The follow's own
/// steering holds the clear off and runs on.
#[test]
fn a_pitch_set_ends_a_walking_follow_inside_its_call() {
    for sky in [false, true] {
        let Some(mut rig) = following_steered() else {
            return;
        };
        rig.run(3);
        assert!(control_saw_follow(&rig), "its own steering leaves it on");
        assert!(forward(&rig), "the body runs");
        call(&mut rig, "");
        let log = if sky {
            crate::player::sky_arm_pitch(rig.app.world_mut(), 0.5);
            super::live::with_live_world(rig.app.world_mut(), |s| {
                s.eval::<String>("return table.concat(LOG, ',')")
            })
            .expect("a VM")
            .expect("the chunk runs")
        } else {
            call(&mut rig, "VehicleAimIncrement(0.1)")
        };
        let walks = rig
            .app
            .world()
            .resource::<crate::player::Player>()
            .auto_forward();
        assert_eq!(
            (log.as_str(), walks),
            ("AUTOFOLLOW_END:nil", false),
            "{sky}"
        );
        rig.run(1);
        assert!(!forward(&rig), "its stop ran");
    }
}

/// Whether our body's movement word runs forward.
fn forward(rig: &Rig) -> bool {
    let player = rig.app.world().resource::<crate::player::Player>();
    player.driven.block.flags & benilla_movement::flags::FORWARD != 0
}

/// A relative move under the look sets the body's facing whether or not it changes (`0x5fb345`),
/// so a move and its release in one input pass end the follow inside the move (`0x72ea86`). The
/// orbit's move reaches no set and leaves it on.
#[test]
fn a_look_move_ends_the_follow_and_an_orbit_move_does_not() {
    use crate::player::CameraControl;
    for (verb, delta, ends) in [
        ("TurnOrActionStart", 40.0, true),
        ("TurnOrActionStart", 0.0, true),
        ("CameraOrSelectOrMoveStart", 40.0, false),
    ] {
        let Some(mut rig) = following() else {
            return;
        };
        // The verbs are protected: run as a key binding, which is secure.
        super::live::with_live_world(rig.app.world_mut(), |s| s.run_binding(&format!("{verb}()")))
            .expect("a VM")
            .expect("the verb runs");
        let world = rig.app.world_mut();
        assert!(
            world.resource::<CameraControl>().is_looking(),
            "the look engages inside the call"
        );
        assert!(
            world
                .resource::<crate::player::FollowState>()
                .guid
                .is_some(),
            "a press with no move ends nothing inside its call"
        );
        crate::player::take_relative_move(
            world,
            crate::runtime::async_clock::LookMove {
                delta: bevy::prelude::Vec2::new(delta, 0.0),
                at: 0,
            },
        );
        let on = world
            .resource::<crate::player::FollowState>()
            .guid
            .is_some();
        assert_eq!(!on, ends, "{verb} {delta}");
    }
}
