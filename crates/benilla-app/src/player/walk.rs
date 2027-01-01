//! The walk/run toggle: the `TOGGLERUN` binding, the reference's `ToggleRun`, latching
//! [`Player::walking`]. The flag word carries it as `MOVEFLAG_WALKING` `0x100`, the speed cascade
//! ([`benilla_session::net::current_speed`]) makes it `min(MOVE_WALK, MOVE_RUN)`, and the animation picks
//! Walk(4) over Run(5) on speed alone, `speed > 2 × walkSpeed`.
//!
//! `ToggleRun` queues its own move event (`0x6ecf10`), whose send is `SET_RUN_MODE` or
//! `SET_WALK_MODE` ([`super::mover_sync::toggle_run`]).

/// Whether the reference refuses this `ToggleRun` press. Its guard chain falls silently, with no
/// packet, flip or message, on:
///
/// - health ≤ 0 (`[descr+0x40]`), with no feign-death flag, hence `ObjectFields::unit_is_dead`; a
///   ghost (health 1) may toggle;
/// - a live spline, its flags' bit `0x4` clear (inferred to mark the spline done); ours is
///   [`Player::server_riding`] (taxi, charge, knockback);
/// - `MOVEMENTFLAGS & 0x1200`: `0x1000` is `MOVEFLAG_ROOT` (set by the root), and no 1.12 code sets
///   `0x200` (every wire route masks it out), so root is the whole test;
/// - stand state 7 (`UNIT_FIELD_BYTES_1` byte 0, `[descr+0x210]`), not tested here.
pub(super) fn toggle_refused(dead: bool, rooted: bool, on_spline: bool) -> bool {
    dead || rooted || on_spline
}

#[cfg(test)]
mod tests {
    use super::toggle_refused;

    #[test]
    fn the_guard_chain_refuses_exactly_the_three_states_it_names() {
        assert!(!toggle_refused(false, false, false), "standing: granted");
        assert!(toggle_refused(true, false, false), "a corpse cannot toggle");
        assert!(
            toggle_refused(false, true, false),
            "rooted: `0x1200`'s modelled half"
        );
        assert!(
            toggle_refused(false, false, true),
            "a live server spline (taxi, charge) refuses — the finalize latch is clear"
        );
    }
}
