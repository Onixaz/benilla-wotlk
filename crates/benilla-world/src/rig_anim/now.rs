//! The rig passes for chosen rigs, inside the system that moved their players after the passes:
//! the evaluator, the model compose with its anchor seats, and the world pass's chain, palette rows
//! and replaced-subtree seats, one rig at a time, so this frame's draw takes the write.

use bevy::ecs::system::SystemParam;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::prelude::*;

use super::compose::{compose_worlds_from, shift, ComposedChunk};
use super::pose::{pose_one, KeyBoneAnims, RigAnchor, RigPose};
use super::AnimParked;
use crate::billboard::BillboardJointRig;
use crate::rig_palette::{RigPalettes, RigSkin};
use crate::view::WorldCamera;

/// A rig's player, pose and palette slot.
type Rig = (
    &'static AnimationPlayer,
    &'static benilla_assets::ModelAnimations,
    &'static mut RigPose,
    Option<&'static mut KeyBoneAnims>,
    Option<&'static RigSkin>,
    Has<crate::rig_rider::RigRider>,
);

/// What re-posing a rig reads and writes. A writer holding its players mutably puts this in a
/// `ParamSet` with them.
#[derive(SystemParam)]
pub struct RigNow<'w, 's> {
    rigs: Query<'w, 's, Rig, Without<AnimParked>>,
    nodes: Nodes<'w, 's>,
    links: Links<'w, 's>,
    hosts: Query<'w, 's, &'static BillboardJointRig>,
    cam: Query<'w, 's, &'static GlobalTransform, With<WorldCamera>>,
    ibps: Option<Res<'w, Assets<SkinnedMeshInverseBindposes>>>,
    palettes: Option<ResMut<'w, RigPalettes>>,
    scratch: Local<'s, ComposedChunk>,
}

impl RigNow<'_, '_> {
    /// Re-poses each of `holders` that holds a live rig; returns whether any did.
    pub fn repose(&mut self, holders: &[Entity]) -> bool {
        // A world without the palette table draws no rig.
        if self.ibps.is_none() || self.palettes.is_none() {
            return false;
        }
        let mut any = false;
        for &h in holders {
            any |= self.repose_one(h);
        }
        any
    }

    fn repose_one(&mut self, holder: Entity) -> bool {
        let Ok((player, anims, mut rig, key_bones, skin, rider)) = self.rigs.get_mut(holder) else {
            return false;
        };
        // The evaluator, the key-bone clocks held.
        pose_one(None, player, anims, &mut rig, key_bones);
        let root_g = self.nodes.get(rig.joints_root).map(|(_, g)| *g).ok();
        // A root moved after Bevy's transform pass leaves the joints at the new place with no
        // pose change: the palette rows still follow it (`0x82f0f0`).
        if !rig.pose_dirty && root_g.map(|g| g.affine()) == rig.last_root {
            return true;
        }
        // The model pass: the fold and the anchors' seats, then their subtrees propagated.
        rig.compose();
        let mut stack: Vec<(Entity, GlobalTransform)> = Vec::new();
        for &(bone, anchor) in &rig.anchors {
            let Some(m) = rig.model.get(bone as usize) else {
                continue;
            };
            let (scale, rotation, translation) = m.to_scale_rotation_translation();
            let seat = Transform {
                translation,
                rotation,
                scale,
            };
            let parent = self
                .links
                .get(anchor)
                .ok()
                .and_then(|(c, ..)| c)
                .and_then(|c| self.nodes.get(c.parent()).ok())
                .map(|(_, g)| *g)
                .unwrap_or_default();
            if let Ok((mut t, _)) = self.nodes.get_mut(anchor) {
                if *t != seat {
                    *t = seat;
                }
            }
            stack.push((anchor, parent));
        }
        propagate(&mut self.nodes, &self.links, &mut stack, None);
        // The world pass: the chain from the root's frame, the rows and the replaced seats.
        let Some(root_g) = root_g else {
            rig.pose_dirty = false;
            return true;
        };
        let cam = self
            .cam
            .single()
            .ok()
            .map(|t| (*t.forward(), *t.right(), *t.up()));
        let skin = skin.filter(|_| !rider);
        self.scratch.clear();
        let (Some(ibps), Some(palettes)) = (self.ibps.as_deref(), self.palettes.as_deref_mut())
        else {
            return false;
        };
        let w = compose_worlds_from(&rig, skin, root_g, ibps, cam, &mut self.scratch);
        if let (Some(skin), Some(rows)) = (skin, &w.rows) {
            palettes.write_rig_rows(skin, &self.scratch.rows[rows.clone()], w.origin);
        }
        if rig.has_special {
            let fx_roots: Vec<Entity> = self.hosts.iter().map(BillboardJointRig::root).collect();
            for &(bone, anchor) in &rig.anchors {
                let b = bone as usize;
                if !self.scratch.touched[w.bones.clone()]
                    .get(b)
                    .copied()
                    .unwrap_or(false)
                {
                    continue;
                }
                let Some(world) = self.scratch.worlds[w.bones.clone()]
                    .get(b)
                    .map(|&g| shift(g, w.origin))
                else {
                    continue;
                };
                if let Ok((_, mut g)) = self.nodes.get_mut(anchor) {
                    g.set_if_neq(world);
                }
                if let Ok((_, Some(cs), _)) = self.links.get(anchor) {
                    stack.extend(
                        cs.iter()
                            .filter(|c| !fx_roots.contains(c))
                            .map(|c| (c, world)),
                    );
                }
            }
            propagate(&mut self.nodes, &self.links, &mut stack, Some(&fx_roots));
        }
        rig.last_root = Some(root_g.affine());
        rig.pose_dirty = false;
        true
    }
}

/// What [`propagate`] walks.
type Nodes<'w, 's> =
    Query<'w, 's, (&'static mut Transform, &'static mut GlobalTransform), Without<WorldCamera>>;
type Links<'w, 's> = Query<
    'w,
    's,
    (
        Option<&'static ChildOf>,
        Option<&'static Children>,
        Has<RigAnchor>,
    ),
>;

/// Transform propagation from each `(entity, parent frame)` down, skipping `fx_roots`.
fn propagate(
    nodes: &mut Nodes,
    links: &Links,
    stack: &mut Vec<(Entity, GlobalTransform)>,
    fx_roots: Option<&[Entity]>,
) {
    while let Some((e, parent)) = stack.pop() {
        let Ok((local, mut global)) = nodes.get_mut(e) else {
            continue;
        };
        let g = parent.mul_transform(*local);
        global.set_if_neq(g);
        if let Ok((_, Some(cs), _)) = links.get(e) {
            stack.extend(
                cs.iter()
                    .filter(|c| fx_roots.is_none_or(|r| !r.contains(c)))
                    .map(|c| (c, g)),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_assets::{ModelAnimations, ModelSkeleton, PoseSource};
    use bevy::mesh::skinning::SkinnedMeshInverseBindposes;

    /// A root moved after Bevy's transform pass, with no pose change, re-poses its skinning rows
    /// in the settle call (`0x82f0f0`).
    #[test]
    fn repose_follows_a_moved_root_with_no_pose_change() {
        let mut world = World::new();
        world.init_resource::<crate::rig_palette::RigPalettes>();
        let mut ibps = Assets::<SkinnedMeshInverseBindposes>::default();
        let ibp = ibps.add(SkinnedMeshInverseBindposes::from(vec![Mat4::IDENTITY]));
        world.insert_resource(ibps);
        let holder = world.spawn_empty().id();
        let skeleton = ModelSkeleton {
            joints: vec![benilla_assets::ModelJoint {
                parent: -1,
                local_translation: Vec3::ZERO,
                billboard: None,
                parent_arm: None,
            }],
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        };
        let pose = RigPose::new(holder, &skeleton);
        let skin = crate::rig_palette::RigSkin::allocate_bones(
            &mut world.resource_mut::<crate::rig_palette::RigPalettes>(),
            1,
            ibp,
        )
        .expect("a free rig slot");
        let slot = skin.slot;
        let anims = ModelAnimations {
            graph: Handle::default(),
            clips: Vec::new(),
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            hand_close: [None, None],
            global_bones: Vec::new(),
            first_seq: None,
            pose: std::sync::Arc::new(PoseSource::default()),
        };
        world.entity_mut(holder).insert((
            Transform::default(),
            GlobalTransform::from_translation(Vec3::new(1.0, 0.0, 0.0)),
            AnimationPlayer::default(),
            anims,
            pose,
            skin,
        ));
        assert!(crate::rig_anim::repose_now(&mut world, &[holder]));
        let origin = |world: &World| {
            world
                .resource::<crate::rig_palette::RigPalettes>()
                .slot_origin(slot)
        };
        assert_eq!(origin(&world), Some(Vec3::new(1.0, 0.0, 0.0)));
        assert!(
            !world.get::<RigPose>(holder).unwrap().pose_dirty,
            "the first repose cleared the pose"
        );
        *world.get_mut::<GlobalTransform>(holder).unwrap() =
            GlobalTransform::from_translation(Vec3::new(3.0, 0.0, 0.0));
        assert!(crate::rig_anim::repose_now(&mut world, &[holder]));
        assert_eq!(
            origin(&world),
            Some(Vec3::new(3.0, 0.0, 0.0)),
            "a moved root re-poses the skin in the settle call"
        );
    }
}
