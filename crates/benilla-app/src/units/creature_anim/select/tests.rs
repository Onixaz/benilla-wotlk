//! Tests for the pure animation selection in [`super`].

use super::*;
use crate::units::creature_anim::move_flags::MoveFlags;

fn moving_forward(speed: f32) -> MovementState {
    MovementState {
        speed,
        flags: move_flags::FORWARD,
        ..Default::default()
    }
}

/// The landing pick of a body at the stock run speed.
fn lands(flags: MoveFlags) -> Option<u16> {
    let state = MovementState {
        speed: 7.0,
        flags,
        ..Default::default()
    };
    jump_land_pick(&state, 2.5)
}

fn clip(anim_id: u16, move_speed: f32) -> AnimClip {
    AnimClip {
        anim_id,
        seq_index: 0,
        looping: true,
        duration: 1.0,
        move_speed,
        blend_time: 0.25,
        bounds_center: Vec3::ZERO,
        bounds_radius: 0.0,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        events: Vec::new().into(),
        frequency: 0,
        replay: (0, 0),
        poses_bones: true,
        outgoing_clamps: false,
    }
}

#[test]
fn stationary_is_stand() {
    assert_eq!(
        gait_candidates(&MovementState::default(), 2.5, None, None),
        &[STAND]
    );
}

#[test]
fn walk_run_boundary_is_twice_walk_speed() {
    assert_eq!(gait_candidates(&moving_forward(4.9), 2.5, None, None)[0], 4);
    assert_eq!(gait_candidates(&moving_forward(5.0), 2.5, None, None)[0], 4); // exactly 2× is Walk
    assert_eq!(gait_candidates(&moving_forward(5.1), 2.5, None, None)[0], 5);
}

/// The selector reads the speed, never `MOVEFLAG_WALKING`: walk mode's speed, `min(walk, run)`,
/// lands under the `2 × walkSpeed` Run boundary at any 1.12 speed set, so the speed cascade feeds
/// the gait cascade here with no number in between.
#[test]
fn the_walk_bit_reaches_the_clip_through_the_speed_and_nothing_else() {
    use crate::units::creature_anim::move_flags as f;
    let speeds = benilla_protocol::MoveSpeeds {
        walk: 2.5,
        run: 7.0,
        run_back: 4.5,
        swim: 4.722,
        swim_back: 2.5,
        turn_rate: std::f32::consts::PI,
        ..Default::default()
    };
    let gait = |flags: MoveFlags| {
        let mv = MovementState {
            speed: benilla_session::net::current_speed(&speeds, flags),
            flags,
            ..Default::default()
        };
        gait_candidates(&mv, speeds.walk, None, None)[0]
    };
    assert_eq!(gait(f::FORWARD), 5, "no walk bit: Run");
    assert_eq!(gait(f::FORWARD | f::WALKING), 4, "walk bit: Walk");
    // Backward is WalkBackwards (13) either way: the walk bit changes only its speed and rate.
    assert_eq!(gait(f::BACKWARD), 13);
    assert_eq!(gait(f::BACKWARD | f::WALKING), 13);
    let mounted = benilla_protocol::MoveSpeeds {
        run: 11.2,
        ..speeds
    };
    let mv = MovementState {
        speed: benilla_session::net::current_speed(&mounted, f::FORWARD),
        flags: f::FORWARD,
        ..Default::default()
    };
    assert_eq!(
        gait_candidates(&mv, mounted.walk, None, None)[0],
        143,
        "Sprint above 11"
    );
}

#[test]
fn boundary_scales_with_the_units_own_walk_speed() {
    assert_eq!(gait_candidates(&moving_forward(7.0), 4.0, None, None)[0], 4);
    assert_eq!(gait_candidates(&moving_forward(7.0), 2.5, None, None)[0], 5);
}

#[test]
fn fast_run_above_eleven() {
    assert_eq!(
        gait_candidates(&moving_forward(11.0), 2.5, None, None),
        &[143, 5, 4, 0]
    );
}

#[test]
fn backward_is_walkbackwards() {
    let s = MovementState {
        speed: 9.0,
        flags: move_flags::BACKWARD | move_flags::STRAFE_LEFT,
        ..Default::default()
    };
    assert_eq!(gait_candidates(&s, 2.5, None, None), &[13, 4, 0]);
}

#[test]
fn swimming_back_forward_strafe_and_idle() {
    // The swim row: forward 42, back 45, strafe SwimLeft 43 / SwimRight 44, still 41.
    let back = MovementState {
        speed: 4.0,
        flags: move_flags::SWIMMING | move_flags::BACKWARD,
        ..Default::default()
    };
    assert_eq!(gait_candidates(&back, 2.5, None, None), &[45, 41, 0]);
    let fwd = MovementState {
        speed: 4.0,
        flags: move_flags::SWIMMING | move_flags::FORWARD,
        ..Default::default()
    };
    assert_eq!(gait_candidates(&fwd, 2.5, None, None), &[42, 41, 0]);
    let left = MovementState {
        speed: 4.0,
        flags: move_flags::SWIMMING | move_flags::STRAFE_LEFT,
        ..Default::default()
    };
    assert_eq!(gait_candidates(&left, 2.5, None, None), &[43, 42, 41, 0]);
    let right = MovementState {
        speed: 4.0,
        flags: move_flags::SWIMMING | move_flags::STRAFE_RIGHT,
        ..Default::default()
    };
    assert_eq!(gait_candidates(&right, 2.5, None, None), &[44, 42, 41, 0]);
    // The cascade is strafe, backward, forward: a strafe diagonal side-strokes.
    let diag = MovementState {
        speed: 4.0,
        flags: move_flags::SWIMMING | move_flags::FORWARD | move_flags::STRAFE_LEFT,
        ..Default::default()
    };
    assert_eq!(gait_candidates(&diag, 2.5, None, None), &[43, 42, 41, 0]);
    let back_diag = MovementState {
        speed: 4.0,
        flags: move_flags::SWIMMING | move_flags::BACKWARD | move_flags::STRAFE_RIGHT,
        ..Default::default()
    };
    assert_eq!(
        gait_candidates(&back_diag, 2.5, None, None),
        &[44, 42, 41, 0]
    );
    let fwd_back = MovementState {
        speed: 4.0,
        flags: move_flags::SWIMMING | move_flags::FORWARD | move_flags::BACKWARD,
        ..Default::default()
    };
    assert_eq!(gait_candidates(&fwd_back, 2.5, None, None), &[45, 41, 0]);
    let turn_moving = MovementState {
        speed: 4.0,
        flags: move_flags::SWIMMING | move_flags::FORWARD | move_flags::LEFT,
        ..Default::default()
    };
    // The turn is no part of a moving swimmer's pick (`0x7170ab`).
    assert_eq!(gait_candidates(&turn_moving, 2.5, None, None), &[42, 41, 0]);
    let turn = MovementState {
        flags: move_flags::SWIMMING | move_flags::LEFT,
        ..Default::default()
    };
    assert_eq!(gait_candidates(&turn, 2.5, None, None), &[41, 0]);
    let idle = MovementState {
        flags: move_flags::SWIMMING,
        ..Default::default()
    };
    assert_eq!(gait_candidates(&idle, 2.5, None, None), &[41, 0]);
}

#[test]
fn airborne_splits_jump_fall_and_step_off() {
    // A jump arc plays the 37/38 bracket, a FALLING_FAR latch the Fall (40) loop, and a step-off
    // fall before the latch no special: the gait holds through it.
    let special = |far, fall| {
        current_special(&MovementState {
            flags: move_flags::FORWARD | move_flags::FALLING | far,
            fall,
            ..Default::default()
        })
    };
    let (jump, near) = (Some(FallStart::Jump(1)), MoveFlags::empty());
    assert_eq!(special(near, jump), Some(Special::Jump));
    assert_eq!(special(near, None), None);
    assert_eq!(special(move_flags::FALLING_FAR, jump), Some(Special::Fall));
    assert_eq!(special(move_flags::FALLING_FAR, None), Some(Special::Fall));
}

#[test]
fn fall_is_the_40_loop() {
    // Fall (40) has no enter one-shot: `enter_special` goes straight to the loop.
    assert_eq!(Special::Fall.enter(), 40);
    assert_eq!(Special::Fall.loop_id(), 40);
}

#[test]
fn jump_sequence_ids() {
    // JumpStart 37 → Jump 38 → the landing pick.
    assert_eq!(Special::Jump.enter(), 37);
    assert_eq!(Special::Jump.loop_id(), 38);
}

#[test]
fn the_landing_pick_reads_the_moves_and_the_pace() {
    // Stopped JumpEnd 39, forward or strafing JumpLandRun 187; backpedaling, walking, swimming or
    // flying (`0x73d35e`) no clip, the gait taking over at touchdown.
    use move_flags::*;
    assert_eq!(lands(MoveFlags::empty()), Some(39));
    assert_eq!(lands(FORWARD), Some(187));
    assert_eq!(lands(STRAFE_LEFT), Some(187));
    assert_eq!(lands(FORWARD | STRAFE_RIGHT), Some(187));
    assert_eq!(lands(BACKWARD), None);
    assert_eq!(lands(BACKWARD | STRAFE_LEFT), None);
    assert_eq!(lands(FORWARD | WALKING), None);
    assert_eq!(lands(SWIMMING), None);
    assert_eq!(lands(FORWARD | SWIMMING), None);
    assert_eq!(lands(FLYING), None);
    assert_eq!(lands(FORWARD | FLYING), None);
    // A root taken in the fall has dropped the moves by the landing (`0x9884b8`), whose word test
    // asks swimming and flying alone (`0x73d35e`).
    assert_eq!(lands(ROOT), Some(39));
}

#[test]
fn standstate_is_a_pose_special_only_while_still() {
    let sit = MovementState {
        stand_state: 1,
        ..Default::default()
    };
    assert_eq!(current_special(&sit), Some(Special::Pose(1)));
    // SitDown 96 → Sit 97.
    assert_eq!(Special::Pose(1).enter(), 96);
    assert_eq!(Special::Pose(1).loop_id(), 97);
    // Sleep and Kneel.
    assert_eq!(
        (Special::Pose(3).enter(), Special::Pose(3).loop_id()),
        (99, 100)
    );
    assert_eq!(
        (Special::Pose(8).enter(), Special::Pose(8).loop_id()),
        (114, 115)
    );
    // Moving suppresses the pose.
    let sit_moving = MovementState {
        speed: 3.0,
        flags: move_flags::FORWARD,
        stand_state: 1,
        ..Default::default()
    };
    assert_eq!(current_special(&sit_moving), None);
    assert_eq!(gait_candidates(&sit_moving, 2.5, None, None), &[4, 0]);
}

#[test]
fn turn_in_place_shuffles_but_moving_turn_runs() {
    // Turning in place plays the shuffle (11, 12).
    let left = MovementState {
        flags: move_flags::LEFT,
        ..Default::default()
    };
    assert_eq!(gait_candidates(&left, 2.5, None, None), &[11, 0]);
    let right = MovementState {
        flags: move_flags::RIGHT,
        ..Default::default()
    };
    assert_eq!(gait_candidates(&right, 2.5, None, None), &[12, 0]);
    // An attacker holds its Ready idle through the turn (`0x7245f7` ahead of `0x72460b`).
    assert_eq!(gait_candidates(&right, 2.5, Some(26), None), &[26, 25, 0]);
    // Turning while moving plays the gait.
    let move_turn = MovementState {
        speed: 3.0,
        flags: move_flags::FORWARD | move_flags::LEFT,
        ..Default::default()
    };
    assert_eq!(gait_candidates(&move_turn, 2.5, None, None), &[4, 0]);
}

#[test]
fn sheath_clip_is_the_0x88_test() {
    // `0x88` is the mask of sheath types 3 and 7, which play HipSheath (90); the rest play 89.
    assert_eq!(sheath_clip(3), 90);
    assert_eq!(sheath_clip(7), 90);
    for t in [0, 1, 2, 4, 5, 6, 8] {
        assert_eq!(sheath_clip(t), 89, "type {t}");
    }
}

#[test]
fn swing_ids_by_weapon_class() {
    // The mainhand table.
    assert_eq!(swing_anim_main(Some((2, 7))), 17); // 1H sword
    assert_eq!(swing_anim_main(Some((2, 5))), 18); // 2H mace
    assert_eq!(swing_anim_main(Some((2, 0xa))), 19); // staff
    assert_eq!(swing_anim_main(Some((2, 0x14))), 19); // fishing pole
    assert_eq!(swing_anim_main(Some((2, 0xf))), 85); // dagger stabs, not Attack1H
    assert_eq!(swing_anim_main(Some((2, 0xd))), 16); // fist swings unarmed
    assert_eq!(swing_anim_main(Some((2, 2))), 16); // bow in melee swings unarmed
    assert_eq!(swing_anim_main(Some((4, 6))), 16); // non-weapon class
    assert_eq!(swing_anim_main(None), 16);
    // Offhand (HitInfo & 0x4): dagger pierces, weapons swing, empty punches.
    assert_eq!(swing_anim_off(Some((2, 0xf))), 88);
    assert_eq!(swing_anim_off(Some((2, 0))), 87);
    assert_eq!(swing_anim_off(Some((4, 6))), 117);
    assert_eq!(swing_anim_off(None), 117);
}

#[test]
fn ready_ids_bucket_differently_from_swings() {
    // Fist and dagger ready as 1H, though they swing 16 and 85.
    assert_eq!(ready_anim(Some((2, 0xd)), None), 26);
    assert_eq!(ready_anim(Some((2, 0xf)), None), 26);
    assert_eq!(ready_anim(Some((2, 0x14)), None), 26); // fishing pole
    assert_eq!(ready_anim(Some((2, 8)), None), 27); // 2H sword
    assert_eq!(ready_anim(Some((2, 6)), None), 28); // polearm
    assert_eq!(ready_anim(Some((2, 2)), None), 25); // bow
    assert_eq!(ready_anim(None, None), 25);
}

/// `0x714dd0`: a mainhand that is no weapon leaves the pick to the offhand, and anything in the
/// offhand readies a two-hander as 1H.
#[test]
fn the_offhand_takes_part_in_the_ready_pick() {
    let (sword, two_hander, shield) = ((2, 7), (2, 8), (4, 6));
    assert_eq!(ready_anim(None, Some(sword)), 26);
    assert_eq!(ready_anim(Some((15, 0)), Some(sword)), 26);
    assert_eq!(ready_anim(None, Some(shield)), 25);
    assert_eq!(ready_anim(Some(two_hander), Some(two_hander)), 26);
    assert_eq!(ready_anim(Some(two_hander), Some(shield)), 26);
}

#[test]
fn ready_idle_only_while_standing() {
    // Standing and engaged: the Ready idle, with the unarmed and Stand fallbacks.
    assert_eq!(
        gait_candidates(&MovementState::default(), 2.5, Some(26), None),
        &[26, 25, 0]
    );
    // The caller drops the Ready while moving: locomotion outranks it.
    assert_eq!(gait_candidates(&moving_forward(3.0), 2.5, None, None)[0], 4);
}

#[test]
fn reconcile_priority_is_stow_over_draw() {
    // `& 4` stows unconditionally, even engaged (swimming mid-combat).
    assert_eq!(
        reconcile_sheath(1, 42, 4, true, true, 1, false, None),
        Some(0)
    );
    // `& 0x10` stows before the engaged draw: fists need empty hands.
    assert_eq!(
        reconcile_sheath(1, 25, 0x10, true, true, 1, false, None),
        Some(0)
    );
    // Engaged draws melee even on a flagless clip.
    assert_eq!(
        reconcile_sheath(0, 0, 0, true, true, 0, false, None),
        Some(1)
    );
    // `& 0x20` draws without engagement (readying, fishing).
    assert_eq!(
        reconcile_sheath(0, 133, 0x20, false, true, 0, false, None),
        Some(1)
    );
    // No flags, not engaged: the local player is left alone (a manual toggle persists).
    assert_eq!(reconcile_sheath(1, 0, 0, false, true, 0, false, None), None);
    assert_eq!(reconcile_sheath(0, 0, 0, false, true, 1, false, None), None);
}

#[test]
fn reconcile_mounted_is_a_persistent_draw_block() {
    // Mounted stows on every recompute, over the engaged draw, the `& 0x20` draw and a remote's
    // server byte.
    assert_eq!(
        reconcile_sheath(1, 0, 0, true, true, 1, true, None),
        Some(0)
    );
    assert_eq!(
        reconcile_sheath(1, 133, 0x20, false, true, 1, true, None),
        Some(0)
    );
    assert_eq!(
        reconcile_sheath(1, 0, 0, false, false, 1, true, None),
        Some(0)
    );
    // Already stowed: the caller's `forced != cur` gate skips the write.
    assert_eq!(
        reconcile_sheath(0, 0, 0, false, true, 0, true, None),
        Some(0)
    );
}

#[test]
fn reconcile_ranged_exemption_and_remote_pull_through() {
    // Ranged-drawn, the ten ranged ids are exempt from the `& 0x10` stow and the `& 0x20` draw
    // (`0x71d334`)…
    for anim in [46, 49, 105, 106, 107, 108, 109, 110, 111, 112] {
        for flags in [0x10, 0x20] {
            assert_eq!(
                reconcile_sheath(2, anim, flags, false, true, 2, false, None),
                None,
                "{anim} {flags:#x}"
            );
        }
    }
    // …any other `& 0x20` clip draws melee over the ranged weapon (`0x7382d7`)…
    assert_eq!(
        reconcile_sheath(2, 133, 0x20, false, true, 2, false, None),
        Some(1)
    );
    // …any other `& 0x10` clip stows while ranged-drawn (an emote lowers the bow)…
    assert_eq!(
        reconcile_sheath(2, 60, 0x10, false, true, 2, false, None),
        Some(0)
    );
    // …and being engaged draws no melee weapon while ranged-drawn.
    assert_eq!(reconcile_sheath(2, 0, 0, true, true, 2, false, None), None);
    // A remote unit keeps its ranged weapon out whatever the server byte says (`0x73825c`).
    assert_eq!(
        reconcile_sheath(2, 0, 0, false, false, 0, false, None),
        None
    );
    assert_eq!(
        reconcile_sheath(2, 46, 0x20, true, false, 1, false, None),
        None
    );
    // A remote unit with no force takes the server byte (a swim ends, it redraws)…
    assert_eq!(
        reconcile_sheath(0, 0, 0, false, false, 1, false, None),
        Some(1)
    );
    // …but the local player's committed state is never server-reconciled.
    assert_eq!(reconcile_sheath(0, 0, 0, false, true, 1, false, None), None);
}

#[test]
fn backpedal_rate_speeds_up_a_slow_design_speed() {
    // Backpedaling at 4.5 yd/s on a WalkBackwards authored at 2.5: 1.8×.
    assert!((playback_rate(&clip(13, 2.5), Some(4.5), 1.0) - 1.8).abs() < 1e-5);
    assert!((playback_rate(&clip(5, 7.0), Some(7.0), 1.0) - 1.0).abs() < 1e-5);
}

#[test]
fn non_locomotion_clips_play_at_unit_rate() {
    assert_eq!(playback_rate(&clip(0, 0.0), Some(9.0), 1.0), 1.0); // idle
    assert_eq!(playback_rate(&clip(38, 0.0), Some(9.0), 1.0), 1.0); // jump hang (moveSpeed 0)
    assert_eq!(playback_rate(&clip(60, 2.0), Some(9.0), 1.0), 1.0); // an id outside the scaled set
}

/// The divisor is `moveSpeed · |modelScale|`, not `moveSpeed` alone.
#[test]
fn a_big_model_cycles_its_legs_slower_for_the_same_ground_speed() {
    // The Gordok Ogre-Mage (creature 11443, display 12472): `CreatureModelScale` 2.2, walking at
    // vmangos' `speed_walk` 1.6 × 2.5 = 4.0 yd/s on a Walk (4) authored at 2.5; 1.60× scale-blind.
    assert!((playback_rate(&clip(4, 2.5), Some(4.0), 2.2) - 0.727_27).abs() < 1e-4);
    // The riding sabre (model 457, `CreatureModelScale` 1.5) at a 60% mount's 11.2 yd/s on a Run
    // (5) authored at 6.94: 1.08×, not the scale-blind 1.61×.
    assert!((playback_rate(&clip(5, 6.94), Some(11.2), 1.5) - 1.075_89).abs() < 1e-4);
    assert!((playback_rate(&clip(5, 6.94), Some(11.2), 1.0) - 1.613_83).abs() < 1e-4);
}

/// The guard tests the divisor, so scale 0 (`OBJECT_FIELD_SCALE_X` is server-set) plays at 1×,
/// and `|modelScale|` makes a negative scale mirror, never reverse.
#[test]
fn a_degenerate_model_scale_falls_through_to_unit_rate() {
    assert_eq!(playback_rate(&clip(4, 2.5), Some(4.0), 0.0), 1.0);
    assert!((playback_rate(&clip(4, 2.5), Some(4.0), -2.2) - 0.727_27).abs() < 1e-4);
}

/// `moveSpeed`'s size alone rates a gait (`0x738900`): an authored backwards one is negative
/// (WalkBackwards at -2.5) and is scaled as its forward fallback is.
#[test]
fn an_authored_backwards_gait_is_rated_by_its_size() {
    for (speed, scale, want) in [(-2.5, 1.0, 1.8), (2.5, 1.0, 1.8), (-2.5, 2.0, 0.9)] {
        let rate = playback_rate(&clip(13, speed), Some(4.5), scale);
        assert!((rate - want).abs() < 1e-5, "{speed} at {scale}: {rate}");
    }
}

/// The gait id, the landing and the rate read the base speed (`0x717150`, `0x73d39f`, `0x7388ee`),
/// never the speed a slope leaves; a unit with no moving bit is not rated (`0x7388d6`).
#[test]
fn a_blocked_runner_picks_and_rates_by_its_base_speed() {
    let run = |base: f32, achieved: f32| MovementState {
        speed: achieved,
        base_speed: Some(base),
        flags: move_flags::FORWARD,
        ..Default::default()
    };
    for (state, gait, landing) in [
        (run(7.0, 0.0), 5, Some(187)),
        (run(5.1, 5.1), 5, Some(187)),
        (run(5.0, 5.0), 4, None),
        (run(3.5, 9.0), 4, None),
        (run(11.0, 0.0), 143, Some(187)),
        (run(10.9, 14.0), 5, Some(187)),
    ] {
        assert_eq!(gait_candidates(&state, 2.5, None, None)[0], gait);
        assert_eq!(jump_land_pick(&state, 2.5), landing, "{gait}");
        assert_eq!(state.rated_speed(), state.base_speed);
    }
    for (flags, rated) in [
        (move_flags::ASCENDING, true),
        (move_flags::DESCENDING, true),
        (move_flags::LEFT, false),
        (move_flags::FALLING, false),
        (MoveFlags::empty(), false),
    ] {
        let state = MovementState {
            flags,
            ..run(7.0, 7.0)
        };
        assert_eq!(state.rated_speed().is_some(), rated, "{flags:?}");
    }
    assert_eq!(playback_rate(&clip(39, 2.5), None, 1.0), 1.0);
}

#[test]
fn ranged_load_idle_selects_by_weapon_and_ranks_below_ready() {
    // The LUT: ranged-slot subclass → the Load/Hold clip.
    assert_eq!(ranged_load_anim(Some((2, 2))), 105); // Bow → LoadBow
    assert_eq!(ranged_load_anim(Some((2, 3))), 106); // Gun → LoadRifle
    assert_eq!(ranged_load_anim(Some((2, 18))), 106); // Crossbow → LoadRifle
    assert_eq!(ranged_load_anim(Some((2, 16))), 112); // Thrown → LoadThrown
    assert_eq!(ranged_load_anim(Some((2, 19))), 111); // Wand → HoldThrown
    assert_eq!(ranged_load_anim(None), 25); // empty ranged slot → ReadyUnarmed
    assert_eq!(ranged_load_anim(Some((4, 1))), 25); // a non-weapon item → ReadyUnarmed

    // Standing with the idle armed: its own candidate arm, ReadyUnarmed the model fallback.
    let standing = MovementState::default();
    assert_eq!(
        gait_candidates(&standing, 2.5, None, Some(105)),
        &[105, 25, 0]
    );
    // The engaged melee Ready outranks it, though the two never co-occur: auto-shot sets no engaged
    // guid.
    assert_eq!(gait_candidates(&standing, 2.5, Some(26), Some(105))[0], 26);
    assert_eq!(
        gait_candidates(&moving_forward(3.0), 2.5, None, Some(105))[0],
        4
    );
    // It outranks the state-emote resolver.
    assert_eq!(
        base_candidates(&standing, 2.5, None, Some(105), Some(234)).as_slice(),
        &[105, 25, 0]
    );
}

/// The reference's ranged-idle resolver claims the drawn ranged idle ([`ranged_idle_gate`]) on the
/// ranged sheath (`cmp [+0xb5c],2`) and the local auto-repeat bit `0x200` (`test ah,0x2`) alone.
/// The any-caster hold `0x400` is tested only by the completion dispatcher's Hold sustain: one
/// Serpent Sting sets it and no volley end clears it, so admitting it would leave a shooter aiming.
#[test]
fn the_ranged_idle_is_entered_by_the_auto_repeat_bit_and_the_ranged_sheath_alone() {
    assert!(ranged_idle_gate(true, Some(2)));
    // It needs the ranged sheath (2): a melee-drawn or stowed unit is never in the family.
    assert!(!ranged_idle_gate(true, Some(1)));
    assert!(!ranged_idle_gate(true, Some(0)));
    assert!(!ranged_idle_gate(true, None));
    // Drawn ranged without auto-repeat, as after one Serpent Sting or on any remote shooter (only
    // the local cast-send sets `0x200`): no aim pose, whatever `0x400` says.
    assert!(!ranged_idle_gate(false, Some(2)));
}

/// The completion dispatch promotes each ranged Load to its family's Hold (slots 11, 12 and 15),
/// the cycle's one looping clip. A fire clip recomputes the base like any one-shot, through the
/// dispatcher's deferred fire site.
#[test]
fn each_ranged_load_promotes_to_its_weapon_familys_hold() {
    assert_eq!(ranged_hold_anim(105), 109); // LoadBow → HoldBow
    assert_eq!(ranged_hold_anim(106), 110); // LoadRifle → HoldRifle
    assert_eq!(ranged_hold_anim(112), 111); // LoadThrown → HoldThrown
    assert_eq!(ranged_hold_anim(111), 111); // the wand's idle IS the hold: it re-arms itself
    assert_eq!(ranged_hold_anim(25), 25); // no ranged weapon holds nothing: ReadyUnarmed stays
    assert_eq!(ranged_hold_anim(46), 46); // a fire id is no Load and maps onto no hold
}

/// The state-emote resolver runs right after the chair loops and before the idle fallback: a set
/// state outranks the swim idle, the prowl idle and Stand, and everything ahead of it outranks the
/// state.
#[test]
fn a_set_state_outranks_the_idle_fallbacks_and_nothing_before_them() {
    let claimed = |state: &MovementState, ready, ranged, anim| {
        base_candidates(state, 2.5, ready, ranged, anim)
            .as_slice()
            .to_vec()
    };
    let still = MovementState::default();
    assert_eq!(claimed(&still, None, None, Some(234)), [234, STAND]);
    assert_eq!(claimed(&still, None, None, None), [STAND]);

    // Behind it: the swim idle (`/stand`, state 26, plays AnimID 0) and the prowl idle.
    let swimming = MovementState {
        flags: move_flags::SWIMMING,
        ..Default::default()
    };
    assert_eq!(claimed(&swimming, None, None, None), [41, 0]);
    assert_eq!(claimed(&swimming, None, None, Some(0)), [0, STAND]);
    assert_eq!(claimed(&swimming, None, None, Some(234)), [234, STAND]);
    let prowling = MovementState {
        stealthed: true,
        ..Default::default()
    };
    assert_eq!(claimed(&prowling, None, None, None), [STEALTH_STAND, STAND]);
    assert_eq!(claimed(&prowling, None, None, Some(234)), [234, STAND]);

    // Ahead of it: locomotion, swimming included, runs on the move bits alone.
    let swim_forward = MovementState {
        flags: move_flags::SWIMMING | move_flags::FORWARD,
        ..Default::default()
    };
    assert_eq!(claimed(&swim_forward, None, None, Some(234)), [42, 41, 0]);
    assert_eq!(claimed(&moving_forward(3.0), None, None, Some(234)), [4, 0]);
    // The turn shuffle, the Ready idle (a swimmer's is the swim idle), the ranged idle and the
    // chair loops all come first.
    let turning = MovementState {
        flags: move_flags::LEFT,
        ..Default::default()
    };
    assert_eq!(claimed(&turning, None, None, Some(234)), [11, 0]);
    assert_eq!(claimed(&still, Some(26), None, Some(234)), [26, 25, 0]);
    assert_eq!(claimed(&swimming, Some(26), None, Some(234)), [41, 0]);
    assert_eq!(claimed(&still, None, Some(105), Some(234)), [105, 25, 0]);
    // The ranged-idle resolver has no swim gate: a swimmer takes it too.
    assert_eq!(claimed(&swimming, None, Some(105), Some(234)), [105, 25, 0]);
    let chair = MovementState {
        stand_state: 4,
        ..Default::default()
    };
    assert_eq!(claimed(&chair, None, None, Some(234)), [102, 0]);
    // A turning swimmer is no shuffle (the fidget gate refuses `SWIMMING`) and no mover: the state.
    let swim_turning = MovementState {
        flags: move_flags::SWIMMING | move_flags::LEFT,
        ..Default::default()
    };
    assert_eq!(claimed(&swim_turning, None, None, Some(234)), [234, STAND]);
    assert_eq!(claimed(&swim_turning, None, None, None), [41, 0]);
}

/// The resolver's verdict: a row's `AnimID` is taken as it is, 0 included; a missing row or no
/// state passes over; the interact NPC passes over a row with `0x2000`.
#[test]
fn the_state_resolver_claims_a_row_even_when_its_anim_is_stand() {
    assert_eq!(state_emote_anim(26, Some(0), Some(0), false), Some(0));
    assert_eq!(
        state_emote_anim(28, Some(234), Some(0x2000), false),
        Some(234)
    );
    assert_eq!(state_emote_anim(28, Some(234), Some(0x2000), true), None);
    assert_eq!(state_emote_anim(29, Some(235), Some(0), true), Some(235));
    assert_eq!(state_emote_anim(30, None, None, false), None, "no row");
    assert_eq!(
        state_emote_anim(0, Some(0), Some(0), false),
        None,
        "no state"
    );
}

// ── The per-play one-shot route ── `esi` is the reference's route flag. Ids: Attack1H 17 (a combat
// swing), EmoteApplaud 80 and EmoteBow 66 (waist-up emotes), EmoteCheer 68 (a full-body emote);
// `stand_state` 1 is seated.
use OneShotRoute::{FullBody, Masked};

/// [`route_oneshot`] for an id that is its own BehaviorID, on a unit doing nothing else.
fn route(id: u16, flags: MoveFlags, stand_state: u8) -> OneShotRoute {
    let falling = flags.intersects(move_flags::FALLING);
    let state = SplitState {
        flags,
        stand_state,
        falling,
        ..default()
    };
    route_oneshot(id, id, &state)
}

#[test]
fn route_row1_standing_swing_is_full_body() {
    assert_eq!(route(17, MoveFlags::empty(), 0), FullBody);
}

#[test]
fn route_row2_running_swing_is_masked() {
    // Moving (`0x2e000ff`, `0x723f44`): the SpineLow overlay over the run.
    assert_eq!(route(17, move_flags::FORWARD, 0), Masked);
    // Every direction bit commits the legs, the keyboard turn keys in `0x3f` included.
    for f in [
        move_flags::BACKWARD,
        move_flags::STRAFE_LEFT,
        move_flags::LEFT,
        move_flags::RIGHT,
        move_flags::SWIMMING,
    ] {
        assert_eq!(route(17, f, 0), Masked, "flag {f:#x}");
    }
}

#[test]
fn route_row3_midair_swing_is_masked() {
    assert_eq!(route(17, move_flags::FALLING, 0), Masked);
    // An emote mid-jump is masked too: the legs keep the jump.
    assert_eq!(route(68, move_flags::FALLING, 0), Masked);
    // A melee id takes the bare bit, upper set or not, where the upper arm reads a real fall.
    let first_tick = SplitState {
        flags: move_flags::FALLING,
        ..default()
    };
    assert_eq!(route_oneshot(170, 170, &first_tick), Masked);
    assert_eq!(route_oneshot(68, 68, &first_tick), FullBody);
}

#[test]
fn route_row4_seated_emote_is_masked() {
    assert_eq!(route(80, MoveFlags::empty(), 1), Masked);
    assert_eq!(route(70, MoveFlags::empty(), 1), Masked); // EmoteLaugh family
}

#[test]
fn route_row5_standing_clap_and_bow_are_full_body() {
    // 66 and 80 are not COMBAT: `esi` 0, bone 0; their waist-up look is authored, not routed.
    assert_eq!(route(80, MoveFlags::empty(), 0), FullBody);
    assert_eq!(route(66, MoveFlags::empty(), 0), FullBody);
}

#[test]
fn route_row6_standing_cheer_is_full_body() {
    // Routed as row 5; cheer's legs are authored large.
    assert_eq!(route(68, MoveFlags::empty(), 0), FullBody);
}

#[test]
fn route_row7_seated_cheer_is_masked() {
    // Row 6's clip seated: `esi` 1, and the overlay never reaches the legs, which stay seated.
    assert_eq!(route(68, MoveFlags::empty(), 1), Masked);
}

#[test]
fn route_land_row8_picks_land_clip_from_touchdown_input() {
    // Row 8 is `drive_animations`'s `Mode::Land`; its ids are the pick.
    assert_eq!(lands(MoveFlags::empty()), Some(39));
    assert_eq!(lands(move_flags::FORWARD), Some(187));
    assert_eq!(lands(move_flags::BACKWARD), None);
}

#[test]
fn route_classifier_memberships_are_the_decoded_bytes() {
    // The melee set is every swing, no emote; the upper set has 17, 66, 68 and 80.
    assert!(is_combat_anim(17));
    for id in [66, 68, 80] {
        assert!(!is_combat_anim(id), "emote {id} is not a swing");
    }
    for id in [16, 17, 18, 19, 85, 87, 88, 117] {
        assert!(is_combat_anim(id) && is_upper_set(id), "swing {id}");
    }
    // The whole tables, member and non-member alike, from the decoded bytes.
    let upper: Vec<u16> = [2, 8, 9, 10, 14, 15]
        .into_iter()
        .chain(16..=36)
        .chain(46..=49)
        .chain(51..=74)
        .chain(76..=78)
        .chain(80..=90)
        .chain(105..=113)
        .chain([117, 118])
        .chain(122..=125)
        .chain(128..=130)
        .chain([133, 134])
        .chain(136..=138)
        .chain(153..=156)
        .chain([185, 186, 195])
        .chain(213..=222)
        .chain([225])
        .collect();
    let full: Vec<u16> = [0, 1]
        .into_iter()
        .chain(3..=6)
        .chain(8..=13)
        .chain(37..=45)
        .chain(92..=95)
        .chain([119, 120, 127, 131, 132, 135, 143, 187, 193])
        .collect();
    for id in 0..=505u16 {
        assert_eq!(is_upper_set(id), upper.contains(&id), "upper set {id}");
        assert_eq!(is_full_set(id), full.contains(&id), "full set {id}");
    }
    // Forced-full-body carve-outs never mask, even seated.
    for id in [1, 6, 131, 132, 466, 467, 468, 472, 57, 58, 118] {
        assert_eq!(
            route(id, MoveFlags::empty(), 1),
            FullBody,
            "forced full-body {id}"
        );
    }
}

/// Every set reads the resolved id's BehaviorID: a tier variant routes as its base id, and the
/// shipped table holds such rows.
#[test]
fn a_tier_variant_routes_as_its_base_id() {
    use benilla_formats::{AnimDataCatalog, AnimEntry};
    let row = |behavior, tier| AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior,
        tier,
    };
    let catalog = AnimDataCatalog::from_rows([(300, row(68, 3)), (301, row(4, 3))]);
    let moving = SplitState {
        flags: move_flags::FORWARD,
        ..default()
    };
    assert_eq!(behavior_of(300, Some(&catalog)), 68);
    assert_eq!(behavior_of(300, None), 300, "no table yet: the id itself");
    let b = behavior_of(300, Some(&catalog));
    assert_eq!(route_oneshot(300, b, &moving), Masked);
    assert_eq!(
        route_oneshot(300, 300, &moving),
        FullBody,
        "by id it would not"
    );
    assert!(route_mounted(behavior_of(301, Some(&catalog))).mount);

    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let shipped = benilla_formats::load_anim_data_catalog(&mut chain).expect("AnimationData");
    let tiered = (0..=505u16)
        .filter(|&id| behavior_of(id, Some(&shipped)) != id)
        .collect::<Vec<_>>();
    assert!(!tiered.is_empty(), "the shipped table has tier rows");
    for id in tiered {
        let b = behavior_of(id, Some(&shipped));
        assert_eq!(
            route_oneshot(id, b, &moving),
            route_oneshot(b, b, &moving),
            "{id}"
        );
    }
}

#[test]
fn the_split_test_follows_each_arm() {
    let swing = |state: SplitState| route_oneshot(17, 17, &state);
    let turning = SplitState {
        flags: move_flags::LEFT,
        ..default()
    };
    assert_eq!(swing(turning), Masked, "turning idle: the upper arm");
    // A fighter or caster turning with neither strafe bit swings full body.
    for state in [
        SplitState {
            attacking: true,
            ..turning
        },
        SplitState {
            channeling: true,
            ..turning
        },
        SplitState {
            cast_anim: true,
            ..turning
        },
        SplitState {
            flags: MoveFlags::empty(),
            turn_latch: true,
            attacking: true,
            ..default()
        },
        SplitState {
            flags: move_flags::FORWARD | move_flags::LEFT,
            attacking: true,
            ..default()
        },
    ] {
        assert_eq!(swing(state), FullBody);
    }
    let strafing = SplitState {
        flags: move_flags::LEFT | move_flags::STRAFE_LEFT,
        attacking: true,
        ..default()
    };
    assert_eq!(swing(strafing), Masked, "a strafe bit keeps the split");
    // The turn latch alone splits an upper id, the flying bit too.
    let latched = SplitState {
        turn_latch: true,
        ..default()
    };
    assert_eq!(swing(latched), Masked);
    assert_eq!(route(17, move_flags::FLYING, 0), Masked);
    assert_eq!(route(17, move_flags::ASCENDING, 0), Masked);
    // A moving held cast splits any id; a channel is not a held cast.
    let moving_cast = SplitState {
        flags: move_flags::FORWARD,
        cast_anim: true,
        ..default()
    };
    assert_eq!(route_oneshot(126, 126, &moving_cast), Masked);
    let moving_channel = SplitState {
        channeling: true,
        ..moving_cast
    };
    assert_eq!(route_oneshot(126, 126, &moving_channel), FullBody);
    // A landing never splits, and fishing only standing or seated.
    assert_eq!(route_oneshot(39, 39, &moving_cast), FullBody);
    assert_eq!(route(133, MoveFlags::empty(), 1), Masked);
    assert_eq!(route(133, MoveFlags::empty(), 8), FullBody);
}

/// The ids the old sets lacked: a split CustomSpell plays on the key bone.
#[test]
fn the_custom_spell_rows_split_on_a_moving_unit() {
    for id in (153..=156).chain(213..=222).chain([225]) {
        assert_eq!(route(id, move_flags::FORWARD, 0), Masked, "{id}");
        assert_eq!(route(id, MoveFlags::empty(), 0), FullBody, "{id}, standing");
        assert!(route_mounted(id).rider_upper, "{id}");
    }
}

/// EmoteWork takes the key bone swimming or flying, split or not.
#[test]
fn emote_work_takes_the_key_bone_afloat() {
    assert_eq!(route(62, move_flags::SWIMMING, 0), Masked);
    assert_eq!(route(62, move_flags::FLYING, 0), Masked);
    assert_eq!(route(62, MoveFlags::empty(), 0), FullBody);
}

#[test]
fn mounted_routing_sends_each_id_where_the_bytes_do() {
    let r = |id| route_mounted(id);
    // EmoteKneel and EmoteBeg are in neither set: they play nowhere.
    for id in [75, 79] {
        assert_eq!((r(id).mount, r(id).rider_upper), (false, false), "{id}");
    }
    assert_eq!((r(68).mount, r(68).rider_upper), (false, true));
    assert_eq!((r(12).mount, r(12).rider_upper), (true, false));
    // Wound ids 8-10 are in both sets, and the full set keeps them off the rider.
    for id in 8..=10 {
        assert_eq!((r(id).mount, r(id).rider_upper), (true, false), "{id}");
    }
    assert_eq!((r(193).mount, r(193).rider_upper), (true, false), "Hover");
}

#[test]
fn standing_eat_is_masked_whatever_the_state() {
    assert_eq!(route(61, MoveFlags::empty(), 0), Masked);
    assert_eq!(route(61, move_flags::FORWARD, 0), Masked);
    assert_eq!(route(61, MoveFlags::empty(), 1), Masked);
}

#[test]
fn whirlwind_and_birth_play_full_body_while_moving() {
    for id in [126, 127] {
        assert_eq!(route(id, move_flags::FORWARD, 0), FullBody, "{id}");
        assert_eq!(route(id, MoveFlags::empty(), 1), FullBody, "{id}");
    }
}

#[test]
fn state_emote_idle_never_reached_during_a_special() {
    // `current_special` takes jumps and poses before `gait_candidates` runs, so the order is:
    // Special, every non-bare-Stand pick, the state-emote idle, Stand.
    let jumping = MovementState {
        flags: move_flags::FALLING,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    };
    assert!(current_special(&jumping).is_some());
    for stand_state in [1u8, 3, 8] {
        let posed = MovementState {
            stand_state,
            ..Default::default()
        };
        assert!(current_special(&posed).is_some());
    }
}

#[test]
fn strafe_body_offset_matches_the_client_sign_fold() {
    use move_flags::{BACKWARD, FORWARD, STRAFE_LEFT, STRAFE_RIGHT};
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
    // Pure strafe: ±90°, left-positive.
    assert_eq!(strafe_body_offset(STRAFE_LEFT), FRAC_PI_2);
    assert_eq!(strafe_body_offset(STRAFE_RIGHT), -FRAC_PI_2);
    // Forward diagonal: ±45°.
    assert_eq!(strafe_body_offset(STRAFE_LEFT | FORWARD), FRAC_PI_4);
    assert_eq!(strafe_body_offset(STRAFE_RIGHT | FORWARD), -FRAC_PI_4);
    // A backpedal diagonal mirrors (the client's `((flags>>1)&2)==(flags&2)` fold): back-left
    // faces the body forward-right.
    assert_eq!(strafe_body_offset(STRAFE_LEFT | BACKWARD), -FRAC_PI_4);
    assert_eq!(strafe_body_offset(STRAFE_RIGHT | BACKWARD), FRAC_PI_4);
    // Not strafing (or both strafe keys cancelling): no offset.
    assert_eq!(strafe_body_offset(FORWARD), 0.0);
    assert_eq!(strafe_body_offset(MoveFlags::empty()), 0.0);
    assert_eq!(strafe_body_offset(STRAFE_LEFT | STRAFE_RIGHT), 0.0);
}

#[test]
fn strafe_flip_always_swings_around_the_front() {
    use std::f32::consts::{FRAC_PI_2, PI};
    // The left-right flip is an exact 180° turn, where the absolute shortest arc ties; easing the
    // aim-relative offset keeps it within ±90° through the front at any aim, the ±π seam included.
    for aim in [0.0_f32, 1.3, PI - 0.01, -2.6] {
        for (from, to) in [(-FRAC_PI_2, FRAC_PI_2), (FRAC_PI_2, -FRAC_PI_2)] {
            // Converged exactly on the old pose, the tie.
            let mut yaw = super::super::wrap_pi(aim + from);
            for _ in 0..120 {
                yaw = ease_strafe_yaw(yaw, aim, to, 1.0 / 60.0);
                let off = super::super::wrap_pi(yaw - aim);
                assert!(
                    off.abs() <= FRAC_PI_2 + 1e-4,
                    "left the front arc: aim {aim}, {from}→{to}, offset {off}"
                );
            }
            let end = super::super::wrap_pi(yaw - aim);
            assert!((end - to).abs() < 1e-2, "did not converge: {end} vs {to}");
        }
    }
}

#[test]
fn the_active_movers_swim_pitch_takes_the_climb_law() {
    use std::f32::consts::FRAC_PI_4;
    let settle = |flags: MoveFlags, pitch: f32| {
        (0..240).fold(0.0, |p, _| ease_swim_pitch(p, flags, pitch, 1.0 / 60.0))
    };
    let fly = move_flags::FLYING;
    let forward = fly | move_flags::FORWARD;
    let back = fly | move_flags::BACKWARD;
    assert_eq!(settle(forward | move_flags::ASCENDING, 0.9), FRAC_PI_4);
    assert_eq!(settle(forward | move_flags::DESCENDING, 0.9), -FRAC_PI_4);
    assert_eq!(settle(back | move_flags::ASCENDING, 0.9), -FRAC_PI_4);
    assert_eq!(settle(back | move_flags::DESCENDING, 0.9), FRAC_PI_4);
    assert_eq!(settle(forward, 0.6), 0.6, "no climb: the reported pitch");
    let strafe = forward | move_flags::ASCENDING | move_flags::STRAFE_LEFT;
    assert_eq!(settle(strafe, 0.9), 0.0, "a strafe-climb is level");
    assert_eq!(
        settle(fly | move_flags::ASCENDING, 0.9),
        0.0,
        "a climb with neither forward nor back is level"
    );
}

#[test]
fn the_active_movers_swim_pitch_eases_on_the_reference_clock() {
    use std::f32::consts::{FRAC_PI_4, PI};
    let climb = move_flags::FLYING | move_flags::FORWARD | move_flags::ASCENDING;
    let step = |dt: f32| ease_swim_pitch(0.0, climb, 0.0, dt);
    let close = |a: f32, b: f32| assert!((a - b).abs() < 1e-5, "{a} vs {b}");
    close(step(1.0 / 60.0), FRAC_PI_4 * 4.0 * PI / 60.0);
    close(step(0.001), FRAC_PI_4 * 4.0 * PI / 90.0);
    close(step(1.0), FRAC_PI_4 * 4.0 * PI * 0.05);
    assert_eq!(
        ease_swim_pitch(FRAC_PI_4 - 0.005, climb, 0.0, 0.016),
        FRAC_PI_4
    );
    // Stopped it eases level; out of swim and flight it is level at once.
    assert!(ease_swim_pitch(0.5, move_flags::FLYING, 0.0, 0.016) > 0.0);
    assert_eq!(ease_swim_pitch(0.5, MoveFlags::empty(), 0.0, 0.016), 0.0);
}

#[test]
fn the_active_movers_fly_roll_eases_from_turn_rate() {
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
    let fly = move_flags::FLYING;
    let forward = fly | move_flags::FORWARD;
    let dt = 1.0 / 60.0;
    let step = |flags: MoveFlags, delta: f32| ease_swim_roll(0.0, flags, delta, dt, false);
    let close = |a: f32, b: f32| assert!((a - b).abs() < 1e-5, "{a} vs {b}");
    // facingDelta / elapsed * −0.15, then * elapsed * π/2.
    let target = 0.1 / dt * -0.15;
    close(step(forward, 0.1), target * dt * FRAC_PI_2);
    close(
        step(forward, 0.1),
        step(forward | move_flags::SWIMMING, 0.1),
    );
    assert_eq!(step(move_flags::SWIMMING | move_flags::FORWARD, 0.1), 0.0);
    assert_eq!(ease_swim_roll(0.4, MoveFlags::empty(), 0.1, dt, false), 0.0);
    // With forward released, a bank still out eases at ×4.
    close(
        ease_swim_roll(0.3, fly, 0.1, dt, false),
        0.3 + (target - 0.3) * dt * FRAC_PI_2 * 4.0,
    );
    // That ×4 rate reaches the ±π/4 clamp in one 1 rad step; a forward flyer does not.
    assert_eq!(ease_swim_roll(-0.1, fly, 1.0, dt, false), -FRAC_PI_4);
    assert_eq!(ease_swim_roll(0.1, fly, -1.0, dt, false), FRAC_PI_4);
    assert!(ease_swim_roll(0.0, forward, 1.0, dt, false) > -FRAC_PI_4);
    // The same dt clamp as the pitch channel.
    let clamped = |dt: f32| {
        let elapsed = dt.clamp(1.0 / 90.0, 0.05);
        0.1 / elapsed * -0.15 * elapsed * FRAC_PI_2
    };
    close(
        ease_swim_roll(0.0, forward, 0.1, 0.001, false),
        clamped(0.001),
    );
    close(ease_swim_roll(0.0, forward, 0.1, 1.0, false), clamped(1.0));
}

#[test]
fn a_settled_hover_does_not_bank() {
    let fly = move_flags::FLYING;
    let dt = 1.0 / 60.0;
    // Turning in place from a level hover: the swim matrix is not run (`0x71fd80`).
    assert_eq!(ease_swim_roll(0.0, fly, 0.1, dt, false), 0.0);
    assert_eq!(ease_swim_roll(0.0, fly, -1.0, dt, false), 0.0);
    // While the pitch is still easing level it runs, and the turn banks.
    assert!(ease_swim_roll(0.0, fly, 0.1, dt, true) < 0.0);
    // A bank that has reached its target is settled: the next frame zeroes it (`0x715810`).
    let target = 0.05 / dt * -0.15;
    assert_eq!(ease_swim_roll(target + 0.005, fly, 0.05, dt, false), 0.0);
    assert_ne!(ease_swim_roll(target + 0.005, fly, 0.05, dt, true), 0.0);
    // Forward held, the same converged bank stays.
    let forward = fly | move_flags::FORWARD;
    assert_ne!(
        ease_swim_roll(target + 0.005, forward, 0.05, dt, false),
        0.0
    );
}

#[test]
fn a_left_turn_banks_the_left_side_down() {
    // +yaw is a left turn, its roll is negative, and left is −X here.
    let roll = ease_swim_roll(
        0.0,
        move_flags::FLYING | move_flags::FORWARD,
        0.1,
        1.0 / 60.0,
        false,
    );
    assert!(roll < 0.0);
    let q = smoothed_swim_rotation(0.0, 0.0, roll);
    assert!((q * Vec3::NEG_X).y < 0.0, "left side dips");
    assert!((q * Vec3::X).y > 0.0, "right side rises");
    // Pitch keeps its sign: nose (−Z) up for a positive pitch.
    assert!((smoothed_swim_rotation(0.0, 0.3, 0.0) * Vec3::NEG_Z).y > 0.0);
}

#[test]
fn base_arm_head_force_is_the_combat_carveout() {
    // The re-zero gate: a relaxed arm rolls (-1)…
    assert!(!arm_forces_head(false, false, 0), "Stand → Stand re-arm");
    assert!(
        !arm_forces_head(false, false, 11),
        "Shuffle → Stand re-arm — the fidget trigger"
    );
    assert!(
        !arm_forces_head(false, false, 60),
        "an emote falling back to Stand"
    );
    // …and engagement, a cast hold, or an outgoing combat, cast or ready id forces the head.
    assert!(arm_forces_head(true, false, 0), "auto-attack target set");
    assert!(arm_forces_head(false, true, 0), "cast/channel hold");
    assert!(arm_forces_head(false, false, 17), "outgoing Attack1H");
    assert!(arm_forces_head(false, false, 26), "outgoing Ready1H");
    assert!(
        arm_forces_head(false, false, 53),
        "outgoing SpellCastDirected"
    );
    // The rest of the client's sets (`0x71dc70`, `0x71dd30`): a precast, the general casts, a
    // dodge, a special attack, an offhand swing and a kick.
    for id in [2, 32, 33, 51, 52, 30, 57, 87, 95] {
        assert!(arm_forces_head(false, false, id), "outgoing {id}");
    }
}

#[test]
fn wound_id_by_severity_then_engagement() {
    // A crit outranks engagement, which picks 9 over 8 (`0x736640`).
    assert_eq!(wound_anim(0x2 | 0x200, false), 10);
    assert_eq!(wound_anim(0x2 | 0x200, true), 10);
    assert_eq!(wound_anim(0x2, true), 9);
    assert_eq!(wound_anim(0x2, false), 8);
}

#[test]
fn wound_route_full_body_on_ready_stance_or_stationary_standwound() {
    use move_flags::*;
    // Any id over a ready stance (25-29), whatever the move flags: the client tests bone 0's
    // armed record alone.
    assert!(wound_full_body(9, 26, false));
    assert!(wound_full_body(10, 29, false));
    // Stand on bone 0 takes any wound whole too (`0x7366d6`).
    assert!(wound_full_body(9, 0, false));
    assert!(wound_full_body(10, 0, false));
    // Masked otherwise: mid-swing (the base is the swing), or over a gait.
    assert!(!wound_full_body(9, 17, true));
    assert!(!wound_full_body(9, 5, false));
    // StandWound asks the unit's stance over any other base.
    assert!(wound_full_body(8, 41, true));
    assert!(!wound_full_body(8, 41, false));
    let stands = |flags, stand_state, mounted| {
        let state = MovementState {
            flags,
            stand_state,
            ..Default::default()
        };
        wound_stands(&state, mounted)
    };
    // The client's mask has no turn bits, so turning in place still routes full-body.
    assert!(stands(MoveFlags::empty(), 0, false));
    assert!(stands(LEFT, 0, false));
    for flag in [
        FORWARD, FALLING, SWIMMING, FLYING, ASCENDING, DESCENDING, HOVER,
    ] {
        assert!(!stands(flag, 0, false), "{flag:?}");
    }
    // Sitting on the ground or in a chair; sleeping and kneeling are not that test's.
    for (stand_state, want) in [(1, false), (3, true), (4, false), (6, false), (8, true)] {
        assert_eq!(stands(MoveFlags::empty(), stand_state, false), want);
    }
    // Mounted masks StandWound (`0x73673f`): a flinch never replaces the seat.
    assert!(!stands(MoveFlags::empty(), 0, true));
}

#[test]
fn defense_anim_matches_the_byte_lut() {
    // The LUT: dagger parries 1H (unlike its swing), fist unarmed (unlike its Ready), ranged
    // bails; dodge, deflect and block are fixed.
    let drawn = |state, main| defense_anim(state, main, None, true);
    assert_eq!(drawn(2, None), Some(30)); // dodge needs no weapon
    assert_eq!(drawn(8, Some((2, 7))), Some(30)); // deflect → Dodge too
    assert_eq!(drawn(5, None), Some(24)); // block → ShieldBlock
    assert_eq!(drawn(3, Some((2, 7))), Some(21)); // sword 1H
    assert_eq!(drawn(3, Some((2, 0xf))), Some(21)); // dagger → Parry1H
    assert_eq!(drawn(3, Some((2, 0x14))), Some(21)); // fishing pole
    assert_eq!(drawn(3, Some((2, 8))), Some(22)); // sword 2H
    assert_eq!(drawn(3, Some((2, 0xa))), Some(23)); // staff → Parry2HL
    assert_eq!(drawn(3, Some((2, 0xd))), Some(20)); // fist → ParryUnarmed
    assert_eq!(drawn(3, Some((2, 2))), None); // bow: the client bails
    assert_eq!(drawn(1, Some((2, 7))), None); // a landed hit defends nothing
    assert_eq!(drawn(0, Some((2, 7))), None); // a miss defends nothing

    // No weapon in the main hand, or a stowed one, parries unarmed (`0x73b106`).
    assert_eq!(drawn(3, Some((15, 0))), Some(20));
    assert_eq!(drawn(3, None), Some(20));
    assert_eq!(defense_anim(3, Some((2, 8)), None, false), Some(20));
    // Anything in the off hand turns a two-hander's parry into Parry1H (`0x73b0c3`).
    assert_eq!(defense_anim(3, Some((2, 8)), Some((2, 8)), true), Some(21));
    assert_eq!(
        defense_anim(3, Some((2, 0xa)), Some((4, 0)), true),
        Some(23)
    );
}

#[test]
fn swing_ids_cover_both_hands() {
    for id in [16, 17, 18, 19, 85, 87, 88, 117] {
        assert!(is_swing_id(id));
    }
    assert!(!is_swing_id(20)); // the defense clips are not swings
    assert!(!is_swing_id(30));
}

/// A flyer takes every swim arm (`0x717050`, `0x71e340`): the stroke moving, the swim idle still,
/// and no ground shuffle; a flying mount keeps its flight cycles in those slots.
#[test]
fn a_flyer_strokes_and_idles_as_a_swimmer() {
    let flyer = MovementState {
        flags: move_flags::FLYING | move_flags::FORWARD,
        ..moving_forward(14.0)
    };
    assert_eq!(gait_candidates(&flyer, 2.5, None, None), &[42, 41, 0]);
    let hovering = MovementState {
        flags: move_flags::FLYING,
        speed: 0.0,
        ..flyer
    };
    assert!(matches!(
        base_candidates(&hovering, 2.5, None, None, None),
        BaseCands::Fixed(&[41, 0])
    ));
    let turning = MovementState {
        flags: move_flags::FLYING | move_flags::LEFT,
        ..hovering
    };
    assert!(matches!(
        base_candidates(&turning, 2.5, None, None, None),
        BaseCands::Fixed(&[41, 0])
    ));
}

/// A kept flying word idles as a swimmer (`0x71e340`) and strokes as one on a path (`0x717050`).
#[test]
fn a_kept_flying_word_idles_and_strokes_as_a_swimmer() {
    use crate::net::UnitMoveModes;
    let kept = UnitMoveModes(move_flags::FLYING | move_flags::CAN_FLY);
    let still = unify(None, None, None, None, false, Some(&kept));
    assert!(matches!(
        base_candidates(&still, 2.5, None, None, None),
        BaseCands::Fixed(&[41, 0])
    ));
    let grounded = unify(
        None,
        None,
        None,
        None,
        false,
        Some(&UnitMoveModes(move_flags::CAN_FLY)),
    );
    assert!(matches!(
        base_candidates(&grounded, 2.5, None, None, None),
        BaseCands::Fixed(&[0])
    ));
    let path = crate::net::Spline {
        deck: None,
        arc: None,
        facing_fixed: false,
        fall_from: None,
        points: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]],
        start: std::time::Instant::now(),
        duration: std::time::Duration::from_secs(10),
        id: 1,
        grounded: false,
        catmull_rom: false,
        end_facing: benilla_protocol::MonsterMoveFacing::None,
        cycle: None,
        backward: false,
    };
    let travelling = unify(None, None, Some(&path), None, false, Some(&kept));
    assert_eq!(gait_candidates(&travelling, 2.5, None, None), &[42, 41, 0]);
}

#[test]
fn a_flying_spline_is_fly_before_backward_and_speed() {
    // The fly branch sits between swim and backward, so a 32 yd/s taxi plays Fly 135, never Sprint
    // 143 or WalkBackwards.
    let fly = MovementState {
        flying: true,
        ..moving_forward(32.0)
    };
    assert_eq!(gait_candidates(&fly, 2.5, None, None), &[135, 0]);
    let fly_back = MovementState {
        flags: move_flags::BACKWARD,
        ..fly
    };
    assert_eq!(gait_candidates(&fly_back, 2.5, None, None), &[135, 0]);
    // A grounded spline ride (Charge) keeps the speed cascade.
    assert_eq!(
        gait_candidates(&moving_forward(32.0), 2.5, None, None)[0],
        143
    );
}

/// A walk no body runs (a deck path) reads BACKWARD on a backward path (`0x98c770`), which picks
/// WalkBackwards (`0x717050`).
#[test]
fn a_backward_walk_picks_walk_backwards() {
    let walk = crate::net::Spline {
        deck: None,
        arc: None,
        facing_fixed: false,
        fall_from: None,
        points: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]],
        start: std::time::Instant::now(),
        duration: std::time::Duration::from_secs(4),
        id: 1,
        grounded: true,
        catmull_rom: false,
        end_facing: benilla_protocol::MonsterMoveFacing::None,
        cycle: None,
        backward: true,
    };
    let v = unify(None, None, Some(&walk), None, false, None);
    assert_eq!(v.flags & move_flags::DIRECTIONS, move_flags::BACKWARD);
    assert_eq!(gait_candidates(&v, 2.5, None, None).first(), Some(&13));
}

#[test]
fn unify_stamps_flying_from_the_live_spline_on_every_leg() {
    use std::time::{Duration, Instant};
    let spline = |grounded| crate::net::Spline {
        deck: None,
        arc: None,
        facing_fixed: false,
        fall_from: None,
        points: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]],
        start: Instant::now(),
        duration: Duration::from_secs(10),
        id: 1,
        grounded,
        catmull_rom: !grounded,
        end_facing: benilla_protocol::MonsterMoveFacing::None,
        cycle: None,
        backward: false,
    };
    // Self leg: the live spline says flying, not the stored state, as the client reads the
    // spline flags at select time.
    let m = moving_forward(32.0);
    assert!(unify(Some(&m), None, Some(&spline(false)), None, false, None).flying);
    assert!(!unify(Some(&m), None, Some(&spline(true)), None, false, None).flying);
    assert!(!unify(Some(&m), None, None, None, false, None).flying);
    // Spline leg (a remote taxi): flying, FORWARD and a speed.
    let v = unify(None, None, Some(&spline(false)), None, false, None);
    assert!(v.flying && v.flags.intersects(move_flags::FORWARD) && v.speed > 0.0);
}

/// A server-moved body walks at its block's capped speed, not the packet's duration, and a
/// backward path reads BACKWARD, which picks WalkBackwards (`0x987570`, `0x98c770`, `0x717050`).
#[test]
fn unify_takes_a_bodys_path_speed_and_backward_bit() {
    use std::time::{Duration, Instant};
    let walk = crate::net::Spline {
        deck: None,
        arc: None,
        facing_fixed: false,
        fall_from: None,
        points: vec![[0.0, 0.0, 0.0], [42.0, 0.0, 0.0]],
        start: Instant::now(),
        duration: Duration::from_secs(1),
        id: 1,
        grounded: true,
        catmull_rom: false,
        end_facing: benilla_protocol::MonsterMoveFacing::None,
        cycle: None,
        backward: false,
    };
    let capped = crate::net::PathGait {
        speed: 28.0,
        ..Default::default()
    };
    let v = unify(None, None, Some(&walk), Some(capped), false, None);
    assert_eq!(v.speed, 28.0, "the cap, not the server's 42 yd/s");
    assert_eq!(v.flags & move_flags::DIRECTIONS, move_flags::FORWARD);
    let back = crate::net::PathGait {
        speed: 2.5,
        backward: true,
        ..Default::default()
    };
    let v = unify(None, None, Some(&walk), Some(back), false, None);
    assert_eq!(v.flags & move_flags::DIRECTIONS, move_flags::BACKWARD);
    assert_eq!(gait_candidates(&v, 2.5, None, None).first(), Some(&13));
    // No walk, no move: the body's gait alone does not move the anim.
    let v = unify(None, None, None, Some(back), false, None);
    assert!(v.flags.is_empty());
}

/// A parabolic spline in flight falls: a knockback (fixed facing) in Fall, a jump launching up;
/// the finished arc is stopped, so the landing pick is JumpEnd.
#[test]
fn unify_reads_a_flying_arc_as_falling_and_its_end_as_stopped() {
    use std::time::{Duration, Instant};
    let delayed = |frac: f32, facing_fixed, effect_start_ms| crate::net::Spline {
        deck: None,
        arc: Some(benilla_protocol::SplineArc {
            vertical_acceleration: 16.0,
            effect_start_ms,
        }),
        facing_fixed,
        fall_from: None,
        points: vec![[0.0, 0.0, 0.0], [-8.0, 0.0, 0.0]],
        start: Instant::now() - Duration::from_secs_f32(frac),
        duration: Duration::from_secs(1),
        id: 1,
        grounded: true,
        catmull_rom: false,
        end_facing: benilla_protocol::MonsterMoveFacing::None,
        cycle: None,
        backward: false,
    };
    let arc = |frac, facing_fixed| delayed(frac, facing_fixed, 0);
    let v = unify(None, None, Some(&arc(0.1, true)), None, false, None);
    assert_eq!(v.flags, move_flags::FALLING);
    assert_eq!(v.fall, Some(FallStart::Knockback(1)));
    assert_eq!(current_special(&v), Some(Special::Fall));
    // Past a delay the jump event starts it, its facing fixed or not (`0x6e9cbb`-`0x6e9cfb`).
    let v = unify(
        None,
        None,
        Some(&delayed(0.2, true, 100)),
        None,
        false,
        None,
    );
    assert_eq!(v.fall, Some(FallStart::Jump(1)));
    assert_eq!(current_special(&v), Some(Special::Jump));
    let v = unify(None, None, Some(&arc(0.1, false)), None, false, None);
    assert_eq!(v.flags, move_flags::FALLING);
    assert!(v.vertical_speed > 0.0);
    assert_eq!(current_special(&v), Some(Special::Jump));
    let v = unify(None, None, Some(&arc(1.5, true)), None, false, None);
    assert!(v.flags.is_empty());
    assert_eq!(lands(v.flags), Some(39));
}

/// A body's own path says whether it is in the air (`0x723385`, `0x72338d`-`0x7233a6`), whatever the
/// walk's clock: past the arc's end on a path still live, and not before its effect starts.
#[test]
fn a_bodys_path_says_when_its_arc_or_fall_is_over() {
    use std::time::{Duration, Instant};
    for (arc, frac) in [(true, 0.1), (true, 1.5), (false, 0.1), (false, 3.0)] {
        let spline = crate::net::Spline {
            deck: None,
            arc: arc.then_some(benilla_protocol::SplineArc {
                vertical_acceleration: 16.0,
                effect_start_ms: 0,
            }),
            facing_fixed: false,
            fall_from: (!arc).then_some(1.0),
            points: vec![[0.0, 0.0, 1.0], [-8.0, 0.0, 0.0]],
            start: Instant::now() - Duration::from_secs_f32(frac),
            duration: Duration::from_secs(1),
            id: 1,
            grounded: true,
            catmull_rom: false,
            end_facing: benilla_protocol::MonsterMoveFacing::None,
            cycle: None,
            backward: false,
        };
        for up in [true, false] {
            let path = crate::net::PathGait {
                speed: 8.0,
                falls: up && !arc,
                arcs: up && arc,
                ..Default::default()
            };
            let v = unify(None, None, Some(&spline), Some(path), false, None);
            let what = format!("arc {arc} at {frac}, up {up}");
            assert_eq!(v.flags.intersects(move_flags::FALLING), up, "{what}");
            assert_eq!(v.air.is_some_and(|a| a.falls), up, "{what}");
            let walks = arc && !up;
            assert_eq!(v.flags.intersects(move_flags::FORWARD), walks, "{what}");
        }
    }
}

/// A falling path (a corpse's drop) reads FALLING with a falling speed until it lands, a flying
/// word cleared; landed it stands still, not walking the rest of the path. The death pose pick
/// reads the drop as a fall.
#[test]
fn unify_reads_a_falling_path_as_falling_until_it_lands() {
    use std::time::{Duration, Instant};
    let fall = |secs: f32| crate::net::Spline {
        deck: None,
        arc: None,
        facing_fixed: false,
        fall_from: Some(20.0),
        points: vec![[0.0, 0.0, 20.0], [0.0, 0.0, 0.0]],
        start: Instant::now() - Duration::from_secs_f32(secs),
        duration: Duration::from_secs(2),
        id: 1,
        grounded: true,
        catmull_rom: false,
        end_facing: benilla_protocol::MonsterMoveFacing::None,
        cycle: None,
        backward: false,
    };
    let word = crate::net::UnitMoveModes(move_flags::FLYING | move_flags::WALKING);
    let v = unify(None, None, Some(&fall(0.5)), None, false, Some(&word));
    assert_eq!(v.flags, move_flags::FALLING | move_flags::WALKING);
    assert!(v.vertical_speed < -9.0, "{}", v.vertical_speed);
    assert_eq!(
        choose_death_pose(v.flags, None, true, None),
        Some(DEATH_START)
    );
    // 1.5 s in it has fallen 21.7 yd: on the floor, still and no longer falling.
    let v = unify(None, None, Some(&fall(1.5)), None, false, None);
    assert!(v.flags.is_empty());
    assert_eq!(v.vertical_speed, 0.0);
    assert_eq!(choose_death_pose(v.flags, None, true, None), Some(472));
}

/// The play seam's Special remap from the held hands (`0x73870a`).
#[test]
fn special_attacks_follow_the_held_weapon() {
    let sword_1h = Some((2, 7));
    let sword_2h = Some((2, 8));
    let shield = Some((4, 6));
    assert_eq!(
        special_anim(57, sword_2h, None),
        58,
        "Heroic Strike with a 2H"
    );
    assert_eq!(special_anim(58, sword_1h, None), 57, "Slam with a 1H");
    assert_eq!(special_anim(58, sword_1h, shield), 57);
    assert_eq!(special_anim(57, sword_2h, sword_2h), 57, "Titan's Grip");
    assert_eq!(special_anim(58, None, None), 118);
    assert_eq!(special_anim(57, None, shield), 57);
    assert_eq!(special_anim(58, Some((2, 20)), None), 58, "fishing pole");
    assert_eq!(special_anim(57, Some((2, 0x10)), None), 57, "thrown");
    assert_eq!(special_anim(16, None, None), 16, "only 57 and 58 remap");
}

/// Server-granted modes are bits of the movement block's `+0x44` word the selector tests, and the
/// reference re-selects when a grant lands. Our own mover is exempt: its modes are the ack'd
/// family's, already in its `MovementState`.
#[test]
fn the_granted_modes_fold_into_the_flags_word_on_every_leg_but_our_own() {
    use crate::net::UnitMoveModes;
    use std::time::{Duration, Instant};

    let rooted = UnitMoveModes(move_flags::ROOT);
    let walking = UnitMoveModes(move_flags::WALKING);

    // Creature leg: a standing NPC the server rooted.
    let v = unify(None, None, None, None, false, Some(&rooted));
    assert_eq!(v.flags & move_flags::ROOT, move_flags::ROOT);

    // Creature leg on a path: the granted bit rides alongside the spline's own FORWARD.
    let spline = crate::net::Spline {
        deck: None,
        arc: None,
        facing_fixed: false,
        fall_from: None,
        points: vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]],
        start: Instant::now(),
        duration: Duration::from_secs(10),
        id: 1,
        grounded: true,
        catmull_rom: false,
        end_facing: benilla_protocol::MonsterMoveFacing::None,
        cycle: None,
        backward: false,
    };
    let v = unify(None, None, Some(&spline), None, false, Some(&walking));
    assert_eq!(
        v.flags,
        move_flags::WALKING | move_flags::FORWARD,
        "the walk grant does not displace the spline's own travel bit"
    );

    // Remote leg: OR'd onto the pose's flags.
    let rm = crate::net::RemoteMotion {
        wow_pos: [0.0; 3],
        pending: std::collections::VecDeque::new(),
        orientation: 0.0,
        flags: move_flags::FORWARD,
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
    };
    let v = unify(None, Some(&rm), None, None, false, Some(&walking));
    assert_eq!(v.flags, move_flags::FORWARD | move_flags::WALKING);

    // Self leg: untouched.
    let m = moving_forward(32.0);
    assert_eq!(
        unify(Some(&m), None, None, None, false, Some(&rooted)).flags,
        m.flags,
        "our own mover's modes are the ack'd family's; this word is the controller's"
    );
}

/// The creep precedes the whole speed tail: a stealthed mover plays 119 at any speed.
#[test]
fn the_prowl_creeps_at_every_speed() {
    for speed in [0.5, 3.0, 7.0, 32.0] {
        let plain = moving_forward(speed);
        let creeping = MovementState {
            stealthed: true,
            ..plain
        };
        assert_eq!(
            gait_candidates(&creeping, 2.5, None, None)[0],
            STEALTH_WALK,
            "stealthed at {speed} yd/s must creep",
        );
        assert_ne!(
            gait_candidates(&plain, 2.5, None, None)[0],
            STEALTH_WALK,
            "unstealthed at {speed} yd/s must fall through to the speed tail",
        );
    }
    // Walk is row 119's `AnimationData` fallback.
    let creeping = MovementState {
        stealthed: true,
        ..moving_forward(7.0)
    };
    assert_eq!(
        gait_candidates(&creeping, 2.5, None, None),
        &[STEALTH_WALK, 4, 0],
    );
}

/// Swim, fly and backward precede the stealth branch in the cascade, so each wins while stealthed.
#[test]
fn swim_fly_and_backpedal_all_outrank_the_prowl() {
    let stealthed = |flags: MoveFlags, flying: bool| MovementState {
        speed: 5.0,
        flags,
        stealthed: true,
        flying,
        ..Default::default()
    };
    let pick = |s: MovementState| gait_candidates(&s, 2.5, None, None)[0];
    let swim = move_flags::SWIMMING;
    assert_eq!(
        pick(stealthed(swim | move_flags::FORWARD, false)),
        42,
        "a stealthed swimmer strokes",
    );
    assert_eq!(pick(stealthed(swim, false)), 41, "and treads water at rest");
    assert_eq!(
        pick(stealthed(move_flags::FORWARD, true)),
        135,
        "a stealthed flying ride still flies",
    );
    assert_eq!(
        pick(stealthed(move_flags::BACKWARD, false)),
        13,
        "backward is tested BEFORE stealth",
    );
}

/// The prowl idle is the chain's last resolver: every other idle outranks it, and the state-emote
/// idle may still fill its slot.
#[test]
fn the_prowl_idle_is_the_lowest_priority_stand() {
    let idle = MovementState {
        stealthed: true,
        ..Default::default()
    };
    assert_eq!(
        gait_candidates(&idle, 2.5, None, None),
        &[STEALTH_STAND, STAND],
    );
    assert_eq!(
        base_candidates(&idle, 2.5, None, None, Some(234)).as_slice(),
        &[234, STAND],
        "a set state outranks it",
    );
    let chair = MovementState {
        stand_state: 4,
        ..idle
    };
    assert_eq!(gait_candidates(&chair, 2.5, None, None), &[102, 0]);
    let turning = MovementState {
        flags: move_flags::LEFT,
        ..idle
    };
    assert_eq!(gait_candidates(&turning, 2.5, None, None), &[11, 0]);
    assert_eq!(
        gait_candidates(&idle, 2.5, Some(26), None),
        &[26, 25, 0],
        "an engaged Ready idle outranks the crouch",
    );
}

/// The creep and StealthRun (223) are in the rate-scaled set (`0x714e80`).
#[test]
fn the_prowl_creep_is_rate_scaled() {
    for id in [STEALTH_WALK, 223] {
        assert_eq!(playback_rate(&clip(id, 2.5), Some(5.0), 1.0), 2.0, "{id}");
        assert!(is_locomotion(id), "{id}");
    }
    assert_eq!(playback_rate(&clip(STAND, 2.5), Some(5.0), 1.0), 1.0);
}

/// `0x71e340`'s last legs: a body with gravity off, on a flying path or with `MOVEFLAG_HOVER`
/// idles in Hover (193); the swim idle and the prowl idle outrank it.
#[test]
fn a_hovering_body_idles_in_hover() {
    // Engaged, the weapon's stance keeps its clip and ReadyUnarmed becomes Hover (`0x71df30`).
    let engaged = |ready| {
        let body = MovementState {
            flags: move_flags::HOVER,
            ..Default::default()
        };
        gait_candidates(&body, 2.5, Some(ready), None)
    };
    assert_eq!(engaged(25), [HOVER, STAND]);
    assert_eq!(engaged(26), [26, HOVER, STAND]);
    let st = |flags, flying, stealthed| MovementState {
        flags,
        flying,
        stealthed,
        ..Default::default()
    };
    let idle = |s: MovementState| {
        base_candidates(&s, 2.5, None, None, None)
            .as_slice()
            .to_vec()
    };
    assert_eq!(
        idle(st(move_flags::DISABLE_GRAVITY, false, false)),
        [HOVER, STAND]
    );
    assert_eq!(idle(st(move_flags::HOVER, false, false)), [HOVER, STAND]);
    // A flying path (`0x2000`) holds the body off the ground whatever its flags (`0x71c6eb`), and
    // plays Fly only with a move set (`0x71705d`).
    assert_eq!(idle(st(MoveFlags::empty(), true, false)), [HOVER, STAND]);
    assert_eq!(idle(st(move_flags::FORWARD, true, false)), [135, 0]);
    assert_eq!(
        idle(st(move_flags::HOVER, false, true)),
        [STEALTH_STAND, STAND]
    );
    assert_eq!(
        idle(st(move_flags::HOVER | move_flags::SWIMMING, false, false)),
        [41, 0]
    );
    assert_eq!(idle(st(MoveFlags::empty(), false, false)), [STAND]);
}

/// `0x71dcc0`: the cast and ranged-attack behaviors hold missiles; a fly-tier row counts by its
/// behavior, and an eat loop does not.
#[test]
fn special_idle_anims_are_the_cast_and_ranged_attack_behaviors() {
    let row = |behavior, tier| benilla_formats::AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior,
        tier,
    };
    let cat = benilla_formats::AnimDataCatalog::from_rows([
        (32, row(32, 0)),
        (61, row(61, 0)),
        (261, row(32, 3)),
    ]);
    assert!(is_special_idle_anim(32, Some(&cat)));
    assert!(
        is_special_idle_anim(261, Some(&cat)),
        "FlySpellCast is a SpellCast"
    );
    assert!(!is_special_idle_anim(61, Some(&cat)), "EmoteEat");
    for id in [2, 33, 46, 49, 53, 54, 107] {
        assert!(is_special_idle_anim(id, None), "{id}");
    }
    assert!(!is_special_idle_anim(0, None));
}

/// A held cast (`0x7382e5`) stows where its spell does and ends the reconcile either way, so
/// neither an attack target, a `& 0x20` clip nor the server byte draws past it; the clip's `& 4`
/// and a drawn ranged weapon are ahead of it.
#[test]
fn a_held_cast_is_asked_after_the_clip_stow_and_the_ranged_leg() {
    let (stows, leaves) = (Some(true), Some(false));
    // Attacking, on a flagless clip.
    assert_eq!(
        reconcile_sheath(1, 55, 0, true, true, 1, false, stows),
        Some(0)
    );
    assert_eq!(
        reconcile_sheath(1, 55, 0, true, true, 1, false, leaves),
        None
    );
    assert_eq!(
        reconcile_sheath(0, 55, 0, true, true, 0, false, stows),
        Some(0)
    );
    assert_eq!(
        reconcile_sheath(0, 55, 0, true, true, 0, false, leaves),
        None
    );
    // The clip's draw flag and a remote unit's byte are never reached.
    assert_eq!(
        reconcile_sheath(0, 133, 0x20, false, true, 0, false, leaves),
        None
    );
    assert_eq!(
        reconcile_sheath(0, 0, 0, false, false, 1, false, leaves),
        None
    );
    // The clip's own stow is ahead of it, the spell's bit or not.
    assert_eq!(
        reconcile_sheath(1, 51, 4, true, true, 1, false, leaves),
        Some(0)
    );
    // A drawn ranged weapon never asks the cast.
    assert_eq!(
        reconcile_sheath(2, 55, 0, true, true, 2, false, stows),
        None
    );
    assert_eq!(
        reconcile_sheath(2, 133, 0x20, true, true, 2, false, stows),
        Some(1)
    );
}

/// A play keeping the weapons out (kit flag `0x100`) skips the clip's `& 4` stow, and its `& 0x10`
/// stow unless ranged-drawn (`0x738180`); without it both stow.
#[test]
fn a_keep_weapons_play_skips_the_clip_stow() {
    assert_eq!(
        reconcile_sheath(
            1,
            42,
            kept_weapon_flags(4, 1, false),
            false,
            true,
            1,
            false,
            None
        ),
        Some(0)
    );
    assert_eq!(
        reconcile_sheath(
            1,
            42,
            kept_weapon_flags(4, 1, true),
            false,
            true,
            1,
            false,
            None
        ),
        None
    );
    assert_eq!(kept_weapon_flags(0x14, 1, true), 0);
    assert_eq!(
        kept_weapon_flags(0x14, 2, true),
        0x10,
        "ranged-drawn keeps the 0x10 stow"
    );
    assert_eq!(kept_weapon_flags(0x14, 1, false), 0x14);
}

fn dying(anim_id: u16, play: u8) -> super::super::KitAnim {
    super::super::KitAnim {
        anim_id,
        play: super::super::AnimPlayFlags(play),
    }
}

/// The death pick keeps only kit flag `0x4`'s play flag `0x2` (`0x724185`), from the first dying
/// kit carrying it; the swap's replay gathers every bit up to the first kit flagged `0x4` or `0x8`
/// and passes nothing without one (`0x73e7c6`).
#[test]
fn the_death_pick_and_the_swap_replay_read_different_kit_bits() {
    use super::super::AnimPlayFlags as P;
    let kits = [
        dying(6, P::NO_SPECIAL),
        dying(132, P::NO_TIER | P::KEEP_WEAPONS),
        dying(1, P::RAW),
    ];
    assert_eq!(raw_death_kit(&kits), Some(1));
    assert_eq!(
        replay_flags(&kits).0,
        P::NO_SPECIAL | P::NO_TIER | P::KEEP_WEAPONS,
        "gathered up to the 0x8 kit, the raw one after it unread"
    );
    assert_eq!(raw_death_kit(&kits[..2]), None);
    assert_eq!(replay_flags(&kits[..1]).0, 0, "no 0x4 or 0x8: nothing");
    assert_eq!(replay_flags(&[]).0, 0);
}

/// Past the raw kit the pick lies the unit in DeathStart in a fall or DeathEndHold on a model with
/// DeathStart; else Dead, Drowned when swimming, unless a far fall or a dying anim plays
/// (`0x724128`-`0x7241e5`).
#[test]
fn the_dead_pose_follows_the_model_and_the_movement() {
    use benilla_formats::{AnimDataCatalog, AnimEntry};
    let row = |behavior| AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior,
        tier: 0,
    };
    let cat = AnimDataCatalog::from_rows([(1, row(1)), (6, row(6)), (131, row(131))]);
    let cat = Some(&cat);
    let fall = move_flags::FALLING;
    let far = fall | move_flags::FALLING_FAR;
    assert_eq!(choose_death_pose(fall, None, true, cat), Some(DEATH_START));
    assert_eq!(
        choose_death_pose(MoveFlags::empty(), Some(1), true, cat),
        Some(472)
    );
    assert_eq!(
        choose_death_pose(MoveFlags::empty(), None, false, cat),
        Some(6)
    );
    assert_eq!(
        choose_death_pose(move_flags::SWIMMING, Some(6), false, cat),
        Some(132)
    );
    assert_eq!(choose_death_pose(far, None, false, cat), None, "a far fall");
    assert_eq!(choose_death_pose(fall, None, false, cat), Some(6));
    assert_eq!(
        choose_death_pose(MoveFlags::empty(), Some(131), false, cat),
        None,
        "Drown plays"
    );
    assert!(is_dead_or_dying(6, cat) && !is_dying(6, cat));
    assert!(is_dying(131, cat) && !is_dead_or_dying(0, cat));
}

/// A seated passenger whose seat has a ride lower anim swings on the torso only, even standing,
/// fighting and turning: the split test's first arm (`0x723e30`). The Utgarde Keep Proto-Drake
/// Rider (seat 1561, Mount 91) stood up in the saddle on every swing without it.
#[test]
fn a_seated_passengers_swing_stays_on_the_torso() {
    let seated = SplitState {
        seated_lower: true,
        ..default()
    };
    assert_eq!(route_oneshot(17, 17, &seated), Masked, "a standing swing");
    let fighting_turn = SplitState {
        flags: move_flags::LEFT,
        attacking: true,
        ..seated
    };
    assert_eq!(
        route_oneshot(17, 17, &fighting_turn),
        Masked,
        "over the turn clear"
    );
    assert_eq!(
        route_oneshot(17, 17, &SplitState::default()),
        FullBody,
        "unseated, the same swing is full body"
    );
}

/// A special attack, forced onto the base afoot, moves to a seated passenger's torso, whose base
/// holds the seat's lower anim (`0x738e47`); a death stays full body.
#[test]
fn a_seated_passengers_special_attack_moves_to_the_torso() {
    let seated = SplitState {
        seated_lower: true,
        ..default()
    };
    for special in [57, 58, 118] {
        assert_eq!(route_oneshot(special, special, &seated), Masked);
        assert_eq!(
            route_oneshot(special, special, &SplitState::default()),
            FullBody,
            "afoot, special {special} is full body"
        );
    }
    assert_eq!(route_oneshot(1, 1, &seated), FullBody, "a death");
}

/// Our own arc on a server's path reads as the jump or the knockback it began with, its word
/// without `FALLING` (`0x7233a1`).
#[test]
fn our_arc_on_a_path_takes_the_jump_or_the_fall() {
    let on = |fall, falls| {
        let own = MovementState {
            flags: move_flags::FORWARD,
            fall,
            air: Some(AirState {
                falls,
                gravity_off: false,
            }),
            ..Default::default()
        };
        current_special(&unify(Some(&own), None, None, None, false, None))
    };
    assert_eq!(on(Some(FallStart::Jump(1)), true), Some(Special::Jump));
    assert_eq!(on(Some(FallStart::Knockback(1)), true), Some(Special::Fall));
    assert_eq!(on(None, false), None);
}

/// The base's clip goes up over a live torso's (`0x738ff0`-`0x739017`) unless the play splits
/// (`0x723e30`): a jump over a melee or a Ready idle (`0x723fac`-`0x723fba`), a mover's precast
/// (`0x723fe0`); never a landing (`0x723ff0`) nor a fighter's or caster's turn (`0x724014`-`0x724046`).
#[test]
fn a_locomotion_play_splits_over_a_melee_jump_or_a_moving_precast() {
    use move_flags as f;
    let still = SplitState::default();
    let casts = SplitState {
        flags: f::FORWARD,
        cast_anim: true,
        ..still
    };
    let turns = SplitState {
        flags: f::FORWARD | f::LEFT,
        ..casts
    };
    let channels = SplitState {
        channeling: true,
        ..casts
    };
    let fights = SplitState {
        flags: f::LEFT,
        attacking: true,
        ..still
    };
    for (request, playing, state, want) in [
        (RUN, 17, still, false),
        (RUN, 54, casts, true),
        (RUN, 54, turns, false),
        (RUN, 54, channels, false),
        (37, 17, still, true),
        (37, 25, still, true),
        (37, 54, still, false),
        (37, 17, fights, false),
        (39, 17, still, false),
        (187, 17, casts, false),
    ] {
        assert_eq!(
            lift_splits(request, playing, &state),
            want,
            "{request} over {playing}"
        );
    }
}
