//! The wound flinch: a decaying blend in the struck bone's outgoing slot (`0x826dd0`).

use benilla_assets::ModelAnimations;
use benilla_formats::AnimDataCatalog;
use benilla_world::rig_anim::{AnimClock, AnimPlayer};
use bevy::ecs::query::QueryItem;
use bevy::prelude::*;

use super::super::Engaged;
use super::super::{resolved, AnimDriver, UnitAnimRng};
use super::select::{self, STAND};
use crate::spell::aura_visual::AuraNodes;

/// SitGroundUp (98), read as a clip's behavior.
const SIT_GROUND_UP: u16 = 98;

/// A spell's wound trigger, a hit's or a kit's.
#[derive(Clone, Copy)]
pub(super) struct WoundEdge {
    pub(super) crit: bool,
}

/// A flinch's turn in the frame: its `PlaySeq` stamp, then ahead of the kit's own, the kit's, behind it.
pub(super) type WoundTurn = (u64, u8);

impl WoundEdge {
    /// A kit's wound id: CombatCritical alone is severe (`0x73b370`-`0x73b37b`).
    pub(super) fn kit(anim_id: u16) -> Self {
        Self {
            crit: anim_id == 10,
        }
    }
}

/// What the unit's own pass left for a wound played on it later in the frame: its stand state and
/// stance as the pass read them, and the refusal. A dead unit takes none.
#[derive(Clone, Copy)]
pub(in super::super) struct Flinch {
    pub(super) stand_state: u8,
    /// [`select::wound_stands`].
    pub(super) stands: bool,
    /// The template carries `DO_NOT_PLAY_WOUND_ANIM`, or a player is knocked down.
    pub(super) refused: bool,
}

/// A model key's wound on its unit (`0x736640` at `0x6f7b5e`), severity 0.
#[derive(Message, Clone, Copy)]
pub(crate) struct KeyWound {
    pub(crate) entity: Entity,
}

/// Plays the wounds the effects' keys raise, among the units' key handlers: a key fires inside the
/// time advance (`0x79ac08`), the scene's clock already moved (`0x81c9cd`), so the wound starts at
/// this frame's clock and its first frame is posed in it (`0x79ac13`).
pub(in super::super) fn play_key_wounds(
    time: Res<Time>,
    anim_clock: Option<Res<AnimClock>>,
    mut wounds: MessageReader<KeyWound>,
    anim_data: Option<Res<super::super::AnimData>>,
    session_rng: Res<benilla_assets::AnimRng>,
    mut units: Query<Struck>,
) {
    let catalog = anim_data.as_deref().map(|d| &d.0);
    let clock = anim_clock.map_or_else(
        || {
            let c = AnimClock::from_time(&time);
            AnimClock::in_walk(c.now_ms, c.prev_ms)
        },
        |c| AnimClock::in_walk(c.now_ms, c.prev_ms),
    );
    for wound in wounds.read() {
        if let Ok(unit) = units.get_mut(wound.entity) {
            strike(wound.entity, unit, 0, catalog, &session_rng, &clock);
        }
    }
}

/// A unit a key's wound plays on.
pub(super) type Struck = (
    &'static ModelAnimations,
    &'static mut AnimPlayer,
    &'static mut AnimDriver,
    &'static mut UnitAnimRng,
    Option<&'static AuraNodes>,
    Has<Engaged>,
);

/// A key's wound on `entity`, its severity off the hit's `hit_info` (`0x736640`): what its own pass
/// left for one, and nothing on a dead unit.
pub(super) fn strike(
    entity: Entity,
    (anims, mut player, mut drv, mut rng, nodes, engaged): QueryItem<'_, '_, Struck>,
    hit_info: u32,
    catalog: Option<&AnimDataCatalog>,
    session_rng: &benilla_assets::AnimRng,
    clock: &AnimClock,
) {
    let Some(flinch) = drv.flinch else { return };
    let rng = rng.bypass_change_detection().stream(session_rng, entity);
    let id = select::wound_anim(hit_info, engaged);
    wound_play(
        entity,
        &mut drv,
        &mut player,
        anims,
        catalog,
        rng,
        id,
        &flinch,
        nodes,
        clock,
    );
}

/// Plays wound `id` past the reference's entry gates in order: `DO_NOT_PLAY_WOUND_ANIM`
/// (`0x736672`), which gates the animation only (the blood spurt still plays); then any CharProc-11
/// rate node (`0x736690`), by presence, not rate.
#[allow(clippy::too_many_arguments)]
pub(super) fn wound_play(
    entity: Entity,
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    id: u16,
    flinch: &Flinch,
    nodes: Option<&AuraNodes>,
    clock: &AnimClock,
) {
    let refusal = if flinch.refused {
        "the template carries DO_NOT_PLAY_WOUND_ANIM, or a knockdown plays"
    } else if nodes.is_some_and(|n| n.head_anim_rate().is_some()) {
        "a proc-11 rate node is attached"
    } else {
        wound_trigger(entity, drv, player, anims, catalog, rng, id, flinch, clock);
        return;
    };
    if benilla_assets::trace::enabled() {
        benilla_assets::trace::line(
            "fct",
            &format!("wound trigger unit={entity} id={id} REFUSED ({refusal})"),
        );
    }
}

/// Lays wound clip `id` (8–10) into the bone's outgoing slot (`0x826dd0`) as a decaying
/// 0.75-amplitude smoothstep blend over whatever plays, with no mid-swing gate: the base track and
/// any primary upper-body swing run on underneath. It calls `0x826dd0`, not the primary arm, so the
/// sheath reconcile and event walk never see it; it is the frame's last write, as in the packet
/// order. 12340 bug: the secondary's arm (`0x736714`) also ends the primary it leaves playing
/// (`0x8269c0`), which drops a Knockdown's lock under a flinch; here the primary's bits stay until
/// it ends.
#[allow(clippy::too_many_arguments)]
fn wound_trigger(
    entity: Entity,
    drv: &mut AnimDriver,
    player: &mut AnimPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    id: u16,
    flinch: &Flinch,
    clock: &AnimClock,
) {
    // The reference's third dead-test clause, stand state 7; the dead branch took the other two.
    if flinch.stand_state != 7 {
        let base = drv.resolved_anim(anims, catalog).unwrap_or(STAND);
        // Getting up from the ground keeps StandWound on the upper body (`0x736791`-`0x73679d`).
        let rising = drv
            .sheath_anim()
            .is_some_and(|t| catalog.and_then(|c| c.behavior(t)).unwrap_or(t) == SIT_GROUND_UP);
        let full = select::wound_full_body(id, base, flinch.stands && !rising);
        let dir = resolved(anims, id, catalog);
        // Rolls its variation (`variationIdx = -1`). A zero span expires on arrival (`end = clock`)
        // and no clip at all is the asset-presence abort: both skip.
        let picked = anims
            .find(dir.id)
            .and_then(|h| anims.pick_variation_index(h.anim_id, rng.draw()))
            .filter(|&idx| anims.clips[idx as usize].duration > 0.0);
        if let Some(clip_idx) = picked {
            let c = &anims.clips[clip_idx as usize];
            let (bone, masked) = if full {
                (0, false)
            } else if let Some(upper) = anims.pose.upper_bone {
                (upper, true)
            } else {
                (0, false)
            };
            player.arm_outgoing(bone, clip_idx, c, dir.dir_flags, 0, 1.0, 1, clock);
            if benilla_assets::trace::enabled() {
                benilla_assets::trace::line(
                    "fct",
                    &format!(
                        "wound trigger unit={entity} id={id} bone={bone} masked={masked} span={:.3} base={base}",
                        c.duration
                    ),
                );
            }
        } else if benilla_assets::trace::enabled() {
            benilla_assets::trace::line(
                "fct",
                &format!(
                    "wound trigger unit={entity} id={id} SKIPPED (no playable clip, or a zero span)"
                ),
            );
        }
    }
}
