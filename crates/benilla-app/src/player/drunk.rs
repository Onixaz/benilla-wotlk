//! Drunkenness, from the drunk byte (`PLAYER_BYTES_3` byte 1). For the active player while moving
//! (`flags & 0xf`), the reference adds a wobble each frame to the facing, 2π-wrapped, unless a
//! keyboard turn is held (`flags & 0x30`, not mouselook), and four times the wobble to the swim
//! pitch, clamped, while swimming (`0x200000`). Its amplitude and frequency both scale with the
//! fraction: ±0.75° a frame at full drunk. The binary computes on the x87 stack at 53-bit precision
//! and rounds to f32 only at its stores, as the port does in f64, with the binary's constants bit
//! for bit.

use bevy::prelude::*;

/// 0.01: the drunk byte's fraction scale.
const DRUNK_SCALE: f32 = f32::from_bits(0x3c23_d70a);
/// π/180: the phase's degrees-to-radians factor.
const DEG2RAD: f32 = f32::from_bits(0x3c8e_fa35);
/// The three harmonic frequencies.
const PULSE_F1: f32 = f32::from_bits(0x3dbe_76c9); // 0.093
const PULSE_F2: f32 = f32::from_bits(0x3e1d_b22d); // 0.154
const PULSE_F3: f32 = f32::from_bits(0x3e47_ae14); // 0.195
/// The mean's 1/3, 12 ULPs below the nearest f32 to 1/3.
const PULSE_MEAN: f32 = f32::from_bits(0x3eaa_aa9f);
/// π/240: the amplitude per unit of fraction.
const PULSE_AMP: f32 = f32::from_bits(0x3c56_7750);

/// The drunk fraction, `min(byte, 100) × 0.01`.
pub(super) fn fraction(byte: u8) -> f32 {
    let clamped = byte.min(100);
    (f64::from(clamped) * f64::from(DRUNK_SCALE)) as f32
}

/// The frame's wobble in radians for the time in ms and the drunk fraction (`0x6cf3d0`).
pub(super) fn wobble(now_ms: u32, fraction: f32) -> f32 {
    if fraction == 0.0 {
        return 0.0;
    }
    // `fild qword` of the zero-extended time: exact in f64.
    let p = f64::from(now_ms) * f64::from(DEG2RAD) * f64::from(fraction);
    // `fst [ebp-4]` rounds the phase to f32 for the second and third cosines only.
    let p_f32 = f64::from(p as f32);
    let c1 = (p * f64::from(PULSE_F1)).cos();
    let c2 = (p_f32 * f64::from(PULSE_F2)).cos();
    let c3 = (p_f32 * f64::from(PULSE_F3)).cos();
    let mean = ((c1 + c2) + c3) * f64::from(PULSE_MEAN);
    (mean * (f64::from(PULSE_AMP) * f64::from(fraction))) as f32
}

/// The pitch term's factor on the wobble, the constant read at `0x6dec47`.
const PITCH_FACTOR: f32 = 4.0;

/// The wobble's sets on our mover, queued in the world frame's idle as its facing and pitch events
/// (`0x72ea50`, `0x72ead0`, each onto the event queue `0x6ec090`), for the next movement idle's
/// update to run (`0x6ef860` at `0x6f0b58`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct WobbleSets {
    /// The facing set.
    pub(super) facing: Option<f32>,
    /// The pitch set.
    pub(super) pitch: Option<f32>,
}

/// What the wobble reads of the mover and the input control at the world frame's idle.
#[derive(Clone, Copy, Debug)]
pub(super) struct WobbleInput {
    /// The time in ms the idle hands its display update (`0x4f8752`-`0x4f875a`).
    pub(super) now_ms: u32,
    /// The drunk byte's fraction (`0x4f7290` at `0x6deb45`).
    pub(super) fraction: f32,
    /// A follow or a Click to Move walk is on (`0x721f90` at `0x6deb71`).
    pub(super) tracking: bool,
    /// The mover's flags word (`[+0xd8]+0x44`) and its second word (`+0x48`).
    pub(super) flags: u32,
    pub(super) flags2: u16,
    /// The input control lets the mover turn (`0x5fa0d0` at `0x6debc1`).
    pub(super) may_turn: bool,
    /// The camera may turn the player (`0x5fa6b0` at `0x6debe1`, `0x6dec26`).
    pub(super) camera_turns: bool,
    /// The mover's facing and pitch.
    pub(super) facing: f32,
    pub(super) pitch: f32,
    /// A vehicle seat's facing range, which a facing set clamps into (`0x6ee3a0`).
    pub(super) facing_range: Option<(f32, f32)>,
}

/// The world frame's idle's display update on our mover (`0x6deb30`, from `0x4f8730` at
/// `0x4f875a`): a tracking walk returns first (`0x6deb78`), else, drunk and moving
/// (`0x6debaf`) with the input control letting it turn (`0x6debc6`), the facing gains the wobble
/// unless a turn key turns the mover and the camera may not (`0x6debd4`-`0x6debe8`), and swimming,
/// flying or always pitching (`0x6dec10`-`0x6dec1d`) the pitch gains four times it, clamped to
/// ±π/2 (`0x6cf3a0`), unless a pitch key pitches and the camera may not (`0x6dec2f`).
pub(super) fn wobble_sets(i: WobbleInput) -> WobbleSets {
    use benilla_movement::flags as mf;
    let offset = if i.fraction > 0.0 {
        wobble(i.now_ms, i.fraction)
    } else {
        0.0
    };
    if i.tracking || i.fraction <= 0.0 || i.flags & 0xf == 0 || !i.may_turn {
        return WobbleSets::default();
    }
    let mut sets = WobbleSets::default();
    if i.flags & (mf::LEFT | mf::RIGHT) == 0 || i.camera_turns {
        let mut facing = i.facing + offset;
        if let Some(limit) = i
            .facing_range
            .and_then(|r| crate::units::vehicle::facing::clamp(facing, r))
        {
            facing -= crate::units::creature_anim::wrap_pi(facing - limit);
        }
        sets.facing = Some(facing);
    }
    let pitches =
        i.flags & (mf::SWIMMING | mf::FLYING) != 0 || i.flags2 & ALWAYS_ALLOW_PITCHING != 0;
    if pitches && (i.camera_turns || i.flags & (mf::PITCH_UP | mf::PITCH_DOWN) == 0) {
        let half_pi = std::f32::consts::FRAC_PI_2;
        sets.pitch = Some((i.pitch + offset * PITCH_FACTOR).clamp(-half_pi, half_pi));
    }
    sets
}

/// The second word's bit that keeps the pitch (`+0x48 & 0x20`, `0x6dec19`).
const ALWAYS_ALLOW_PITCHING: u16 = 0x20;

/// [`wobble_sets`] on our own mover in the world frame's idle, queued for the next movement idle;
/// a pitch set closes the loot window there and then (`0x72ead0` -> `0x523640` at `0x72eb53`).
pub(crate) fn wobble_mover(world: &mut World) {
    // The world frame's update reads the clock and hands it to the display update (`0x86ae20` at
    // `0x4f8752`, `0x6deb30` at `0x4f875a`).
    let now_ms = crate::runtime::async_clock::now(world);
    let Ok(pitched) = world.run_system_cached_with(queue_wobble, now_ms) else {
        return;
    };
    if pitched {
        crate::frames::loot::close_on_move_start_now(world);
    }
}

/// [`wobble_mover`]'s read and queue; whether it queued a pitch set.
fn queue_wobble(
    In(now_ms): In<u32>,
    mut player: ResMut<super::Player>,
    follow: Res<super::FollowState>,
    approach: Res<super::Approach>,
    rig: Res<super::CameraControl>,
    binds: Option<Res<crate::runtime::bindings::BindingsState>>,
    mode: Option<Res<crate::spell::auto_combat::CombatModeFlags>>,
    body: Query<&benilla_session::net::ObjectStore, With<benilla_session::net::Embodied>>,
    hold: crate::units::vehicle::MoverHold,
) -> bool {
    // The display update takes the active player (`0x4f8731`-`0x4f874e`): our own body.
    if !player.active || player.foreign_mover.is_some() {
        return false;
    }
    let Ok(store) = body.single() else {
        return false;
    };
    let s = &store.0;
    let mover = super::state::MoverInput {
        dead: s.unit_is_dead(),
        // The active player's far-sight bit (`0x5fa0ad`).
        view_is_out: super::state::view_is_out(
            true,
            mode.is_some_and(|m| m.0 & crate::spell::auto_combat::MODE_FAR_SIGHT != 0),
        ),
        vehicle: hold.gates(&player),
    };
    let stunned = s.unit_flags() & super::UNIT_FLAG_STUNNED != 0;
    // `0x5fa0d0`: the input control's precondition, a path without `0x400` (`0x5fa08e`) or a lost
    // control refusing it (`0x5fa060`).
    let may_turn =
        mover.may_turn(stunned) && !player.path_holds() && !player.control_lost && !player.reseat;
    let stand = player.committed_stand_state(s.unit_stand_state());
    // `0x5fa6b0`: the camera in its free look with the turn bit held (`0x5fa76b`), on a mover
    // that may turn and stands.
    let word = binds.map_or(0, |b| b.control_word());
    let turn_bit = rig.world_mouse.holds(super::LookButton::Right, word);
    let camera_turns = may_turn && stand == 0 && rig.look.is_some() && turn_bit;
    let block = &player.driven.block;
    let sets = wobble_sets(WobbleInput {
        now_ms,
        fraction: s.player_drunk_byte().map_or(0.0, fraction),
        tracking: follow.guid.is_some() || approach.active(),
        flags: block.flags,
        flags2: player.modes.flags2,
        may_turn,
        camera_turns,
        facing: player.face_yaw,
        pitch: player.mover_pitch,
        facing_range: rig.vehicle_facing,
    });
    // Each set is an event on the mover's queue at the clock the world frame's update read
    // (`0x6ec090`): the facing's first (`0x72ea50`), then the pitch's (`0x72ead0`). The camera
    // turns with the facing as the executor applies it.
    if let Some(facing) = sets.facing {
        player.queue_facing_turn(facing, now_ms);
    }
    if let Some(pitch) = sets.pitch {
        player.queue_pitch(pitch, now_ms);
    }
    sets.pitch.is_some()
}

// Deviation: no drunk field-of-view lane, because the reference's is invisible in play: its target
// `(179° − 90°)·fraction` (camera `+0x10c`) eases at `cameraFoVSmoothSpeed`, 0.5°/s, and restarts
// on every drunk-byte change, so it creeps under 1°. Not built: entering the world already drunk,
// the reference snaps the full fisheye.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fraction_scales_and_clamps() {
        assert_eq!(fraction(0), 0.0);
        assert_eq!(fraction(50), 0.5);
        assert_eq!(fraction(100), fraction(255));
        assert!((fraction(100) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn wobble_zero_when_sober() {
        assert_eq!(wobble(123_456, 0.0), 0.0);
    }

    #[test]
    fn wobble_phase_zero_is_full_amplitude() {
        // At 0 ms every cosine is 1, so the pulse is the amplitude times the fraction.
        let full = wobble(0, 1.0);
        assert!((full - PULSE_AMP).abs() < 1e-7, "got {full}");
        let half = wobble(0, 0.5);
        assert!((half - PULSE_AMP * 0.5).abs() < 1e-7, "got {half}");
    }

    #[test]
    fn wobble_stays_within_amplitude_and_oscillates() {
        // A minute at full drunk: never past the amplitude, and both signs visited.
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for ms in (0..60_000).step_by(16) {
            let w = wobble(ms, 1.0);
            assert!(w.abs() <= PULSE_AMP * 1.0001, "|{w}| > amp at {ms}ms");
            lo = lo.min(w);
            hi = hi.max(w);
        }
        assert!(
            hi > PULSE_AMP * 0.5 && lo < -PULSE_AMP * 0.5,
            "range [{lo}, {hi}]"
        );
    }

    /// Drunk and running forward, at phase 0 (full amplitude), free to turn.
    fn running() -> WobbleInput {
        WobbleInput {
            now_ms: 0,
            fraction: 1.0,
            tracking: false,
            flags: benilla_movement::flags::FORWARD,
            flags2: 0,
            may_turn: true,
            camera_turns: false,
            facing: 1.0,
            pitch: 0.0,
            facing_range: None,
        }
    }

    /// The facing gains the wobble while moving (`0x6dec05`); the turn it makes is the gain.
    #[test]
    fn a_moving_drunk_mover_gains_the_wobble_on_its_facing() {
        let w = wobble(0, 1.0);
        let sets = wobble_sets(running());
        assert_eq!(sets.facing, Some(1.0 + w));
        assert_eq!(sets.pitch, None, "on the ground no pitch set");
    }

    /// A tracking walk returns first (`0x6deb78`), a still mover or a sober one sets nothing
    /// (`0x6debaf`), nor one the input control will not turn (`0x6debc6`).
    #[test]
    fn tracking_still_sober_or_unturnable_sets_nothing() {
        for i in [
            WobbleInput {
                tracking: true,
                ..running()
            },
            WobbleInput {
                flags: 0,
                ..running()
            },
            WobbleInput {
                fraction: 0.0,
                ..running()
            },
            WobbleInput {
                may_turn: false,
                ..running()
            },
        ] {
            assert_eq!(wobble_sets(i), WobbleSets::default(), "{i:?}");
        }
    }

    /// A turn key turning the mover keeps the facing unless the camera may turn the player
    /// (`0x6debd4`-`0x6debe8`).
    #[test]
    fn a_turn_key_keeps_the_facing_unless_the_camera_turns() {
        let turning = WobbleInput {
            flags: benilla_movement::flags::FORWARD | benilla_movement::flags::LEFT,
            ..running()
        };
        assert_eq!(wobble_sets(turning).facing, None);
        let looking = WobbleInput {
            camera_turns: true,
            ..turning
        };
        assert!(wobble_sets(looking).facing.is_some());
    }

    /// Swimming the pitch gains four times the wobble (`0x6dec47`), clamped to ±π/2 (`0x6cf3a0`).
    #[test]
    fn a_swimming_mover_pitches_by_four_times_the_wobble_clamped() {
        let w = wobble(0, 1.0);
        let swimming = WobbleInput {
            flags: benilla_movement::flags::FORWARD | benilla_movement::flags::SWIMMING,
            ..running()
        };
        assert_eq!(wobble_sets(swimming).pitch, Some(w * PITCH_FACTOR));
        let steep = WobbleInput {
            pitch: 1.57,
            ..swimming
        };
        let p = wobble_sets(steep).pitch.expect("a pitch set");
        assert!(p.abs() <= std::f32::consts::FRAC_PI_2);
    }
}
