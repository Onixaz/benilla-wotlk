//! A monster move's anim tier (`SPLINEFLAG_ANIMATION`): the unit takes the move's tier once the
//! path passes its effect start, at once when that is 0 (`0x6e9780`, `0x6e9c30`). The change plays
//! ToFly (458) leaving the ground tier for hover or fly, ToGround (460) on the way back, each
//! resolved on the tier being left, so a drake lands on FlyToGround (463) (`0x73af00`). A landing
//! starts late enough that 463 ends on the path's end (`0x73c8e0`). The tier then holds until
//! `UNIT_FIELD_BYTES_1` byte 3 next changes, which writes it again (`0x7167c0`).

use std::time::{Duration, Instant};

use benilla_assets::ModelAnimations;
use bevy::prelude::*;

use benilla_session::net::ObjectStore;

use super::select::{FLY_TO_GROUND, TO_FLY, TO_GROUND};
use super::sheath::AnimData;
use super::{AnimPlayFlags, EmoteAnim, PlaySeq};

/// A spline flyer or hoverer whose path ends under liquid deeper than half its stand height: its
/// death play is Drown (`0x73afba`-`0x73b035`).
#[derive(Component, Clone, Copy, Debug, Default)]
#[component(storage = "SparseSet")]
pub(crate) struct SplineDrowns;

/// The tier a monster move set, over the descriptor's byte 3 while that byte holds `field`.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SplineTier {
    pub(crate) tier: u8,
    /// The descriptor's byte 3 when the move set the tier.
    pub(crate) field: u8,
}

impl SplineTier {
    /// The unit's anim tier: the move's while the descriptor's byte is the one it saw, else the
    /// byte, whose change the reference writes over the move's.
    pub(crate) fn effective(held: Option<&Self>, field: u8) -> u8 {
        match held {
            Some(s) if s.field == field => s.tier,
            _ => field,
        }
    }
}

/// A monster move's tier still owed: applied once its path passes `start_ms`.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingSplineTier {
    pub(crate) tier: u8,
    pub(crate) start_ms: u32,
    pub(crate) duration_ms: u32,
    pub(crate) since: Instant,
    /// The landing's late start is settled (it needs the model's 463).
    pub(crate) timed: bool,
}

impl PendingSplineTier {
    pub(crate) fn new(tier: u8, start_ms: u32, duration_ms: u32) -> Self {
        Self {
            tier,
            start_ms,
            duration_ms,
            since: Instant::now(),
            timed: false,
        }
    }
}

/// A landing (fly to ground or hover, hover to ground) starts so FlyToGround ends on the path's
/// end, when the path is longer than the clip and the wire's start (`0x73c8e0`). `clip_ms` is the
/// model's own 463, 0 where it has none.
pub(crate) fn landing_start(
    cur: u8,
    tier: u8,
    start_ms: u32,
    duration_ms: u32,
    clip_ms: u32,
) -> u32 {
    let landing = (cur == 3 && matches!(tier, 0 | 2)) || (cur == 2 && tier == 0);
    if landing && duration_ms > clip_ms.saturating_add(start_ms) {
        duration_ms - clip_ms
    } else {
        start_ms
    }
}

/// The model's FlyToGround clip in ms, 0 where it has none.
pub(crate) fn fly_to_ground_ms(anims: Option<&ModelAnimations>) -> u32 {
    anims
        .and_then(|a| a.find(FLY_TO_GROUND))
        .map_or(0, |c| (c.duration * 1000.0) as u32)
}

/// The one-shot a tier change plays, before any resolve (`0x73af00`).
pub(crate) fn transition(cur: u8, tier: u8) -> Option<u16> {
    match (cur, tier) {
        (0, 2 | 3) => Some(TO_FLY),
        (2 | 3, 0) => Some(TO_GROUND),
        _ => None,
    }
}

/// Whether the owed tier is due: at once for a zero start, else once the path's time passes it
/// (`0x6e9c30`, strictly past it), or at the path's end where the path is gone.
pub(crate) fn due(start_ms: u32, elapsed: Duration, on_path: bool, duration_ms: u32) -> bool {
    let ms = elapsed.as_millis();
    start_ms == 0 || ms > u128::from(start_ms) || (!on_path && ms >= u128::from(duration_ms))
}

/// Applies each unit's owed tier when it falls due, and drops a held tier whose descriptor byte has
/// since changed. Before the driver, so the one-shot and the tier land on the same pass.
#[allow(clippy::type_complexity)]
pub(super) fn apply_spline_tiers(
    mut commands: Commands,
    mut pending: Query<(
        Entity,
        &mut PendingSplineTier,
        Option<&SplineTier>,
        Option<&ObjectStore>,
        Option<&ModelAnimations>,
        Has<crate::net::Spline>,
    )>,
    held: Query<(Entity, &SplineTier, Option<&ObjectStore>), Without<PendingSplineTier>>,
    anim_data: Option<Res<AnimData>>,
    mut emotes: MessageWriter<EmoteAnim>,
    mut play_seq: ResMut<PlaySeq>,
) {
    let catalog = anim_data.as_deref().map(|d| &d.0);
    for (e, s, store) in &held {
        let field = store.map_or(0, |st| st.0.unit_anim_tier());
        if s.field != field {
            commands.entity(e).remove::<SplineTier>();
        }
    }
    for (e, mut p, held, store, anims, on_path) in &mut pending {
        let field = store.map_or(0, |st| st.0.unit_anim_tier());
        let cur = SplineTier::effective(held, field);
        if !p.timed {
            let clip_ms = fly_to_ground_ms(anims);
            p.start_ms = landing_start(cur, p.tier, p.start_ms, p.duration_ms, clip_ms);
            p.timed = true;
        }
        if !due(p.start_ms, p.since.elapsed(), on_path, p.duration_ms) {
            // Path cancelled early (e.g. root or teleport): drop the stale tier change.
            if !on_path {
                commands.entity(e).remove::<PendingSplineTier>();
            }
            continue;
        }
        if let Some(id) = transition(cur, p.tier) {
            // Resolved on the tier being left: the play precedes the tier write.
            let id = match (anims, catalog.filter(|_| cur != 0)) {
                (Some(a), Some(cat)) => a.resolve_tier(id, cur, cat),
                _ => id,
            };
            emotes.write(EmoteAnim {
                entity: e,
                anim_id: id,
                seq: play_seq.next(),
                via_player: false,
                play: AnimPlayFlags(AnimPlayFlags::NO_TIER),
            });
        }
        debug!("spline tier: {e} {cur} -> {} at {} ms", p.tier, p.start_ms);
        commands
            .entity(e)
            .remove::<PendingSplineTier>()
            .insert(SplineTier {
                tier: p.tier,
                field,
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_landing_starts_so_fly_to_ground_ends_on_the_path_end() {
        // Fly to ground over 2 s with a 0.8 s FlyToGround: the tier changes at 1.2 s.
        assert_eq!(landing_start(3, 0, 0, 2_000, 800), 1_200);
        // Fly to hover and hover to ground are landings too.
        assert_eq!(landing_start(3, 2, 0, 2_000, 800), 1_200);
        assert_eq!(landing_start(2, 0, 0, 2_000, 800), 1_200);
        // A path no longer than the clip and the start keeps the wire's start.
        assert_eq!(landing_start(3, 0, 0, 800, 800), 0);
        assert_eq!(landing_start(3, 0, 300, 1_000, 800), 300);
        // A takeoff keeps it.
        assert_eq!(landing_start(0, 2, 0, 2_000, 800), 0);
        // A model without 463 changes at the path's end.
        assert_eq!(landing_start(3, 0, 0, 2_000, 0), 2_000);
    }

    #[test]
    fn a_tier_change_plays_to_fly_or_to_ground() {
        assert_eq!(transition(0, 2), Some(TO_FLY));
        assert_eq!(transition(0, 3), Some(TO_FLY));
        assert_eq!(transition(3, 0), Some(TO_GROUND));
        assert_eq!(transition(2, 0), Some(TO_GROUND));
        assert_eq!(transition(2, 3), None);
        assert_eq!(transition(0, 0), None);
        assert_eq!(transition(0, 1), None);
    }

    #[test]
    fn the_tier_falls_due_at_once_or_past_its_start() {
        let ms = Duration::from_millis;
        assert!(due(0, ms(0), true, 2_000));
        assert!(!due(500, ms(500), true, 2_000));
        assert!(due(500, ms(501), true, 2_000));
        // A finished path owes it at its end.
        assert!(!due(2_000, ms(1_999), false, 2_000));
        assert!(due(2_000, ms(2_000), false, 2_000));
    }

    #[test]
    fn the_descriptor_byte_overrides_the_move_once_it_changes() {
        let held = SplineTier { tier: 2, field: 0 };
        assert_eq!(SplineTier::effective(Some(&held), 0), 2);
        assert_eq!(SplineTier::effective(Some(&held), 3), 3);
        assert_eq!(SplineTier::effective(None, 3), 3);
    }
}
