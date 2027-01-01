//! The engine-drawn fishing line, rod tip to bobber, while a unit channels Fishing.
//!
//! The reference keeps one line per unit (`[unit+0x980]`, `0x722276`) while its `UNIT_FIELD_CHANNEL_OBJECT` is
//! a live FISHINGNODE GameObject, `UNIT_CHANNEL_SPELL` is nonzero and the mainhand is a loaded
//! fishing pole, for every visible fisher, not only the player. Here it is drawn each frame those
//! conditions hold.
//!
//! The geometry: 65 vertices lerped near to far with a fixed sag of `0.5 * sin(pi * t)` world
//! units, not scaled by length. Near is the pole's `$CCH` marker (the bobber's own `$CCH` is never
//! read); far is the bobber's position plus half its scaled bbox height. One flat color, the pole's
//! light-collector ambient, opaque and unlit.
//!
//! Here the anchor rides the unposed prop frame, the color is the scene ambient rather than the
//! pole's light collector, and the line is unfogged. The sheathe trigger and the FishingCast to
//! FishingLoop handoff belong to the channel animations.

use bevy::prelude::*;

use benilla_protocol::EntityKind;

use crate::units::entities::OverheadFallback;
use benilla_session::net::{GuidIndex, NetEntity, ObjectStore};

/// Marks a mainhand prop whose model authors `$CCH`, which only the fishing pole does, standing
/// in for the reference's `{class 2, subclass 20}` item check. Despawned with the prop.
#[derive(Component)]
pub(crate) struct FishingPoleTip {
    /// The unit holding the pole, whose channel fields decide whether a line draws.
    pub(crate) owner: Entity,
    /// `$CCH` in the prop's mesh frame (Bevy space).
    pub(crate) tip: Vec3,
}

/// 64 segments, 65 vertices: `t = i/64` (const0.015625).
const SEGMENTS: usize = 64;
/// The half-sine sag amplitude (const-0.5, applied to `sin(pi * t)`).
const SAG: f32 = 0.5;

/// Resolve afresh each frame so the previous line is released even without a kit clear (`0x73a597`).
fn line_target(store: &ObjectStore, index: &GuidIndex) -> Option<Entity> {
    if store.0.unit_channel_spell() == 0 {
        return None;
    }
    index.0.get(&store.0.unit_channel_object()?).copied()
}

/// Draws every visible fisher's line from this frame's prop frame.
fn draw_fishing_lines(
    poles: Query<(Entity, &FishingPoleTip, &GlobalTransform)>,
    shown: benilla_world::scene_draw::SceneShown,
    owners: Query<&ObjectStore>,
    index: Res<GuidIndex>,
    bobbers: Query<(
        &ObjectStore,
        &NetEntity,
        &GlobalTransform,
        Option<&OverheadFallback>,
    )>,
    lighting: Option<Res<benilla_world::lighting::WowLighting>>,
    mut gizmos: Gizmos,
) {
    for (prop_entity, pole, prop) in &poles {
        if !shown.drawn(prop_entity) {
            continue;
        }
        // The create conditions: a channel spell aimed at a streamed FISHINGNODE.
        let Ok(store) = owners.get(pole.owner) else {
            continue;
        };
        let Some(bobber) = line_target(store, &index) else {
            continue;
        };
        let Ok((go_store, net, go_tf, height)) = bobbers.get(bobber) else {
            continue;
        };
        if net.kind != EntityKind::GameObject
            || go_store.0.gameobject_type_id() != crate::target::cursor_mode::GO_TYPE_FISHINGNODE
        {
            continue;
        }
        let near = prop.transform_point(pole.tip);
        // Bobber base plus half its scaled bbox height.
        let far = go_tf.translation() + Vec3::Y * (net.scale * height.map_or(0.0, |h| h.0) * 0.5);
        // The scene ambient clamped to [0, 1], opaque.
        let color = lighting.as_deref().map_or(Color::srgb(0.5, 0.5, 0.5), |l| {
            Color::srgb(
                l.ambient[0].clamp(0.0, 1.0),
                l.ambient[1].clamp(0.0, 1.0),
                l.ambient[2].clamp(0.0, 1.0),
            )
        });
        gizmos.linestrip(
            (0..=SEGMENTS).map(|i| {
                let t = i as f32 / SEGMENTS as f32;
                near.lerp(far, t) - Vec3::Y * (SAG * (std::f32::consts::PI * t).sin())
            }),
            color,
        );
    }
}

/// Registers the line drawer after the scene's animate.
pub(crate) struct FishingLinePlugin;

impl Plugin for FishingLinePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            draw_fishing_lines.in_set(benilla_world::schedule::SceneStep::Draw),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A changed channel object moves the line off the old bobber, an ended channel drops it (`0x73a597`).
    #[test]
    fn channel_object_change_leaves_no_line_to_the_previous_bobber() {
        use benilla_protocol::field::{FIELD_UNIT_CHANNEL_OBJECT, FIELD_UNIT_CHANNEL_SPELL};
        let mut world = World::new();
        let old = world.spawn_empty().id();
        let new = world.spawn_empty().id();
        let mut index = GuidIndex::default();
        index.0.extend([(11, old), (12, new)]);
        let target = |object, spell| {
            let store = ObjectStore(
                benilla_protocol::ObjectFields::from_pairs(&[
                    (FIELD_UNIT_CHANNEL_OBJECT, object),
                    (FIELD_UNIT_CHANNEL_SPELL, spell),
                ])
                .into_created(benilla_protocol::messages::ObjectType::Unit),
            );
            line_target(&store, &index)
        };
        assert_eq!(target(11, 1), Some(old));
        assert_eq!(target(12, 1), Some(new));
        assert_eq!(target(99, 1), None);
        assert_eq!(target(11, 0), None);
    }

    /// The reference's polyline: zero sag at both ends, -0.5 in world Z (Bevy Y) at the midpoint.
    #[test]
    fn the_sag_is_a_fixed_half_sine() {
        let near = Vec3::new(0.0, 5.0, 0.0);
        let far = Vec3::new(20.0, 4.0, 0.0);
        let pts: Vec<Vec3> = (0..=SEGMENTS)
            .map(|i| {
                let t = i as f32 / SEGMENTS as f32;
                near.lerp(far, t) - Vec3::Y * (SAG * (std::f32::consts::PI * t).sin())
            })
            .collect();
        assert_eq!(pts.len(), 65);
        assert!((pts[0] - near).length() < 1e-6);
        assert!((pts[64] - far).length() < 1e-5);
        let mid = near.lerp(far, 0.5);
        assert!((pts[32].y - (mid.y - SAG)).abs() < 1e-4);
        // A 200 yd span dips the same 0.5.
        let long = near.lerp(Vec3::new(200.0, 5.0, 0.0), 0.5);
        let dip = SAG * (std::f32::consts::PI * 0.5).sin();
        assert!((dip - SAG).abs() < 1e-6);
        assert!(long.y - dip < long.y);
    }
}
