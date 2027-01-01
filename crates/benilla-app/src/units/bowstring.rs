//! The engine-drawn bowstring: bow M2s have no string geometry. The reference's per-frame callback
//! draws a two-segment line between the `$WTT`/`$WTB` limb-tip markers, its middle vertex at the
//! HandArrow attach while the nock latch (`[+0xa38] & 0x4000`) holds, else the tip midpoint. Drawn
//! here as gizmo lines; the color and width are inferred, since the reference's packed vertex color
//! is not decoded.
//!
//! The tips are posed: `$BWP` plays BowPull (160) on the prop and `$BWR` returns it to Stand (0),
//! so the markers ride limb bones that bend through the draw.

use benilla_world::rig_anim::RigPose;
use bevy::prelude::*;

use crate::units::creature_anim::NockLatch;
use crate::units::entities::BoneAttach;

/// The HandArrow attach id (35): the string's middle point while nocked.
const HAND_ARROW: u16 = 0x23;

/// Marks a bow prop root whose model authors the `$WTT`/`$WTB` anchors; despawned with the prop.
#[derive(Component)]
pub(crate) struct Bowstring {
    /// The unit wearing the bow, which carries the HandArrow attach and the nock latch.
    pub(crate) owner: Entity,
    /// The `$WTT` top and `$WTB` bottom anchors as `(bone, model-space point)`.
    pub(crate) top: (u16, Vec3),
    pub(crate) bottom: (u16, Vec3),
}

/// A string end in the world: the marker's model-space point through its bone's matrix (`0x8317e0`),
/// so it leaves the bone's pivot before the joint frame takes it. A prop with no pose holds its
/// rigid frame.
fn string_tip(prop: &GlobalTransform, flex: Option<&RigPose>, (bone, point): (u16, Vec3)) -> Vec3 {
    flex.and_then(|p| p.posed_point(prop, bone, point - p.bind_pivot(bone)?))
        .unwrap_or_else(|| prop.transform_point(point))
}

/// Draws every visible bow's string (armed at `0x71aab0`), tip to middle to tip, from this frame's
/// joint frames.
fn draw_bowstrings(
    bows: Query<(Entity, &Bowstring, &GlobalTransform, Option<&RigPose>)>,
    shown: benilla_world::scene_draw::SceneShown,
    owners: Query<(&BoneAttach, &RigPose, Has<NockLatch>)>,
    joints: Query<&GlobalTransform>,
    mut gizmos: Gizmos,
) {
    // Inferred: the reference's packed vertex color is not decoded.
    const STRING_COLOR: Color = Color::srgb(0.12, 0.10, 0.08);
    for (bow, bs, prop, flex) in &bows {
        if !shown.drawn(bow) {
            continue;
        }
        // The prop's own pose when it flexes: its `joints_root` is this entity.
        let top = string_tip(prop, flex, bs.top);
        let bottom = string_tip(prop, flex, bs.bottom);
        let middle = owners
            .get(bs.owner)
            .ok()
            .filter(|(_, _, latched)| *latched)
            .and_then(|(bones, pose, _)| {
                let &(bone, offset) = bones.points.get(&HAND_ARROW)?;
                pose.posed_point(joints.get(pose.joints_root).ok()?, bone, offset)
            })
            .unwrap_or_else(|| (top + bottom) / 2.0);
        gizmos.line(top, middle, STRING_COLOR);
        gizmos.line(middle, bottom, STRING_COLOR);
    }
}

/// Registers the string drawer after the palette pass, beside the other joint-frame readers.
pub(crate) struct BowstringPlugin;

impl Plugin for BowstringPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            draw_bowstrings.in_set(benilla_world::schedule::SceneStep::Draw),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_assets::{coords::wow_to_bevy, ModelJoint, ModelSkeleton};

    fn skeleton(bones: &[(i16, Vec3)]) -> ModelSkeleton {
        ModelSkeleton {
            joints: bones
                .iter()
                .map(|&(parent, pivot)| ModelJoint {
                    parent,
                    local_translation: pivot
                        - usize::try_from(parent).map_or(Vec3::ZERO, |p| bones[p].1),
                    billboard: None,
                    parent_arm: None,
                })
                .collect(),
            ..Default::default()
        }
    }

    /// At rest a string end is its marker, however far out the limb's pivot sits; a bent limb
    /// swings it about that pivot.
    #[test]
    fn a_string_end_turns_about_its_limbs_pivot() {
        let prop = GlobalTransform::from(
            Transform::from_xyz(10.0, 20.0, 30.0).with_scale(Vec3::splat(2.0)),
        );
        let sk = skeleton(&[(-1, Vec3::Y * 0.1), (0, Vec3::Y * 0.5)]);
        let mut rig = RigPose::new(Entity::PLACEHOLDER, &sk);
        let tip = (1, Vec3::Y * 0.8);

        let rest = string_tip(&prop, Some(&rig), tip);
        assert!((rest - prop.transform_point(tip.1)).length() < 1e-5);
        assert_eq!(string_tip(&prop, None, tip), prop.transform_point(tip.1));

        rig.model[1] *= bevy::math::Affine3A::from_rotation_z(-std::f32::consts::FRAC_PI_2);
        let bent = string_tip(&prop, Some(&rig), tip);
        let expected = prop.transform_point(Vec3::new(0.3, 0.5, 0.0));
        assert!((bent - expected).length() < 1e-5, "{bent} not {expected}");
    }

    /// On the real chain: a resting bow's string ends on its two markers, whose limbs pivot off the grip.
    #[test]
    fn a_resting_bows_string_ends_at_its_limb_tips() {
        let data = benilla_formats::wow_data_or_skip!();
        let chain = benilla_formats::open_chain(&data).expect("open chain");
        let path = "Item\\ObjectComponents\\Weapon\\Bow_1H_Standard_A_01.m2";
        let m2 = benilla_formats::read_m2(&chain, path).expect("the bow model");
        let bones: Vec<_> = benilla_formats::parse_m2_skeleton(&m2)
            .bones
            .iter()
            .map(|b| (b.parent, wow_to_bevy(b.pivot)))
            .collect();
        let rig = RigPose::new(Entity::PLACEHOLDER, &skeleton(&bones));
        let anchors = benilla_formats::parse_m2_string_anchors(&m2).expect("the string's markers");
        for (bone, point) in [anchors.top, anchors.bottom] {
            let point = wow_to_bevy(point);
            assert!(
                bones[usize::from(bone)].1.length() > 0.1,
                "the limb's pivot is off the grip"
            );
            let end = string_tip(&GlobalTransform::IDENTITY, Some(&rig), (bone, point));
            assert!((end - point).length() < 1e-5, "{end} not {point}");
        }
    }
}
