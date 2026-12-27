//! The wound flinch: a decaying blend in the struck bone's secondary slot.

use benilla_assets::ModelAnimations;
use benilla_formats::AnimDataCatalog;
use benilla_world::rig_anim::SecondaryAnimNodes;
use bevy::prelude::*;

use super::super::Engaged;
use super::super::{find_resolved, AnimDriver, UnitAnimRng, Wound};
use super::select::{self, STAND};
use crate::aura_visual::AuraNodes;

/// SitGroundUp (98), read as a clip's behavior.
const SIT_GROUND_UP: u16 = 98;

/// A wound trigger: a melee hit, severity its crit bit, or a spell's.
#[derive(Clone, Copy)]
pub(super) enum WoundEdge {
    Melee(u32),
    Spell { crit: bool },
}

/// A flinch's turn in the frame: its `PlaySeq` stamp, then ahead of the kit's own, the kit's, behind it.
pub(super) type WoundTurn = (u64, u8);

impl WoundEdge {
    /// A kit's wound id: CombatCritical alone is severe (`0x73b370`-`0x73b37b`).
    pub(super) fn kit(anim_id: u16) -> Self {
        Self::Spell {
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
#[allow(clippy::type_complexity)] // the wound's unit row
pub(in super::super) fn play_key_wounds(
    mut wounds: MessageReader<KeyWound>,
    anim_data: Option<Res<super::super::AnimData>>,
    session_rng: Res<benilla_assets::AnimRng>,
    mut units: Query<(
        &ModelAnimations,
        &mut AnimationPlayer,
        &mut AnimDriver,
        &mut UnitAnimRng,
        Option<&AuraNodes>,
        Has<Engaged>,
        Option<&mut SecondaryAnimNodes>,
    )>,
) {
    let catalog = anim_data.as_deref().map(|d| &d.0);
    for wound in wounds.read() {
        let Ok((anims, mut player, mut drv, mut rng, nodes, engaged, secondaries)) =
            units.get_mut(wound.entity)
        else {
            continue;
        };
        let Some(flinch) = drv.flinch else { continue };
        let rng = rng
            .bypass_change_detection()
            .stream(&session_rng, wound.entity);
        let id = select::wound_anim(0, engaged);
        wound_play(
            wound.entity,
            &mut drv,
            &mut player,
            anims,
            catalog,
            rng,
            id,
            &flinch,
            nodes,
        );
        if let Some(secondaries) = secondaries {
            note_secondaries(&drv, secondaries);
        }
    }
}

/// A wound flinch and a retiring key-bone clip play the bone's secondary blend; the attachment
/// sample reads the bone state's primary sequence only (`0x82b280`).
pub(super) fn note_secondaries(drv: &AnimDriver, mut secondaries: Mut<SecondaryAnimNodes>) {
    let want = SecondaryAnimNodes {
        nodes: [
            drv.wound.map(|wd| wd.node),
            drv.overlay_fade.and_then(|f| f.out),
        ],
    };
    if *secondaries != want {
        *secondaries = want;
    }
}

/// Plays wound `id` past the reference's entry gates in order: `DO_NOT_PLAY_WOUND_ANIM`
/// (`0x736672`), which gates the animation only (the blood spurt still plays); then any CharProc-11
/// rate node (`0x736690`), by presence, not rate.
#[allow(clippy::too_many_arguments)]
pub(super) fn wound_play(
    entity: Entity,
    drv: &mut AnimDriver,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    id: u16,
    flinch: &Flinch,
    nodes: Option<&AuraNodes>,
) {
    let refusal = if flinch.refused {
        "the template carries DO_NOT_PLAY_WOUND_ANIM, or a knockdown plays"
    } else if nodes.is_some_and(|n| n.head_anim_rate().is_some()) {
        "a proc-11 rate node is attached"
    } else {
        wound_trigger(entity, drv, player, anims, catalog, rng, id, flinch);
        return;
    };
    if benilla_assets::trace::enabled() {
        benilla_assets::trace::line(
            "fct",
            &format!("wound trigger unit={entity} id={id} REFUSED ({refusal})"),
        );
    }
}

/// Decays the wound every frame, above the death override: the kernel advances every armed
/// secondary slot unconditionally, and the slot self-releases at λ = 0.
pub(super) fn wound_upkeep(entity: Entity, drv: &mut AnimDriver, player: &mut AnimationPlayer) {
    if let Some(wd) = drv.wound {
        let finished = match player.animation_mut(wd.node) {
            Some(a) if !a.is_finished() => {
                let remaining = 1.0 - a.seek_time() / wd.span;
                // The base, plus a live one-shot overlay when masked; a fading clip is not counted.
                let others = if wd.masked && drv.overlay.is_some() {
                    1.0 + super::ONESHOT_OVERLAY_WEIGHT
                } else {
                    1.0
                };
                a.set_weight(select::wound_weight(remaining, others));
                false
            }
            _ => true,
        };
        if finished {
            player.stop(wd.node);
            drv.wound = None;
            if benilla_assets::trace::enabled() {
                benilla_assets::trace::line(
                    "fct",
                    &format!("wound expire unit={entity} (λ reached 0, slot released)"),
                );
            }
        }
    }
}

/// Evicts the wound on a blended primary re-arm of its bone: op4 with `blendFlag≠0` copies the
/// outgoing pose over the secondary slot (`+0xc4..`). The other bone's plays leave it decaying; a
/// mode or gait change counts as a bone-0 play.
pub(super) fn wound_evict(
    entity: Entity,
    drv: &mut AnimDriver,
    player: &mut AnimationPlayer,
    masked_played: bool,
    base_played: bool,
) {
    if let Some(wd) = drv.wound {
        let evicted = if wd.masked {
            masked_played
        } else {
            base_played
        };
        if evicted {
            player.stop(wd.node);
            drv.wound = None;
            if benilla_assets::trace::enabled() {
                benilla_assets::trace::line(
                    "fct",
                    &format!(
                        "wound evict unit={entity} masked={} (a blended re-arm took the bone's secondary)",
                        wd.masked
                    ),
                );
            }
        }
    }
}

/// Lays wound clip `id` (8–10) into the secondary slot as a decaying 0.75-amplitude blend over
/// whatever plays (op4 `linkFlag=0`), with no mid-swing gate: the base track and the one-shot slot
/// run on underneath. It calls op4, not the animation play call, so the sheath reconcile and event
/// scan never see it; it is the frame's last write, as in the packet order. The caller holds the
/// entry gates; the reference's attached-spell-effect gate is not built. 12340 bug: the secondary's
/// arm (`0x736714`) also ends the primary it leaves playing (`0x8269c0`), which drops a Knockdown's
/// lock under a flinch; here the primary's bits stay until it ends.
#[allow(clippy::too_many_arguments)]
fn wound_trigger(
    entity: Entity,
    drv: &mut AnimDriver,
    player: &mut AnimationPlayer,
    anims: &ModelAnimations,
    catalog: Option<&AnimDataCatalog>,
    rng: &mut benilla_assets::AnimRng,
    id: u16,
    flinch: &Flinch,
) {
    // The reference's third dead-test clause, stand state 7; the dead branch took the other two.
    if flinch.stand_state != 7 {
        let base = drv.resolved_anim(anims, catalog).unwrap_or(STAND);
        // Getting up from the ground keeps StandWound on the upper body (`0x736791`-`0x73679d`).
        let rising = drv
            .sheath_anim()
            .is_some_and(|t| catalog.and_then(|c| c.behavior(t)).unwrap_or(t) == SIT_GROUND_UP);
        let full = select::wound_full_body(id, base, flinch.stands && !rising);
        // Rolls its variation (op4's `variationIdx −1`). A zero span expires on arrival
        // (`end = clock`) and no clip at all is the asset-presence abort: both skip.
        let clip = find_resolved(anims, id, catalog)
            .and_then(|h| anims.pick_variation(h.anim_id, rng.draw()))
            .filter(|c| c.duration > 0.0);
        let node = clip.and_then(|c| {
            if full {
                Some((c, c.node, false))
            } else {
                // No split bone: the full-body node, still a blend, never a replace.
                c.upper_node
                    .map(|n| (c, n, true))
                    .or(Some((c, c.node, false)))
            }
        });
        if let Some((c, node, masked)) = node {
            // A re-trigger re-seeds the slot: the client overwrites the secondary.
            if let Some(prev) = drv.wound.take() {
                player.stop(prev.node);
            }
            // Still active after that stop: the base track owns the node, so nothing to layer.
            if player.animation(node).is_none() {
                let others = if masked && drv.overlay.is_some() {
                    1.0 + super::ONESHOT_OVERLAY_WEIGHT
                } else {
                    1.0
                };
                let active = player.play(node);
                active.replay();
                // One pass: the decay window is one span (`+0x100 = clock + span`), whatever R.
                active.set_repeat(bevy::animation::RepeatAnimation::Never);
                active.set_weight(select::wound_weight(1.0, others));
                drv.wound = Some(Wound {
                    node,
                    span: c.duration,
                    masked,
                });
                if benilla_assets::trace::enabled() {
                    benilla_assets::trace::line(
                        "fct",
                        &format!(
                            "wound trigger unit={entity} id={id} masked={masked} span={:.3} base={base} others={others}",
                            c.duration
                        ),
                    );
                }
            } else if benilla_assets::trace::enabled() {
                benilla_assets::trace::line(
                    "fct",
                    &format!(
                        "wound trigger unit={entity} id={id} SKIPPED (the base track owns the node)"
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
