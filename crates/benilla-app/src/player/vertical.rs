//! 3.3.5a's vertical channel past the input: an ascending swimmer near the surface jumps out
//! (`0x730d10`), and the jump key's core (`0x72eb80`). The channel's events are the mover sync's
//! ([`super::mover_sync`]).

/// The surface-hop band (yd, `[0xa12098]` = 1/3): an ascending swimmer whose depth over the feet
/// is at most the swim depth plus this jumps (`0x730e5c`-`0x730e7a`).
const SURFACE_HOP_BAND: f32 = 1.0 / 3.0;

/// The swim decision's hop (`0x730e52`-`0x730e7a`): an `ascending` mover with the depth over the
/// feet `depth` at most `0.75·h + 1/3` jumps (`0x72eb80`). The difference is taken on the 53-bit
/// x87 from the unrounded line, and a NaN depth does not hop (`0x730e5c`-`0x730e6a`).
pub(super) fn surface_hop(ascending: bool, depth: f32, h: f32) -> bool {
    ascending && f64::from(depth) - super::swim::swim_enter_depth(h) <= f64::from(SURFACE_HOP_BAND)
}

/// What the jump-key core (`0x72eb80`) does with a press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum JumpPress {
    /// Queue the jump.
    Jump,
    /// The mounted flourish and `CMSG_MOUNTSPECIAL_ANIM`.
    Flourish,
    /// Nothing happens and nothing is sent.
    Eaten,
}

/// The core's inputs.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct JumpInputs {
    /// The rider's mount display, 0 for none or for a mount kept only for its passengers. The
    /// field reads 0 through a dismount's exit animation, where the reference keeps the old display
    /// under its dismount bit (`0x740487`) and jumps on that bit alike (`0x72ec3a`).
    pub mount_display: u32,
    /// The mount model's flag `0x400` (`0x72ec25`).
    pub mount_jumps_when_still: bool,
    /// `CAN_FLY` (`0x72ec4a`).
    pub can_fly: bool,
    /// A translate bit with gravity on (`0x72ec5c`, `0x72ec68`).
    pub moving: bool,
    /// A turn bit (`0x72ec71`).
    pub turning: bool,
    /// The liquid surface is over half the collision height above the feet (`0x718a20`).
    pub deep: bool,
}

/// What the core reads of the movement block (`[unit+0xd8]+0x44`): a translate bit with gravity on
/// (`0x72ec5c`, the gravity test `0x6e9ad0` at `0x72ec68`), and a turn bit (`0x72ec71`).
pub(super) fn block_moves(b: &benilla_movement::block::MoveBlock) -> (bool, bool) {
    use benilla_movement::flags as mf;
    (
        b.flags & mf::MOVING != 0 && !b.gravity_off(),
        b.flags & (mf::LEFT | mf::RIGHT) != 0,
    )
}

/// The core's arms, in its order: anything that can jump jumps, then a turn or deep water eats a
/// still rider's press, and only then the flourish.
pub(super) fn jump_press(i: JumpInputs) -> JumpPress {
    if i.mount_display == 0 || i.mount_jumps_when_still || i.can_fly || i.moving {
        JumpPress::Jump
    } else if i.turning || i.deep {
        JumpPress::Eaten
    } else {
        JumpPress::Flourish
    }
}

#[cfg(test)]
mod jump_press_tests {
    use super::{jump_press, JumpInputs, JumpPress};

    const RIDER: JumpInputs = JumpInputs {
        mount_display: 14,
        mount_jumps_when_still: false,
        can_fly: false,
        moving: false,
        turning: false,
        deep: false,
    };

    #[test]
    fn each_arm_of_the_jump_core() {
        let on = jump_press;
        assert_eq!(on(RIDER), JumpPress::Flourish);
        assert_eq!(
            on(JumpInputs {
                deep: true,
                ..RIDER
            }),
            JumpPress::Eaten
        );
        assert_eq!(
            on(JumpInputs {
                turning: true,
                ..RIDER
            }),
            JumpPress::Eaten
        );
        for jumps in [
            JumpInputs {
                mount_display: 0,
                deep: true,
                ..RIDER
            },
            JumpInputs {
                moving: true,
                deep: true,
                ..RIDER
            },
            JumpInputs {
                can_fly: true,
                deep: true,
                ..RIDER
            },
            JumpInputs {
                mount_jumps_when_still: true,
                deep: true,
                ..RIDER
            },
        ] {
            assert_eq!(on(jumps), JumpPress::Jump, "{jumps:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The jump core reads the block's own bits (`0x72ec5c`, `0x72ec71`): a translate bit counts
    /// only under gravity (`0x6e9ad0` at `0x72ec68`), a turn bit always.
    #[test]
    fn the_core_reads_the_blocks_translate_and_turn_bits() {
        use benilla_movement::flags as mf;
        let block = |flags| benilla_movement::block::MoveBlock {
            flags,
            ..Default::default()
        };
        assert_eq!(block_moves(&block(0)), (false, false));
        assert_eq!(block_moves(&block(mf::STRAFE_LEFT)), (true, false));
        assert_eq!(
            block_moves(&block(mf::FORWARD | mf::DISABLE_GRAVITY)),
            (false, false),
            "gravity off"
        );
        assert_eq!(block_moves(&block(mf::RIGHT)), (false, true));
    }

    /// The hop band: at most 1/3 yd under the swim depth, and only ascending.
    #[test]
    fn the_hop_waits_for_the_last_third_of_a_yard() {
        let h = 2.0;
        let rest = super::super::swim::swim_enter_depth(h) as f32;
        assert!(!surface_hop(false, rest, h), "not ascending");
        assert!(surface_hop(true, rest, h));
        assert!(surface_hop(true, rest + SURFACE_HOP_BAND - 0.001, h));
        assert!(!surface_hop(true, rest + SURFACE_HOP_BAND + 0.001, h));
    }

    /// The hop's band is measured from the unrounded line on the 53-bit x87 (`0x730e5c`): a human
    /// male at 1.85658323765 yd (0x3feda485) is 0.33333331347 over 1.52324992418, inside 1/3f
    /// (0.33333334327), where `depth - f32(line)` rounds to 0.33333337307, outside. NaN does not
    /// hop.
    #[test]
    fn the_hop_takes_its_band_from_the_unrounded_line() {
        let h = 2.031;
        assert!(
            surface_hop(true, f32::from_bits(0x3fed_a485), h),
            "inside the band"
        );
        assert!(
            !surface_hop(true, f32::from_bits(0x3fed_a486), h),
            "an ulp deeper"
        );
        assert!(!surface_hop(true, f32::NAN, h), "NaN");
    }
}
