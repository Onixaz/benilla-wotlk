//! M2 billboard cards: submeshes riding a billboard bone (glow cards, chains, the quest markers),
//! turned to the camera every frame as the 1.12 client does.
//!
//! The reference computes the bone palette in view space and replaces a billboard bone's rows with
//! the camera basis. Spherical (`0x08`) takes the whole basis, bone X toward the viewer, Y
//! screen-right, Z screen-up (the rows `{(0,0,−1),(1,0,0),(0,1,0)}`); lock-X/Y/Z
//! (`0x10`/`0x20`/`0x40`) keeps its authored axis and rebuilds the other two from the camera. It is
//! one shared orientation for every billboard, never a per-pivot aim or a facet normal.
//!
//! A card's mesh is centred at its bone pivot in model-local Bevy axes (WoW X→−Z, Y→−X, Z→+Y), so
//! the entity sits at the pivot with the rebuilt basis as its rotation.

use benilla_assets::BillboardInfo;
use benilla_formats::{BillboardKind, BoneScaleAnim};
use bevy::math::{Affine3A, Mat3A, Vec3A};
use bevy::mesh::MeshTag;
use bevy::prelude::*;

use crate::view::WorldCamera;

/// A spawned billboard card: world pivot, per-axis scale, bone-flag arm and scale pulse. It needs
/// a [`MeshTag`] as a world root: a per-model alpha (the self-model fade) reaches it through its
/// own tag, and the default `MeshTag(0)` is the shader's untagged, opaque sentinel.
#[derive(Component, Clone)]
#[require(Transform, Visibility, MeshTag)]
pub struct BillboardCard {
    world_pivot: Vec3,
    /// Per-axis scale in the card's own frame, applied before the camera basis (`T·R_cam·S`) as
    /// the joint palette applies it. Not a scalar: the Lightwell's shaft
    /// (`World\Goober\G_HolyLightWell.m2` bone 0) holds `(8.808, 8.808, 37.560)`.
    scale: Vec3,
    kind: BillboardKind,
    /// The bone's global-sequence scale loop (a lamppost glow's breathe), times [`Self::scale`].
    scale_anim: Option<BoneScaleAnim>,
    /// The arm time, negated so a wrapping add subtracts: [`Self::seq_translation`] samples at
    /// `elapsed − arm_ms`, re-armed per play like the reference's sequence tracks.
    arm_neg_ms: u32,
    /// The global-sequence clock's attach anchor (ms), stamped on the first placement pass and
    /// never re-armed: the reference snapshots the scene clock once per instance (model `+0x68`)
    /// and samples at `sceneNow − attach`, so cards attached on different frames breathe apart.
    gseq_attach_ms: Option<u32>,
    /// The bone's armed first-sequence translation loop (a quest marker's bob, Bevy axes), added
    /// at the pivot and turned by [`Self::placement_rot`]. Only the marker spawn site arms one.
    seq_translation: Option<BoneScaleAnim>,
    /// The placement's rotation, so the bob offset (model-local) points where the instance points.
    placement_rot: Quat,
    /// The entity this card follows, re-seated from it every frame and despawned with it (a unit
    /// or GameObject anchor, a held-item root); `None` for a fixed placement.
    follow: Option<Entity>,
    /// The pivot in the model's local Bevy frame (re-applied each frame when `follow` is set).
    local_pivot: Vec3,
}

impl BillboardCard {
    /// A card for a submesh's [`BillboardInfo`] at a fixed instance `placement`.
    /// Whether a translation track moves the card each frame, beyond its scale pulse.
    pub(crate) fn tracks_translation(&self) -> bool {
        self.seq_translation.is_some()
    }

    pub fn new(info: &BillboardInfo, placement: Transform) -> Self {
        let world_pivot = placement.transform_point(info.pivot);
        Self {
            world_pivot,
            scale: placement.scale,
            kind: info.kind,
            scale_anim: info.scale_anim.clone(),
            arm_neg_ms: 0,
            gseq_attach_ms: None,
            seq_translation: None,
            placement_rot: placement.rotation,
            follow: None,
            local_pivot: info.pivot,
        }
    }

    /// A card following `owner` (a creature, GameObject, held item, missile or spell effect).
    pub fn following(info: &BillboardInfo, owner: Entity) -> Self {
        let mut card = Self::new(info, Transform::IDENTITY);
        card.follow = Some(owner);
        card
    }

    /// A card on an animated host's billboard joint (a swinging lamp, a mount's lights). The joint
    /// already bakes the pivot and the bone's global-sequence scale
    /// ([`crate::rig_anim::GlobalSeqDrive`]), so the card samples none: that would twinkle twice.
    pub fn following_joint(info: &BillboardInfo, joint: Entity) -> Self {
        let mut card = Self::following(info, joint);
        card.local_pivot = Vec3::ZERO;
        card.scale_anim = None;
        card
    }

    /// A card with no mesh: a billboard bone's replaced palette matrix as a live transform, for an
    /// item's particle emitter to ride (an item spawns no rig); the reference folds the emitter's
    /// position through this matrix. `pivot` is model-local Bevy axes.
    pub fn frame_following(kind: BillboardKind, pivot: Vec3, owner: Entity) -> Self {
        Self {
            world_pivot: Vec3::ZERO, // re-seated from the owner before the first facing write
            scale: Vec3::ONE,
            kind,
            scale_anim: None,
            arm_neg_ms: 0,
            gseq_attach_ms: None,
            seq_translation: None,
            placement_rot: Quat::IDENTITY,
            follow: Some(owner),
            local_pivot: pivot,
        }
    }

    #[cfg(test)]
    pub(crate) fn stamp_gseq_for_test(&mut self, ms: u32) {
        self.gseq_attach_ms = Some(ms);
    }

    #[cfg(test)]
    pub(crate) fn gseq_attach_for_test(&self) -> Option<u32> {
        self.gseq_attach_ms
    }

    /// Goes on at `now_ms` from where the card stood at `since_ms`, the span its model frame's
    /// scene stood ([`crate::rig_anim::resume_scene`]): the pulse's attach anchor and the bob's
    /// arm move on, one set while it stood from the standing time. The ms cursors wrap as the
    /// placement's do.
    pub(crate) fn resume_clock(&mut self, since_ms: i64, now_ms: i64) {
        let (since, now) = (since_ms as u32, now_ms as u32);
        // How far `t` moves: from the later of `t` and the standing time, to now (wrapping, as
        // every cursor here does).
        let shift = |t: u32| {
            let from = if t.wrapping_sub(since) as i32 > 0 {
                t
            } else {
                since
            };
            now.wrapping_sub(from)
        };
        if let Some(a) = &mut self.gseq_attach_ms {
            *a = a.wrapping_add(shift(*a));
        }
        let arm = self.arm_neg_ms.wrapping_neg();
        self.arm_neg_ms = arm.wrapping_add(shift(arm)).wrapping_neg();
    }

    /// Arms the first-sequence translation loop (a quest marker's bob) at `arm_ms`, so it opens on
    /// its first key, as the reference arms it when the quest status arrives.
    pub fn with_seq_translation(mut self, anim: Option<BoneScaleAnim>, arm_ms: u32) -> Self {
        self.arm_seq_translation(anim, arm_ms);
        self
    }

    /// Re-arms the loop on a live card: the marker swaps between its low (anim 0) and raised
    /// (anim 190) bob when the unit's overhead name toggles.
    pub fn arm_seq_translation(&mut self, anim: Option<BoneScaleAnim>, arm_ms: u32) {
        if anim.is_some() {
            self.arm_neg_ms = arm_ms.wrapping_neg();
        }
        self.seq_translation = anim;
    }

    /// The entity this card follows. A card is a world root, so a walk over its model's tree (the
    /// self fade, the shade push) recognises it through this, and the visibility authority
    /// (`benilla-scene`'s `model_visibility`) draws it only while this entity is visible.
    pub fn follows(&self) -> Option<Entity> {
        self.follow
    }

    /// Re-seats the card from a fresh `placement` (a quest marker over a moving unit).
    pub fn re_place(&mut self, placement: Transform, local_pivot: Vec3) {
        self.world_pivot = placement.transform_point(local_pivot);
        self.scale = placement.scale;
        self.placement_rot = placement.rotation;
    }

    /// Whether [`Self::re_place`] would leave the card as it is; read through a `Mut` first, so an
    /// unmoved owner does not mark the card changed.
    pub fn is_placed_at(&self, placement: Transform, local_pivot: Vec3) -> bool {
        self.world_pivot == placement.transform_point(local_pivot)
            && self.scale == placement.scale
            && self.placement_rot == placement.rotation
    }
}

/// A bone's rewritten parent matrix, the `flags & 0x7` arm, taken before its own TRS and the
/// `& 0x78` billboard switch, which still runs. `root` is the model's frame `[model+0xfc]` (a
/// rider's seat anchor), `pivot` the bone's bind local translation. The tail
/// `T' = pivotWorld − piv·newBasis` keeps where the animated parent carried the bone and drops only
/// its orientation, so a mount carries its rider without rocking them. The reference's row K is our
/// column K, both the image of basis vector K.
pub(crate) fn parent_arm_matrix(
    arm: benilla_formats::ParentArm,
    parent: Affine3A,
    root: Affine3A,
    pivot: Vec3,
) -> Affine3A {
    use benilla_formats::ParentBasis;
    // The reference's unit guard: a degenerate axis is left as it is.
    const UNIT_EPS: f32 = 1.0 / (1 << 22) as f32;
    // The ratio leg's own constant, not the unit eps above.
    const RATIO_EPS: f32 = 1e-5;
    let (p, r) = (parent.matrix3, root.matrix3);
    let per_axis = |f: &dyn Fn(usize) -> Vec3A| Mat3A::from_cols(f(0), f(1), f(2));
    let matrix3 = match arm.basis {
        ParentBasis::Keep => p,
        // `flags & 6 == 2`, ignore parent scale: unit-length axes, directions kept.
        ParentBasis::UnitNormalize => per_axis(&|k| {
            let len = p.col(k).length();
            if len > UNIT_EPS {
                p.col(k) / len
            } else {
                p.col(k)
            }
        }),
        // `flags & 6 == 4`, ignore parent rotation: the root's direction at the parent's length.
        ParentBasis::RootDirection => per_axis(&|k| {
            let rl2 = r.col(k).length_squared();
            let ratio = if rl2 <= RATIO_EPS {
                1.0
            } else {
                p.col(k).length() / rl2.sqrt()
            };
            r.col(k) * ratio
        }),
        // `flags & 6 == 6`, ignore parent rotation and scale: the root basis outright.
        ParentBasis::RootBasis => r,
    };
    Affine3A {
        matrix3,
        // `flags & 1` takes the root's own origin; otherwise the pivot-preserving tail.
        translation: if arm.ignore_translate {
            root.translation
        } else {
            parent.transform_point3a(pivot.into()) - matrix3 * Vec3A::from(pivot)
        },
    }
}

/// The rebuilt orientation for a billboard of `kind`, for cards and joints alike; `kept_rot` is
/// the pre-billboard rotation a lock arm keeps its axis from. `bx/by/bz` are the bone's WoW axes
/// after the replacement, and Bevy local X/Y/Z maps onto `−by`/`bz`/`−bx`.
pub fn billboard_basis(
    kind: BillboardKind,
    kept_rot: Quat,
    fwd: Vec3,
    right: Vec3,
    up: Vec3,
) -> Quat {
    let (bx, by, bz) = match kind {
        // Spherical (`0x08`): X toward the viewer, Y screen-right, Z screen-up.
        BillboardKind::Spherical => (-fwd, right, up),
        // Lock-Z (`0x40`, the `?` marker): keep the authored Z, rebuild the in-plane pair.
        // `Y = Fwd × Z`, as the other order mirrors the model, and it agrees with the spherical
        // arm at a level camera. Looking along Z degenerates the cross: Y holds screen-right.
        BillboardKind::LockZ => {
            let bz = (kept_rot * Vec3::Y).normalize_or(Vec3::Y);
            let by = fwd.cross(bz).try_normalize().unwrap_or(right);
            let bx = by.cross(bz);
            (bx, by, bz)
        }
        // Lock-X/Y: lock-Z's structure per kept axis, the cyclically previous axis taking
        // `Fwd × kept` and the third completing the right-handed WoW triple. Their in-plane sign
        // follows lock-Z's by analogy, not from the reference.
        BillboardKind::LockX => {
            let bx = (kept_rot * -Vec3::Z).normalize_or(-fwd);
            let bz = fwd.cross(bx).try_normalize().unwrap_or(up);
            let by = bz.cross(bx);
            (bx, by, bz)
        }
        BillboardKind::LockY => {
            let by = (kept_rot * -Vec3::X).normalize_or(right);
            let bx = fwd.cross(by).try_normalize().unwrap_or(-fwd);
            let bz = bx.cross(by);
            (bx, by, bz)
        }
    };
    Quat::from_mat3(&Mat3::from_cols(-by, bz, -bx))
}

/// The billboard placement pass: PostUpdate, after the animate and before visibility,
/// so placement reads this frame's pose. Card re-seaters (the quest markers) order before it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct BillboardPlace;

/// Faces each card to the camera about its pivot and applies its scale pulse, first re-seating a
/// following card from its owner, or despawning it with the owner. Cards are world roots, so the
/// direct `GlobalTransform` write is exact. A `Visibility` write here would be lost: this set is
/// not ordered before visibility propagation, and `benilla-scene`'s `model_visibility` owns it.
/// Then each model frame's cards, to that frame's camera ([`face_frame_cards`]).
#[allow(clippy::type_complexity)] // the card tuple, commented inline
pub(crate) fn face_billboards(
    commands: ParallelCommands,
    time: Res<Time>,
    cam: Query<&GlobalTransform, With<WorldCamera>>,
    owners: Query<&GlobalTransform, (Without<WorldCamera>, Without<BillboardCard>)>,
    (scene, mut bodies): (
        crate::scene_draw::SceneShown,
        Local<crate::scene_draw::BodyVerdicts>,
    ),
    mut cards: Query<
        (
            Entity,
            &mut BillboardCard,
            &mut Transform,
            &mut GlobalTransform,
            // Read for the trace probe below (the tag's low bits are the card's render alpha).
            Option<&bevy::mesh::MeshTag>,
            // This frame's draw verdict: the model `Visibility` authority runs in `Update`.
            Ref<Visibility>,
        ),
        // A model frame's cards face its own camera, not the world's.
        (
            crate::view::SceneObject,
            Without<crate::scene_list::FrameSceneMember>,
        ),
    >,
    mut frames: FrameCards,
) {
    let elapsed_ms = time.elapsed().as_millis() as u32;
    if let Ok(cam_tf) = cam.single() {
        face_world_cards(
            &commands,
            &owners,
            (&scene, &mut bodies),
            &mut cards,
            cam_tf,
            elapsed_ms,
        );
    }
    // After the world's, as the frame's own walk follows the world's: its despawns land after
    // the world's at the same sync point (`frames.commands` is applied after `commands`).
    face_frame_cards(&mut frames, elapsed_ms);
}

/// The world's cards (see [`face_billboards`]), faced to the world camera on the compute pool.
#[allow(clippy::type_complexity)] // face_billboards' own params
fn face_world_cards(
    commands: &ParallelCommands,
    owners: &Query<&GlobalTransform, (Without<WorldCamera>, Without<BillboardCard>)>,
    (scene, bodies): (
        &crate::scene_draw::SceneShown,
        &mut Local<crate::scene_draw::BodyVerdicts>,
    ),
    cards: &mut Query<
        (
            Entity,
            &mut BillboardCard,
            &mut Transform,
            &mut GlobalTransform,
            Option<&bevy::mesh::MeshTag>,
            Ref<Visibility>,
        ),
        (
            crate::view::SceneObject,
            Without<crate::scene_list::FrameSceneMember>,
        ),
    >,
    cam_tf: &GlobalTransform,
    elapsed_ms: u32,
) {
    let (fwd, right, up) = (*cam_tf.forward(), *cam_tf.right(), *cam_tf.up());
    bodies.begin();
    let bodies = &*bodies;
    // Each card writes only itself and reads its owner's frame, so the ~7,700 of a city run on the
    // compute pool; an orphan's despawn goes through the parallel command queue.
    cards
        .par_iter_mut()
        .for_each(|(entity, mut card, mut tf, mut global, tag, vis)| {
            if let Some(owner) = card.follow {
                match owners.get(owner) {
                    Ok(gt) => {
                        // Hidden, as below, the seat moving or not: a doodad card's own verdict reads
                        // its place, which lags only its bone's sway while hidden, and a unit or
                        // GameObject card's verdict never reads it.
                        let hidden = *vis == Visibility::Hidden && card.gseq_attach_ms.is_some();
                        if hidden && !vis.is_changed() {
                            return;
                        }
                        // A card of a model no view and no shadow map takes waits with its bones
                        // (`0x821a20` turns the linked models' alone), and is placed on the frame
                        // the cull takes the model again.
                        if card.gseq_attach_ms.is_some()
                            && !bodies.of(owner, || scene.judge(owner)).taken
                        {
                            return;
                        }
                        let pivot = card.local_pivot;
                        let placement = gt.compute_transform();
                        if !card.is_placed_at(placement, pivot) {
                            card.re_place(placement, pivot);
                        }
                        // The `card` trace (`WOW_MOVE_TRACE`, ~2 Hz): each following card's place,
                        // scale and alpha, the three causes of an invisible card. `enabled_for`, so
                        // `WOW_MOVE_TRACE_TAGS` drops this busiest tag cheaply.
                        if benilla_assets::trace::enabled_for("card") && elapsed_ms % 512 < 20 {
                            benilla_assets::trace::line(
                                "card",
                                &format!(
                                    "card={entity} owner={owner} scale={:.3?} a={:.2} pivot={:.2?}",
                                    card.scale,
                                    tag.map_or(-1.0, |t| crate::mesh_tag::alpha_of(t.0)),
                                    card.world_pivot
                                ),
                            );
                        }
                    }
                    Err(_) => {
                        commands.command_scope(|mut c| {
                            c.entity(entity).despawn();
                        });
                        return;
                    }
                }
            } else {
                // A hidden fixed card is not drawn, and the reference animates only the frame's
                // worklist: its pose waits, and is placed on the frame its `Visibility` flips. Its
                // first pass still runs, which stamps the attach anchor below.
                let hidden = *vis == Visibility::Hidden && card.gseq_attach_ms.is_some();
                if hidden {
                    return;
                }
            }
            // The gseq attach anchor, stamped on the first placement pass (model `+0x68`). Written
            // once: a `get_or_insert` through the `Mut` would mark the card changed every frame.
            let attach_ms = match card.gseq_attach_ms {
                Some(ms) => ms,
                None => {
                    card.gseq_attach_ms = Some(elapsed_ms);
                    elapsed_ms
                }
            };
            let card = &*card;
            let rotation = billboard_basis(card.kind, card.placement_rot, fwd, right, up);
            // The global-sequence scale pulse on the instance's anchored cursor, `sceneNow − attach`.
            let pulse = card.scale_anim.as_ref().map_or(Vec3::ONE, |a| {
                Vec3::from_array(a.sample(elapsed_ms.wrapping_sub(attach_ms)))
            });
            // The armed bob on the arm cursor `elapsed − arm_ms`, turned and sized by the placement.
            let bob = card.seq_translation.as_ref().map_or(Vec3::ZERO, |a| {
                card.placement_rot
                    * (Vec3::from_array(a.sample(elapsed_ms.wrapping_add(card.arm_neg_ms)))
                        * card.scale)
            });
            let placed = Transform {
                translation: card.world_pivot + bob,
                rotation,
                scale: card.scale * pulse,
            };
            // The local takes no change mark: the global written below is the pose.
            if *tf != placed {
                *tf.bypass_change_detection() = placed;
            }
            // Past the animate, which places no card: this write is what renders.
            let placed_global = GlobalTransform::from(placed);
            if *global != placed_global {
                *global = placed_global;
            }
        });
}

/// Turns one of a model frame's cards to its camera's basis about its pivot, with its scale pulse
/// and armed bob: the placement the world's pass writes in its own loop. The world's keeps its
/// text there because a call costs it: with this function called per card, the city's 7,700
/// cards took 0.405 ms a frame against main's 0.341 ms (median, play profile, 8 cores), and with
/// the text in the loop 0.331 ms, the same cards placed the same.
fn place_card(
    card: &mut Mut<'_, BillboardCard>,
    tf: &mut Mut<'_, Transform>,
    global: &mut Mut<'_, GlobalTransform>,
    elapsed_ms: u32,
    (fwd, right, up): (Vec3, Vec3, Vec3),
) {
    // The gseq attach anchor, stamped on the first placement pass (model `+0x68`). Written
    // once: a `get_or_insert` through the `Mut` would mark the card changed every frame.
    let attach_ms = match card.gseq_attach_ms {
        Some(ms) => ms,
        None => {
            card.gseq_attach_ms = Some(elapsed_ms);
            elapsed_ms
        }
    };
    let card = &*card;
    let rotation = billboard_basis(card.kind, card.placement_rot, fwd, right, up);
    // The global-sequence scale pulse on the instance's anchored cursor, `sceneNow − attach`.
    let pulse = card.scale_anim.as_ref().map_or(Vec3::ONE, |a| {
        Vec3::from_array(a.sample(elapsed_ms.wrapping_sub(attach_ms)))
    });
    // The armed bob on the arm cursor `elapsed − arm_ms`, turned and sized by the placement.
    let bob = card.seq_translation.as_ref().map_or(Vec3::ZERO, |a| {
        card.placement_rot
            * (Vec3::from_array(a.sample(elapsed_ms.wrapping_add(card.arm_neg_ms))) * card.scale)
    });
    let placed = Transform {
        translation: card.world_pivot + bob,
        rotation,
        scale: card.scale * pulse,
    };
    // The local takes no change mark: the global written below is the pose.
    if **tf != placed {
        *tf.bypass_change_detection() = placed;
    }
    // Past the animate, which places no card: this write is what renders.
    let placed_global = GlobalTransform::from(placed);
    if **global != placed_global {
        **global = placed_global;
    }
}

/// A model frame's cards and what places them: the cameras drawing their layers and their owners.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct FrameCards<'w, 's> {
    commands: Commands<'w, 's>,
    #[allow(clippy::type_complexity)]
    cams: Query<
        'w,
        's,
        (
            &'static GlobalTransform,
            &'static bevy::camera::visibility::RenderLayers,
            &'static Camera,
        ),
        (Without<WorldCamera>, Without<BillboardCard>),
    >,
    owners: Query<'w, 's, &'static GlobalTransform, (Without<Camera>, Without<BillboardCard>)>,
    #[allow(clippy::type_complexity)]
    cards: Query<
        'w,
        's,
        (
            Entity,
            &'static mut BillboardCard,
            &'static mut Transform,
            &'static mut GlobalTransform,
            &'static bevy::camera::visibility::RenderLayers,
            Option<&'static crate::rig_anim::SceneStopped>,
        ),
        (
            crate::view::SceneObject,
            With<crate::scene_list::FrameSceneMember>,
        ),
    >,
}

/// Faces a model frame's cards to that frame's camera, the camera drawing their layer: a frame
/// draws its own scene with its own camera (`0x960280` → `0x95ff39`), and the frame's cards are
/// placed against it with the world's placement. The frame draws every model in its scene, so
/// no world cull holds a card back; an owner gone takes its card with it. A step of
/// [`face_billboards`], not a system of its own: with no frame open it costs an empty query, not
/// a dispatch and a sync point a frame.
fn face_frame_cards(frames: &mut FrameCards, elapsed_ms: u32) {
    let FrameCards {
        commands,
        cams,
        owners,
        cards,
    } = frames;
    for (entity, mut card, mut tf, mut global, layers, stopped) in cards {
        let Some((cam, _, _)) = cams
            .iter()
            .find(|(_, l, c)| c.is_active && l.intersects(layers))
        else {
            continue;
        };
        if let Some(owner) = card.follow {
            let Ok(gt) = owners.get(owner) else {
                commands.entity(entity).despawn();
                continue;
            };
            let pivot = card.local_pivot;
            let placement = gt.compute_transform();
            if !card.is_placed_at(placement, pivot) {
                card.re_place(placement, pivot);
            }
        }
        let basis = (*cam.forward(), *cam.right(), *cam.up());
        // A frame's scene that stands (a hidden pane's, a round portrait's) places its cards at
        // the time it stood: a still's pulse and bob hold their first frame, a hidden pane's
        // where they stopped.
        let at = stopped.map_or(elapsed_ms, |s| s.since_ms() as u32);
        place_card(&mut card, &mut tf, &mut global, at, basis);
    }
}

/// Registers the [`BillboardPlace`] pass; the model spawn sites spawn cards, in Update.
pub struct BillboardPlugin;

impl Plugin for BillboardPlugin {
    fn build(&self, app: &mut App) {
        // The set holds the ordering, so the particle and ribbon sims other plugins add get it too.
        use crate::schedule::{SceneStep, SkyDraw};
        app.configure_sets(
            PostUpdate,
            (
                BillboardPlace
                    // The scene render's animate (`0x821a20` at `0x79ac13`): the faced cards, the
                    // effects on the joints, the camera-anchored sky.
                    .in_set(crate::schedule::WorldWork::Scene)
                    .after(bevy::transform::TransformSystems::Propagate)
                    .before(crate::scene_draw::ViewFill),
                (
                    SceneStep::Pose,
                    SceneStep::Effects,
                    SceneStep::Sky,
                    SceneStep::Draw,
                )
                    .chain()
                    .in_set(BillboardPlace),
                (
                    SkyDraw::Stars,
                    SkyDraw::Sun,
                    SkyDraw::Moons,
                    SkyDraw::Dome,
                    SkyDraw::Clouds,
                    SkyDraw::Skybox,
                )
                    .chain()
                    .in_set(SceneStep::Sky),
            ),
        )
        // The cards on a bone's anchor read the frame the animate left there.
        .add_systems(PostUpdate, face_billboards.in_set(SceneStep::Pose));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_assets::BillboardInfo;

    /// The R14 pauldron's spikes run along WoW −Z (`seamswing`), Bevy −Y: a spherical billboard
    /// points them screen-down from every camera and discards the pre-billboard rotation, so the
    /// wearer's shoulder yaw never reaches them.
    #[test]
    fn a_spike_along_its_bone_axis_points_screen_down_from_every_angle() {
        let spike_local = Vec3::NEG_Y;
        for (yaw, pitch) in [
            (0.0, 0.0),
            (0.7, 0.0),
            (2.4, 0.0),
            (-1.9, 0.0),
            (std::f32::consts::PI, 0.0),
            (0.0, 0.5),
            (1.2, -0.6),
            (-2.8, 0.9),
        ] {
            let cam =
                Transform::from_rotation(Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch));
            let (fwd, right, up) = (*cam.forward(), *cam.right(), *cam.up());
            for kept in [
                Quat::IDENTITY,
                Quat::from_rotation_y(1.1),
                Quat::from_rotation_x(-0.8),
                Quat::from_rotation_z(2.2),
            ] {
                let got =
                    billboard_basis(BillboardKind::Spherical, kept, fwd, right, up) * spike_local;
                assert!(
                    got.distance(-up) < 1e-5,
                    "spike must point screen-down, not sweep: cam yaw {yaw} pitch {pitch}, \
                     kept {kept:?} → {got:?}, expected {:?}",
                    -up
                );
            }
        }
    }

    #[test]
    fn following_card_rides_its_owner_and_dies_with_it() {
        let mut app = App::new();
        app.init_resource::<Time>();
        app.add_systems(Update, face_billboards);
        app.world_mut().spawn((
            crate::view::WorldCamera,
            GlobalTransform::from_translation(Vec3::new(0.0, 0.0, 10.0)),
        ));
        let owner = app
            .world_mut()
            .spawn(GlobalTransform::from_translation(Vec3::new(5.0, 0.0, 0.0)))
            .id();
        let info = BillboardInfo {
            bone: 0,
            pivot: Vec3::new(0.0, 1.7, 0.0), // the brazier-bowl height, model-local Bevy frame
            kind: BillboardKind::Spherical,
            scale_anim: None,
            seq_translations: vec![],
        };
        let card = app
            .world_mut()
            .spawn((BillboardCard::following(&info, owner), Transform::IDENTITY))
            .id();
        app.update();
        let tf = app.world().entity(card).get::<Transform>().unwrap();
        assert_eq!(
            tf.translation,
            Vec3::new(5.0, 1.7, 0.0),
            "owner translation + authored pivot — not the model origin"
        );
        app.world_mut().entity_mut(owner).despawn();
        app.update();
        assert!(
            app.world().get_entity(card).is_err(),
            "card despawns with its owner"
        );
    }

    /// The joint's `GlobalSeqDrive` carries the twinkle; only a rigless card samples its own.
    #[test]
    fn joint_lane_takes_the_twinkle_from_the_joint_alone() {
        let mut app = App::new();
        app.init_resource::<Time>();
        app.add_systems(Update, face_billboards);
        app.world_mut().spawn((
            crate::view::WorldCamera,
            GlobalTransform::from_translation(Vec3::new(0.0, 0.0, 10.0)),
        ));
        let info = BillboardInfo {
            bone: 0,
            pivot: Vec3::ZERO,
            kind: BillboardKind::Spherical,
            scale_anim: Some(BoneScaleAnim {
                duration_ms: 1000,
                interp: false,
                keys: vec![(0, [2.0, 2.0, 2.0])],
            }),
            seq_translations: vec![],
        };
        // The joint as the rig composes it: twinkle ×2 × parent flare ×3 = 6; sampling the
        // track again would render ×12.
        let joint = app
            .world_mut()
            .spawn(GlobalTransform::from(Transform::from_scale(Vec3::splat(
                6.0,
            ))))
            .id();
        let joint_card = app
            .world_mut()
            .spawn((
                BillboardCard::following_joint(&info, joint),
                Transform::IDENTITY,
            ))
            .id();
        let anchor = app.world_mut().spawn(GlobalTransform::IDENTITY).id();
        let rigless_card = app
            .world_mut()
            .spawn((BillboardCard::following(&info, anchor), Transform::IDENTITY))
            .id();
        app.update();
        let scale = |e: Entity| app.world().entity(e).get::<Transform>().unwrap().scale;
        assert_eq!(
            scale(joint_card),
            Vec3::splat(6.0),
            "joint lane: the composed joint scale, once — no self-sample on top"
        );
        assert_eq!(
            scale(rigless_card),
            Vec3::splat(2.0),
            "rigless lane: the card's own sampler still runs"
        );
    }

    /// `World\Goober\G_HolyLightWell.m2` bone 0 is a lock-Z card whose sequence scale track
    /// (`m2anim`, WoW axes) holds `(8.808, 8.808, 37.560)` through its Stand loop; it reaches the
    /// card only through the joint, and stands the 0.12 yd card 4.51 yd tall.
    #[test]
    fn a_card_keeps_its_bones_non_uniform_scale() {
        // WoW axes permuted to Bevy as the clip builder does: Bevy Y is WoW Z, the long axis.
        const WOW: [f32; 3] = [8.808, 8.808, 37.560];
        let bevy_scale = Vec3::new(WOW[1], WOW[2], WOW[0]);
        // The card's authored span (`m2batch`): 0.18 yd across, 0.12 yd tall, in the YZ plane.
        const CARD_H_YD: f32 = 0.12;

        let mut app = App::new();
        app.init_resource::<Time>();
        app.add_systems(Update, face_billboards);
        app.world_mut().spawn((
            crate::view::WorldCamera,
            GlobalTransform::from_translation(Vec3::new(0.0, 0.0, 10.0)),
        ));
        let info = BillboardInfo {
            bone: 0,
            pivot: Vec3::ZERO,
            kind: BillboardKind::LockZ,
            scale_anim: None, // a sequence track: the joint is its only carrier
            seq_translations: vec![],
        };
        let joint = app
            .world_mut()
            .spawn(GlobalTransform::from(Transform::from_scale(bevy_scale)))
            .id();
        let card = app
            .world_mut()
            .spawn((
                BillboardCard::following_joint(&info, joint),
                Transform::IDENTITY,
            ))
            .id();
        app.update();
        let tf = *app.world().entity(card).get::<Transform>().unwrap();
        assert_eq!(
            tf.scale, bevy_scale,
            "the joint's per-axis scale reaches the card whole — not `splat(scale.x)`"
        );
        let shaft_yd = tf.scale.y * CARD_H_YD;
        assert!(
            (shaft_yd - 4.507).abs() < 0.01,
            "the shaft stands 4.51 yd out of the well, not the 1.06 yd the x-collapse rendered \
             (got {shaft_yd:.3} yd)"
        );
    }

    /// A card re-faced to a turning camera writes its global directly and its local without a
    /// change mark, as the card's own step places it.
    #[test]
    fn a_refaced_card_leaves_its_local_unmarked() {
        #[derive(Resource, Default)]
        struct Marks {
            local: u32,
            global: u32,
        }
        fn probe(
            cards: Query<(Ref<Transform>, Ref<GlobalTransform>), With<BillboardCard>>,
            mut marks: ResMut<Marks>,
        ) {
            for (local, global) in &cards {
                marks.local += u32::from(local.is_changed());
                marks.global += u32::from(global.is_changed());
            }
        }
        let mut app = App::new();
        app.init_resource::<Time>();
        app.init_resource::<Marks>();
        app.add_systems(Update, (face_billboards, probe).chain());
        let cam = app
            .world_mut()
            .spawn((crate::view::WorldCamera, GlobalTransform::IDENTITY))
            .id();
        let root = app
            .world_mut()
            .spawn(GlobalTransform::from_translation(Vec3::new(3.0, 1.5, 0.0)))
            .id();
        app.world_mut().spawn((
            BillboardCard::frame_following(BillboardKind::Spherical, Vec3::ZERO, root),
            Transform::IDENTITY,
        ));
        // The spawn frames mark both; count from the first turn on.
        app.update();
        app.update();
        *app.world_mut().resource_mut::<Marks>() = Marks::default();
        for turn in 1..=3u8 {
            *app.world_mut().get_mut::<GlobalTransform>(cam).unwrap() = GlobalTransform::from(
                Transform::from_rotation(Quat::from_rotation_y(0.3 * f32::from(turn))),
            );
            app.update();
        }
        let marks = app.world().resource::<Marks>();
        assert_eq!(marks.global, 3, "each turn re-faces the card");
        assert_eq!(marks.local, 0, "the local is written without a change mark");
    }

    #[test]
    fn a_new_card_is_placed() {
        use benilla_assets::coords::wow_to_bevy;
        let mut app = App::new();
        app.init_resource::<Time>();
        app.add_systems(Update, face_billboards);
        app.world_mut()
            .spawn((crate::view::WorldCamera, GlobalTransform::IDENTITY));
        app.update();
        app.update();
        let root = app
            .world_mut()
            .spawn(GlobalTransform::from_translation(Vec3::new(3.0, 1.5, 0.0)))
            .id();
        app.update();
        let pivot = wow_to_bevy([-0.012, 0.162, -0.060]);
        let frame = app
            .world_mut()
            .spawn((
                BillboardCard::frame_following(BillboardKind::Spherical, pivot, root),
                Transform::IDENTITY,
            ))
            .id();
        app.update();
        let tf = *app.world().entity(frame).get::<Transform>().unwrap();
        let pivot_world = Vec3::new(3.0, 1.5, 0.0) + pivot;
        assert!(
            (tf.translation - pivot_world).length() < 1e-5,
            "a new card sits at its pivot, not at the origin: {:?}",
            tf.translation
        );
    }

    /// A model frame's card faces its frame's camera, so the world's pass leaves it where it is,
    /// beside a world card of the same owner that it places.
    #[test]
    fn the_worlds_card_pass_leaves_a_frame_scenes_card() {
        use benilla_assets::coords::wow_to_bevy;
        let mut app = App::new();
        app.init_resource::<Time>();
        app.add_systems(Update, face_billboards);
        app.world_mut()
            .spawn((crate::view::WorldCamera, GlobalTransform::IDENTITY));
        app.update();
        let root = app
            .world_mut()
            .spawn(GlobalTransform::from_translation(Vec3::new(3.0, 1.5, 0.0)))
            .id();
        let pivot = wow_to_bevy([-0.012, 0.162, -0.060]);
        let card = |app: &mut App| {
            app.world_mut()
                .spawn((
                    BillboardCard::frame_following(BillboardKind::Spherical, pivot, root),
                    Transform::IDENTITY,
                ))
                .id()
        };
        let world = card(&mut app);
        let frame = card(&mut app);
        app.world_mut()
            .entity_mut(frame)
            .insert(crate::scene_list::FrameSceneMember);
        app.update();
        let at = |e: Entity| {
            app.world()
                .entity(e)
                .get::<Transform>()
                .unwrap()
                .translation
        };
        assert!(
            (at(world) - (Vec3::new(3.0, 1.5, 0.0) + pivot)).length() < 1e-5,
            "the world's card is placed: {:?}",
            at(world)
        );
        assert_eq!(
            at(frame),
            Vec3::ZERO,
            "the frame's card is not the world's to place"
        );
    }

    /// A frame draws its scene with its own camera (`0x960280` → `0x95ff39`), so a frame's card
    /// is seated on its owner and turned to the camera drawing its layer, with the world's
    /// placement: a card under a frame camera turned a quarter from the world's faces that camera,
    /// and the world's card beside it still faces the world's. A frame card no active camera draws
    /// is left alone, and one whose owner is gone goes with it.
    #[test]
    fn a_frames_card_faces_its_frames_camera_with_the_worlds_placement() {
        use bevy::camera::visibility::RenderLayers;
        let mut app = App::new();
        app.init_resource::<Time>();
        app.add_systems(Update, face_billboards);
        app.world_mut()
            .spawn((crate::view::WorldCamera, GlobalTransform::IDENTITY));
        let turned = Transform::from_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
        let layer = RenderLayers::layer(9);
        app.world_mut().spawn((
            Camera::default(),
            GlobalTransform::from(turned),
            layer.clone(),
        ));
        let at = Vec3::new(3.0, 1.5, 0.0);
        let root = app
            .world_mut()
            .spawn(GlobalTransform::from_translation(at))
            .id();
        let card = |app: &mut App, layers: Option<RenderLayers>| {
            let mut e = app.world_mut().spawn((
                BillboardCard::frame_following(BillboardKind::Spherical, Vec3::ZERO, root),
                Transform::IDENTITY,
            ));
            if let Some(l) = layers {
                e.insert((l, crate::scene_list::FrameSceneMember));
            }
            e.id()
        };
        let world = card(&mut app, None);
        let frame = card(&mut app, Some(layer));
        let undrawn = card(&mut app, Some(RenderLayers::layer(10)));
        app.update();
        let tf = |app: &App, e: Entity| *app.world().entity(e).get::<Transform>().unwrap();
        let face = |cam: Transform| {
            billboard_basis(
                BillboardKind::Spherical,
                Quat::IDENTITY,
                *cam.forward(),
                *cam.right(),
                *cam.up(),
            )
        };
        assert!(tf(&app, frame).translation.distance(at) < 1e-5);
        // The same turn, either sign: `angle_between`'s acos is too coarse in f32 near zero.
        let same = |a: Quat, b: Quat| a.dot(b).abs() > 1.0 - 1e-5;
        assert!(same(tf(&app, frame).rotation, face(turned)));
        assert!(same(tf(&app, world).rotation, face(Transform::IDENTITY)));
        assert!(!same(face(turned), face(Transform::IDENTITY)));
        assert_eq!(tf(&app, undrawn), Transform::IDENTITY, "no camera draws it");
        app.world_mut().despawn(root);
        app.update();
        assert!(app.world().get_entity(frame).is_err(), "its owner took it");
    }

    /// The R14 PVP shoulder (`LShoulder_Mail_PVPAlliance_C_01`): billboard bone 1's pivot and its
    /// sparkle emitter, raw WoW axes. The emitter rides `pivot + camBasis·(position − pivot)`, so
    /// the sparkle sits 0.24 yd behind the pivot along the view axis from any camera.
    #[test]
    fn an_item_emitters_billboard_frame_puts_it_behind_the_pivot() {
        use benilla_assets::coords::wow_to_bevy;
        const PIVOT: [f32; 3] = [-0.012, 0.162, -0.060];
        const EMITTER: [f32; 3] = [-0.252, 0.178, -0.046];
        // What `spawn_emitter`'s pivot rebase stores: the chain offset, raw WoW axes.
        let local = wow_to_bevy([
            EMITTER[0] - PIVOT[0],
            EMITTER[1] - PIVOT[1],
            EMITTER[2] - PIVOT[2],
        ]);

        let mut app = App::new();
        app.init_resource::<Time>();
        app.add_systems(Update, face_billboards);
        let cam = app
            .world_mut()
            .spawn((crate::view::WorldCamera, GlobalTransform::IDENTITY))
            .id();
        let root = app
            .world_mut()
            .spawn(GlobalTransform::from_translation(Vec3::new(3.0, 1.5, 0.0)))
            .id();
        let frame = app
            .world_mut()
            .spawn((
                BillboardCard::frame_following(BillboardKind::Spherical, wow_to_bevy(PIVOT), root),
                Transform::IDENTITY,
            ))
            .id();

        // Camera 1: the Bevy default, looking down −Z, so away from the viewer is −Z.
        app.update();
        let tf = *app.world().entity(frame).get::<Transform>().unwrap();
        let pivot_world = Vec3::new(3.0, 1.5, 0.0) + wow_to_bevy(PIVOT);
        assert!(
            (tf.translation - pivot_world).length() < 1e-5,
            "the frame sits AT the billboard pivot — the rotation swap keeps it fixed"
        );
        let sparkle = tf.transform_point(local) - pivot_world;
        assert!(
            (sparkle.z + 0.240).abs() < 2e-3,
            "0.24 yd along the view axis, away from the viewer: {sparkle:?}"
        );
        assert!(
            sparkle.truncate().length() < 0.025,
            "…and all but ~2 cm of the offset is in that one axis: {sparkle:?}"
        );

        // Camera 2: a quarter turn. The offset follows the camera; a rest pose would not move.
        app.world_mut()
            .entity_mut(cam)
            .insert(GlobalTransform::from(Transform::from_rotation(
                Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            )));
        app.update();
        let turned = app
            .world()
            .entity(frame)
            .get::<Transform>()
            .unwrap()
            .transform_point(local)
            - pivot_world;
        assert!(
            (turned.x + 0.240).abs() < 2e-3 && turned.z.abs() < 0.025,
            "the same 0.24 yd, now along the new view axis: {turned:?}"
        );
    }

    /// A card tagged `ExteriorScene` keeps the cull's `Hidden`, and is still placed.
    #[test]
    fn the_exterior_cull_owns_a_tagged_cards_visibility() {
        let mut app = App::new();
        app.init_resource::<Time>();
        app.add_systems(Update, face_billboards);
        app.world_mut().spawn((
            crate::view::WorldCamera,
            GlobalTransform::from_translation(Vec3::new(0.0, 0.0, 10.0)),
        ));
        // A visible owner, whose verdict must not reach a card the cull has hidden.
        let owner = app
            .world_mut()
            .spawn((
                GlobalTransform::from_translation(Vec3::new(5.0, 0.0, 0.0)),
                Visibility::Inherited,
            ))
            .id();
        let info = BillboardInfo {
            bone: 0,
            pivot: Vec3::new(0.0, 1.7, 0.0),
            kind: BillboardKind::Spherical,
            scale_anim: None,
            seq_translations: vec![],
        };
        let card = app
            .world_mut()
            .spawn((
                BillboardCard::following(&info, owner),
                Transform::IDENTITY,
                // The cull has already hidden it: no window admits this model.
                Visibility::Hidden,
                crate::wmo_portal::ExteriorScene,
            ))
            .id();
        app.update();
        assert_eq!(
            *app.world().entity(card).get::<Visibility>().unwrap(),
            Visibility::Hidden,
            "the cull's verdict must survive the owner mirror"
        );
        assert_eq!(
            app.world()
                .entity(card)
                .get::<Transform>()
                .unwrap()
                .translation,
            Vec3::new(5.0, 1.7, 0.0),
            "standing down from the visibility write must not stop the card being PLACED"
        );
    }

    /// Each `flags & 0x6` leg is asserted on what defines it, axis lengths for scale and axis
    /// directions for rotation, so a leg doing another's job fails; then the pivot-preserving tail.
    #[test]
    fn the_parent_arm_legs_match_their_byte_definitions() {
        use benilla_formats::{ParentArm, ParentBasis};
        let pivot = Vec3::new(0.0, 2.0, 0.0);
        let parent = Affine3A::from_scale_rotation_translation(
            Vec3::new(1.0, 2.0, 4.0),
            Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
            Vec3::new(7.0, 0.0, 0.0),
        );
        let root = Affine3A::from_scale_rotation_translation(
            Vec3::splat(3.0),
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            Vec3::new(0.0, 5.0, 0.0),
        );
        let arm = |basis| ParentArm {
            ignore_translate: false,
            basis,
        };
        let axis_len = |m: Affine3A, k: usize| m.matrix3.col(k).length();
        let axis_dir = |m: Affine3A, k: usize| Vec3::from(m.matrix3.col(k).normalize());

        let keep = parent_arm_matrix(arm(ParentBasis::Keep), parent, root, pivot);
        assert!(keep.matrix3.abs_diff_eq(parent.matrix3, 1e-5));

        let unit = parent_arm_matrix(arm(ParentBasis::UnitNormalize), parent, root, pivot);
        for k in 0..3 {
            assert!((axis_len(unit, k) - 1.0).abs() < 1e-5, "axis {k} unit");
            assert!(
                axis_dir(unit, k).dot(axis_dir(parent, k)) > 0.9999,
                "axis {k} keeps the parent's direction"
            );
        }

        let ratio = parent_arm_matrix(arm(ParentBasis::RootDirection), parent, root, pivot);
        for k in 0..3 {
            assert!(
                (axis_len(ratio, k) - axis_len(parent, k)).abs() < 1e-4,
                "axis {k} keeps the parent's magnitude"
            );
            assert!(
                axis_dir(ratio, k).dot(axis_dir(root, k)) > 0.9999,
                "axis {k} takes the root's direction"
            );
        }

        let full = parent_arm_matrix(arm(ParentBasis::RootBasis), parent, root, pivot);
        assert!(full.matrix3.abs_diff_eq(root.matrix3, 1e-5));

        // The tail: every leg lands the bind translation where the animated parent carried it.
        let want = parent.transform_point3a(pivot.into());
        for m in [keep, unit, ratio, full] {
            let landed = m.transform_point3a(pivot.into());
            assert!((landed - want).length() < 1e-4, "pivot preserved: {landed}");
        }

        // `flags & 1` instead places the bone at the model root's own origin.
        let moved = parent_arm_matrix(
            ParentArm {
                ignore_translate: true,
                basis: ParentBasis::RootBasis,
            },
            parent,
            root,
            pivot,
        );
        assert!((Vec3::from(moved.translation) - Vec3::new(0.0, 5.0, 0.0)).length() < 1e-5);
    }

    /// Armed at t=0 and sampled at the loop's midpoint, the card sits at the middle key's offset.
    #[test]
    fn armed_seq_translation_bobs_the_card() {
        let mut app = App::new();
        app.init_resource::<Time>();
        app.add_systems(Update, face_billboards);
        // A camera straight ahead: the facing rotation is identity, isolating the bob.
        app.world_mut().spawn((
            crate::view::WorldCamera,
            GlobalTransform::from_translation(Vec3::new(0.0, 0.0, 10.0)),
        ));
        let bob = BoneScaleAnim {
            duration_ms: 1000,
            interp: true,
            keys: vec![(0, [0.0; 3]), (500, [0.0, 1.0, 0.0]), (1000, [0.0; 3])],
        };
        let info = BillboardInfo {
            bone: 0,
            pivot: Vec3::ZERO,
            kind: BillboardKind::LockZ,
            scale_anim: None,
            seq_translations: vec![], // doodad default: `new` never arms one
        };
        let card = app
            .world_mut()
            .spawn((
                BillboardCard::new(&info, Transform::IDENTITY).with_seq_translation(Some(bob), 0),
                Transform::IDENTITY,
            ))
            .id();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(500));
        app.update();
        let tf = app.world().entity(card).get::<Transform>().unwrap();
        assert_eq!(
            tf.translation,
            Vec3::new(0.0, 1.0, 0.0),
            "the middle key's offset, at the pivot"
        );
    }
}
