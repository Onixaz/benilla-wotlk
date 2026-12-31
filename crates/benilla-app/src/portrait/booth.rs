//! The booth bake spawn: a mirrored look becomes the posed throwaway instance the camera shoots.
//! The skeleton is one [`RigPose`](benilla_world::rig_anim::RigPose) buffer on the booth root;
//! riders, cards and effect hosts seat on demand-spawned anchors ([`BoothRig::anchor`]).

use benilla_formats::BillboardKind;
use benilla_world::model_render::SortOrigin;
use benilla_world::rig_anim::{AnimClock, AnimPlayer, ArmParams};
use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;

use benilla_assets::materials::WowModelMaterial;
use benilla_world::model_fade::FadeMaterials;

/// One mesh headed into a booth bake: the mirrored part's twins and its studio-lit material.
pub(super) struct BoothPart {
    pub(super) skinned: Option<Handle<Mesh>>,
    pub(super) static_mesh: Handle<Mesh>,
    pub(super) material: Handle<WowModelMaterial>,
    /// The batch's animated material alpha, often an authored dimming constant (UI_Tauren's 0.55
    /// `LENSALPHA` vignette); `None` for an opaque batch.
    pub(super) alpha_anim: Option<std::sync::Arc<benilla_formats::AlphaAnim>>,
    /// The blend and depth-prime twins a batch draws through when the instance alpha is below 1;
    /// `None` for a batch the reference's twin gate says cannot feather.
    pub(super) twins: BoothTwins,
    /// Whether the builder registered this batch's material on the UV and tint lane. It records the
    /// registration, never re-tests the asset: the marker and the registration must be one fact.
    /// True for the glue scenes and the body panes, which animate texture transforms per frame (over
    /// `md+0x74`); a round portrait is a still.
    pub(super) mat_anim: bool,
    /// The batch's transparent sort key, ranked inside its booth model.
    pub(super) sort: Option<benilla_formats::BatchSort>,
}

/// Marks a booth child for the draw gate when its material is on the UV and tint lane; an
/// unmarked registered batch stays frozen at its seed.
fn mark_mat_anim(child: &mut bevy::ecs::system::EntityCommands<'_>, p: &BoothPart) {
    if p.mat_anim {
        child.insert(benilla_world::doodad_anim::AnimMatPart);
    }
}

/// A booth batch's transparent key: the booth model is the group, for its attached models' batches
/// too (`0x82e371`).
fn insert_sort(
    child: &mut bevy::ecs::system::EntityCommands<'_>,
    sort: Option<benilla_formats::BatchSort>,
    root: Entity,
    origin: SortOrigin,
) {
    if let Some(key) = sort {
        child.insert(benilla_world::model_render::M2BatchSort {
            key,
            group: root.to_bits(),
            model: root.to_bits(),
            origin,
        });
    }
}

/// A batch's translucency twins; the default, both `None`, cannot feather.
#[derive(Clone, Default)]
pub(crate) struct BoothTwins {
    pub(crate) blend: Option<Handle<WowModelMaterial>>,
    pub(crate) zfill: Option<Handle<WowModelMaterial>>,
}

/// The bake's instance-level render properties: the reference's per-instance alpha (`model+0x180`),
/// which every batch draws through and every attached model composes onto, so an item on a ghost is
/// as translucent as the arm holding it. The tag alpha, the blend-twin swap and the
/// [`FadeMaterials`] record are applied together in [`spawn_booth_model`].
#[derive(Clone, Copy)]
pub(super) struct BoothInstance {
    /// `model+0x180`; 1.0 is opaque, every bake but a ghosted one.
    pub(super) alpha: f32,
}

impl Default for BoothInstance {
    fn default() -> Self {
        Self { alpha: 1.0 }
    }
}

impl BoothInstance {
    /// Whether this instance draws translucent, the reference's `0 < A < 1` band
    /// ([`benilla_world::mesh_tag::translucent`]).
    pub(super) fn feathering(self) -> bool {
        self.alpha < 1.0
    }

    /// The blend twin while feathering, else `steady`. A Mod/Mod2x batch has no twin and reads no
    /// alpha: it draws whole until the cull.
    fn material(
        self,
        steady: &Handle<WowModelMaterial>,
        twins: &BoothTwins,
    ) -> Handle<WowModelMaterial> {
        match (self.feathering(), twins.blend.as_ref()) {
            (true, Some(blend)) => blend.clone(),
            _ => steady.clone(),
        }
    }

    /// The [`FadeMaterials`] record a batch with a blend twin carries, even when the bake's own
    /// instance alpha is 1: the model frame's effective alpha (`0x95fb40` -> model `+0x178` ->
    /// instance `+0x19c` at `0x82f288`) can drop the part below 1 later, swapping it to the blend
    /// twin and arming [`benilla_world::zfill`]'s depth prime.
    fn fade_materials(
        self,
        steady: &Handle<WowModelMaterial>,
        twins: &BoothTwins,
    ) -> Option<FadeMaterials> {
        let blend = twins.blend.clone()?;
        Some(FadeMaterials {
            cutout: steady.clone(),
            blend,
            // A booth is never interior-classified: its light is the scene's own rig.
            bake_blend: None,
            zfill: twins.zfill.clone(),
            always_transparent: false,
            instance_alpha: 1.0,
        })
    }
}

/// Marks a booth part whose render-alpha `MeshTag` and `Visibility` [`push_booth_mat_alpha`]
/// drives: the batch's material alpha, the booth instance alpha and its model frame's pane alpha
/// (`0x95fb40` -> model `+0x178`). The world's visibility writer culls against the world camera, so
/// a booth part stays out of it and this marker claims sole `Visibility` authority, including the
/// reference's `A < 0.0001` cull, which fires before the blend mode is read.
#[derive(Component)]
pub(super) struct BoothMatAlpha {
    /// The batch's static instance alpha before its material and pane factors.
    pub(super) base: f32,
    /// The model frame whose effective alpha multiplies this part; `None` for a round portrait.
    pub(super) slot: Option<crate::ui_pass::ModelSlot>,
}

/// Marks an emitter or ribbon a booth spawned, with the model frame whose pane alpha scales it
/// ([`push_booth_pane_emitters`], 12340's `emitter+0x130` clamped from the model's `+0x198` at
/// `0x830c05`, which `0x82f26e` folds the frame fade `+0x178` into).
#[derive(Component)]
pub(super) struct BoothEmitter {
    pub(super) slot: Option<crate::ui_pass::ModelSlot>,
}

/// One bone rider headed into a booth bake ([`PortraitRider`], studio-lit).
pub(super) struct BoothRider {
    pub(super) mesh: Handle<Mesh>,
    pub(super) material: Handle<WowModelMaterial>,
    pub(super) bone: u16,
    pub(super) offset: Vec3,
    /// An attached model composes onto its parent's alpha, so a ghost's helm feathers with the head
    /// under it.
    pub(super) twins: BoothTwins,
    /// The batch's animated material alpha, read off the attached model's own first sequence: an
    /// attached model advances and samples its own sequence state, never its wearer's
    /// (`0x8324c2`, `0x82e6fd`).
    pub(super) alpha_anim: Option<std::sync::Arc<benilla_formats::AlphaAnim>>,
    /// As [`BoothPart::mat_anim`]: the material is on the UV and tint lane.
    pub(super) mat_anim: bool,
    /// As [`BoothPart::sort`].
    pub(super) sort: Option<benilla_formats::BatchSort>,
    /// A posed item's skinned twin and rig ([`super::PortraitRider::pose`]); `None` seats
    /// [`Self::mesh`] at the item's bind pose.
    pub(super) pose: Option<super::PosedRider>,
}

/// One camera-facing batch headed into a booth bake: the undead or night-elf eye glow, or an
/// equipped item's own such batch. The booth seats the centred quad under its bone's joint and
/// faces it to the booth camera ([`face_booth_billboards`]).
pub(super) struct BoothBillboardSpec {
    pub(super) mesh: Handle<Mesh>,
    pub(super) material: Handle<WowModelMaterial>,
    pub(super) bone: u16,
    /// The card pivot's offset under the bone's joint (Bevy axes); `ZERO` for a batch of the
    /// rigged model itself, whose joint already holds the pivot.
    pub(super) offset: Vec3,
    pub(super) kind: BillboardKind,
    /// A card takes the instance alpha like every other batch of the model.
    pub(super) twins: BoothTwins,
    /// The batch's animated material alpha: a card of the model itself follows that model's
    /// sequence, an attached model's card rests on its own ([`Self::attached`]).
    pub(super) alpha_anim: Option<std::sync::Arc<benilla_formats::AlphaAnim>>,
    /// As [`BoothPart::mat_anim`]: the material is on the UV and tint lane.
    pub(super) mat_anim: bool,
    /// As [`BoothPart::sort`].
    pub(super) sort: Option<benilla_formats::BatchSort>,
    /// The card belongs to an attached model (a worn item or its glow), whose alpha runs on that
    /// model's own sequence (`0x82e550` at `0x830956`).
    pub(super) attached: bool,
}

/// A spawned booth billboard card, faced to its own booth's camera every frame by
/// [`face_booth_billboards`].
#[derive(Component)]
pub(crate) struct BoothBillboard {
    kind: BillboardKind,
}

impl BoothBillboard {
    /// A mesh-less billboard frame: its world rotation is the billboard bone's replaced basis about
    /// the booth camera, for an emitter under that bone to ride; the reference folds the emitter's
    /// position through this matrix. The caller owns the translation; [`face_booth_billboards`]
    /// writes only the rotation.
    pub(super) fn frame(kind: BillboardKind) -> Self {
        Self { kind }
    }
}

/// One effect-bearing model headed into a booth bake (an equipped item's emitters or an
/// `ItemVisuals` glow): its emitters, the body bone it rides and its offset in that bone's frame.
/// Its geometry rides the [`BoothRider`] and [`BoothBillboardSpec`] lists at the same seat.
pub(super) struct BoothEffects {
    pub(super) bone: u16,
    pub(super) offset: Vec3,
    pub(super) scale: f32,
    pub(super) emitters: Vec<benilla_assets::ModelEmitter>,
}

/// The in-flight bake's rig: the booth root and its pending [`RigPose`] buffer (`None` for a
/// boneless bake). The caller must [`Self::finish`] once every consumer is seated: the anchors
/// live in the buffer, which reaches the ECS only then.
#[must_use = "call finish(): the pose buffer reaches the booth root only then"]
pub(super) struct BoothRig {
    root: Entity,
    rig: Option<benilla_world::rig_anim::RigPose>,
    /// The palette slot this bake allocated (0 for a boneless bake or a full pool), also its index
    /// into the per-instance tint table ([`benilla_world::instance_tint`]).
    slot: u16,
    /// The posed items' roots and palette slots ([`spawn_booth_item`]), parked with the stage.
    items: Vec<(Entity, u16)>,
}

impl BoothRig {
    /// The anchor entity for `bone`, spawned on first demand and re-seated by the compose pass
    /// every animated frame; `None` for a boneless bake or a bone outside the skeleton.
    pub(super) fn anchor(&mut self, commands: &mut Commands, bone: u16) -> Option<Entity> {
        let root = self.root;
        self.rig.as_mut()?.anchor_for(commands, root, bone)
    }

    /// Whether a rig stands at all, the park gate's test.
    pub(super) fn rigged(&self) -> bool {
        self.rig.is_some()
    }

    /// This bake's palette and tint slot; 0 is the no-rig sentinel, so the bake cannot be tinted.
    pub(super) fn slot(&self) -> u16 {
        self.slot
    }

    /// The posed items' own palette and tint slots, which take the whole-model tint with
    /// [`Self::slot`].
    pub(super) fn item_slots(&self) -> impl Iterator<Item = u16> + '_ {
        self.items.iter().map(|&(_, slot)| slot)
    }

    /// Commits the pose buffer onto the booth root with `StageRig`, together, so the world-view
    /// parker never sees a booth `RigPose` without the marker that exempts it.
    /// The bake draws in this paint (`0x4a8720`), after Bevy's passes: its subtree takes its
    /// transforms and bounds at the sync point that lands it.
    pub(super) fn finish(self, commands: &mut Commands) {
        if let Some(rig) = self.rig {
            commands.entity(self.root).insert((rig, super::StageRig));
        }
        if !self.items.is_empty() {
            commands.entity(self.root).insert(StageItems(
                self.items.iter().map(|&(item, _)| item).collect(),
            ));
        }
        commands
            .entity(self.root)
            .queue(crate::model_frame::pose_scene);
    }
}

/// The posed items of a booth stage ([`spawn_booth_item`]), on its root: each is a rig of its own,
/// so [`super::gate_booth_cameras`] parks and wakes them with the stage's.
#[derive(Component)]
pub(super) struct StageItems(pub(super) Vec<Entity>);

/// Strips a booth root's rig state. Every empty or re-bake arm must run it: the child despawn
/// reaps meshes and anchors, but the pose buffer, player, palette slot and park marker live on the
/// root and would keep evaluating and writing palette rows.
pub(super) fn clear_booth_rig(commands: &mut Commands, root: Entity) {
    commands.entity(root).remove::<(
        AnimPlayer,
        crate::entities::ItemIdleRoll,
        benilla_assets::ModelAnimations,
        benilla_world::rig_anim::GlobalSeqDrive,
        benilla_world::rig_anim::RigPose,
        benilla_world::rig_anim::AnimParked,
        super::StageRig,
        benilla_world::rig_palette::RigSkin,
        StageItems,
    )>();
}

/// Spawns `effects` into a bake, one host per effect model on its bone's anchor, and returns
/// `(emitters, billboard frames)`. `light` is the booth's own light buffer, so the world's time of
/// day never shades a pane.
///
/// Only live booths call this. A `<PlayerModel>` pane renders every frame, while
/// `SetPortraitTexture` bakes a round portrait in one draw and caches it, where a newborn particle
/// pool draws nothing.
pub(super) fn spawn_booth_effects(
    commands: &mut Commands,
    rig: &mut BoothRig,
    layer: &RenderLayers,
    light: Option<&bevy::render::render_resource::Buffer>,
    effects: &[BoothEffects],
    // An effect model attached to a translucent instance composes onto its alpha.
    instance: BoothInstance,
) -> (usize, usize) {
    let slot = super::booth_slot_of_layer(layer);
    let mut spawned = 0usize;
    let mut frames = 0usize;
    for fx in effects {
        let Some(joint) = rig.anchor(commands, fx.bone) else {
            continue; // bad bone index: bake the body without this model's effects
        };
        // The host stands for the attached model: the reference composes an attached model's alpha
        // into the model's `+0x19c`/`+0x198` each frame (`0x82f288`, `0x82f26e`), and the emitter
        // takes the model's `+0x198` clamped into `emitter+0x130` (`0x830c05`, `0x830c29`);
        // `ModelAlphas` walks that chain. `ModelFade`, not `ModelAlpha`: a bake has no ramps, so
        // the declared value is read as is.
        let mut host = commands.spawn((
            Transform::from_translation(fx.offset).with_scale(Vec3::splat(fx.scale)),
            Visibility::default(),
            ChildOf(joint),
            layer.clone(),
        ));
        if instance.feathering() {
            host.insert(benilla_world::model_fade::ModelFade(instance.alpha));
        }
        let host = host.id();
        for em in &fx.emitters {
            // A billboard bone in the chain puts the origin at
            // `pivot + camBasis·(position − pivot)`, so a mesh-less `BoothBillboard` at the pivot
            // carries the booth camera's basis. With none (every shipped glow model, most items)
            // the host owns the emitter.
            let owner = match em.billboard {
                Some(bb) => {
                    let frame = commands
                        .spawn((
                            Transform::from_translation(benilla_assets::coords::wow_to_bevy(
                                bb.pivot,
                            )),
                            layer.clone(),
                            ChildOf(host),
                            BoothBillboard::frame(bb.kind),
                        ))
                        .id();
                    frames += 1;
                    (frame, bb.pivot)
                }
                None => (host, [0.0; 3]),
            };
            let Some(e) = benilla_world::particles::spawn_emitter(
                commands,
                em,
                Transform::IDENTITY,
                benilla_world::particles::EmitterFrames {
                    owner: Some(owner),
                    anchor: Some(host), // the cloud anchors at the model; bones compose births only
                    // A booth rider's host is torn down with the bake it belongs to.
                    on_owner_loss: benilla_world::particles::OwnerLoss::Free,
                    // The host carries the bake's instance alpha; an opaque bake reads 1.0.
                    alpha: Some(host),
                    // The booth's own light buffer is bound below, never a world light node.
                    light_node: None,
                    sort_group: Some(rig.root.to_bits()),
                    sort_host: Some(rig.root),
                    // A booth model is not in the world's scene animate list.
                    link_root: None,
                },
                benilla_world::particles::EmitClock::Pinned, // an item's effects loop forever
            ) else {
                continue;
            };
            commands
                .entity(e)
                .insert((layer.clone(), ChildOf(host), BoothEmitter { slot }));
            if let Some(buf) = light {
                commands
                    .entity(e)
                    .insert(benilla_world::particles::buffer::EffectLightOverride(
                        buf.clone(),
                    ));
            }
            spawned += 1;
        }
    }
    (spawned, frames)
}

/// Spawns a booth model's own emitters, on its own joints (a scene's braziers, a pet's flames),
/// and returns `(emitters, billboard frames)`. `root` is the fallback owner, the cloud's anchor
/// and every emitter's parent, so a re-bake reaps them.
///
/// A booth pose drops the camera billboards
/// ([`benilla_world::rig_anim::RigPose::without_camera_billboards`]), so an emitter under a
/// billboard bone rides a [`BoothBillboard`] frame on that bone's joint at `ZERO`, or at the
/// pivot under `root` when the bone has no anchor.
pub(super) fn spawn_booth_own_emitters<'a>(
    commands: &mut Commands,
    rig: &mut BoothRig,
    root: Entity,
    layer: &RenderLayers,
    light: Option<&bevy::render::render_resource::Buffer>,
    // The sequence clock the emitters' tracks read.
    clock: benilla_world::particles::EmitClock,
    emitters: impl IntoIterator<Item = &'a benilla_assets::ModelEmitter>,
) -> (usize, usize) {
    let slot = super::booth_slot_of_layer(layer);
    let mut spawned = 0usize;
    let mut frames = 0usize;
    for em in emitters {
        let owner = match em.billboard {
            Some(bb) => {
                // The joint holds the pivot, so the frame sits at ZERO; with no joint, the
                // rest-pose placement at the pivot under the root.
                let (seat, at) = match rig.anchor(commands, bb.bone) {
                    Some(joint) => (joint, Vec3::ZERO),
                    None => (root, benilla_assets::coords::wow_to_bevy(bb.pivot)),
                };
                let frame = commands
                    .spawn((
                        Transform::from_translation(at),
                        layer.clone(),
                        ChildOf(seat),
                        BoothBillboard::frame(bb.kind),
                    ))
                    .id();
                frames += 1;
                (frame, bb.pivot)
            }
            // The emitter rides its own bone's joint, in that bone's frame.
            None => rig
                .anchor(commands, em.def.bone)
                .map_or((root, [0.0; 3]), |joint| (joint, em.bone_pivot)),
        };
        let Some(e) = benilla_world::particles::spawn_emitter(
            commands,
            em,
            Transform::IDENTITY,
            benilla_world::particles::EmitterFrames {
                owner: Some(owner),
                anchor: Some(root),
                // The booth's own light buffer is bound below, never a world light node.
                light_node: None,
                // The bake root is torn down and rebuilt as a whole.
                on_owner_loss: benilla_world::particles::OwnerLoss::Free,
                // A booth bake has no appear or despawn ramp and no self-avatar feather.
                alpha: None,
                sort_group: Some(root.to_bits()),
                sort_host: None,
                // A booth model is not in the world's scene animate list.
                link_root: None,
            },
            clock,
        ) else {
            continue;
        };
        commands
            .entity(e)
            .insert((layer.clone(), ChildOf(root), BoothEmitter { slot }));
        if let Some(buf) = light {
            commands
                .entity(e)
                .insert(benilla_world::particles::buffer::EffectLightOverride(
                    buf.clone(),
                ));
        }
        spawned += 1;
    }
    (spawned, frames)
}

/// Spawns a pane model's own emitters and ribbons on its own joints, and returns
/// `(emitters, ribbons)`: 12340's animate step runs both for every model of a scene (`0x828a00`,
/// the ribbons from `0x828d10`, the emitters at `0x828eca`), and a pane's scene clock advances on
/// each of its frame's updates (`0x960313`).
///
/// Only live panes call this. A round portrait has none: its bake clones the model into a scene of
/// its own at time 0 (`0x8216dd`, `0x834828`) and draws it without advancing the clock, and an
/// emitter's zero-length step returns before any birth (`0x97ebc1`).
///
/// An emitter that throws whole models is left out: its instances have no booth lane, and one
/// creature model has such an emitter (`SandVortex.m2`).
pub(super) fn spawn_pane_effects(
    commands: &mut Commands,
    rig: &mut BoothRig,
    root: Entity,
    layer: &RenderLayers,
    light: Option<&bevy::render::render_resource::Buffer>,
    // The model plays its sequences on `root`, which the effects' tracks then follow.
    animated: bool,
    effects: crate::entities::DisplayEffects,
) -> (usize, usize) {
    use benilla_world::{particles::EmitClock, ribbons::RibbonSeq};
    let (clock, seq) = if animated && rig.rigged() {
        (EmitClock::Host(root), RibbonSeq::Host(root))
    } else {
        (EmitClock::Pinned, RibbonSeq::Fixed(0))
    };
    let (emitters, _) = spawn_booth_own_emitters(
        commands,
        rig,
        root,
        layer,
        light,
        clock,
        effects.emitters.iter().filter(|em| em.geometry.is_none()),
    );
    let slot = super::booth_slot_of_layer(layer);
    let mut ribbons = 0usize;
    for rb in effects.ribbons {
        let (owner, use_pivot) = rig
            .anchor(commands, rb.def.bone)
            .map_or((root, false), |joint| (joint, true));
        let Some(e) = benilla_world::ribbons::spawn_ribbon_linked(
            commands,
            rb,
            owner,
            use_pivot,
            1.0,
            seq,
            // A pane's alpha is its frame's ([`push_booth_pane_ribbons`]).
            None,
            false,
            // A booth model is not in the world's scene animate list.
            None,
            // Ranked among the model's batches, as its emitters are.
            Some((root.to_bits(), SortOrigin::Entity(root))),
        ) else {
            continue;
        };
        commands
            .entity(e)
            .insert((layer.clone(), ChildOf(root), BoothEmitter { slot }));
        if let Some(buf) = light {
            commands
                .entity(e)
                .insert(benilla_world::particles::buffer::EffectLightOverride(
                    buf.clone(),
                ));
        }
        ribbons += 1;
    }
    (emitters, ribbons)
}

/// How the bake's Stand runs: `Frozen` at t = 0 for a portrait still (the reference's bake is a
/// still; its sampling time is untraced), `Loop` for the live glue scenes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BoothMotion {
    Frozen,
    Loop,
}

/// An attached model's batch alpha as `(static alpha, tag alpha, sampler)`. Live, the batch runs on
/// its own clock; a still folds the loop's first frame into the static alpha, or the frame a
/// portrait is shot on would pick a glow's phase. A constant the material holds keeps its sampler
/// in a still too: it never moves, and the cull and the material pick read it there, not in the tag.
fn attached_alpha(
    anim: Option<&std::sync::Arc<benilla_formats::AlphaAnim>>,
    instance: BoothInstance,
    motion: BoothMotion,
) -> (f32, f32, Option<benilla_world::doodad_anim::MatAnim>) {
    let Some(anim) = anim else {
        return (instance.alpha, instance.alpha, None);
    };
    let mat_anim = benilla_world::doodad_anim::MatAnim::driving_tag(anim.clone(), 0.0, None);
    let tag_alpha = mat_anim.factor * instance.alpha;
    match motion {
        BoothMotion::Frozen if anim.material_alpha().is_none() => (tag_alpha, tag_alpha, None),
        _ => (instance.alpha, tag_alpha, Some(mat_anim)),
    }
}

/// A live stage under `root` with a node hung on its second bone, by the bake's own steps.
#[cfg(test)]
pub(crate) fn stand_stage(
    world: &mut World,
    root: Entity,
    skeleton: &benilla_assets::ModelSkeleton,
) -> Entity {
    let hung = world.resource_scope(
        |world, mut palettes: Mut<benilla_world::rig_palette::RigPalettes>| {
            let mut commands = world.commands();
            let mut rig = spawn_booth_model(
                &mut commands,
                &mut palettes,
                root,
                RenderLayers::layer(super::WARM_BOOTH_LAYER),
                &[],
                &[],
                Some((skeleton, &Handle::default(), None)),
                None,
                BoothMotion::Loop,
                [false; 2],
                &[],
                BoothInstance::default(),
            );
            let bone = rig.anchor(&mut commands, 1).unwrap();
            rig.finish(&mut commands);
            commands
                .spawn((Transform::from_xyz(0.0, 0.0, 0.5), ChildOf(bone)))
                .id()
        },
    );
    world.flush();
    hung
}

/// Spawns a posed item's root at `offset` under its seat's `anchor`: a rig of its own, as a model
/// frame's attachment pass animates each child on its own sequence and the frame's scene clock
/// (`0x82e550`, `0x82f0f0`), never the wearer's. It loops its idle (`Loop`) or holds its t = 0
/// (`Frozen`), with its global-sequence bones, as the body does in the same bake. Either way it
/// plays a variation of its idle rolled by frequency, as its own load arm does. Returns the root
/// and its palette slot; `None` when the palette is full, and the caller seats the bind-pose mesh.
fn spawn_booth_item(
    commands: &mut Commands,
    palettes: &mut benilla_world::rig_palette::RigPalettes,
    anchor: Entity,
    offset: Vec3,
    layer: &RenderLayers,
    rig: &super::RiderPose,
    motion: BoothMotion,
) -> Option<(Entity, u16)> {
    let anims = &rig.animations;
    let idle_idx = anims.idle_clip_index()?;
    let idle = &anims.clips[idle_idx as usize];
    let skin = benilla_world::rig_palette::RigSkin::allocate_bones(
        palettes,
        rig.skeleton.joints.len() as u32,
        rig.inverse_bindposes.clone(),
    )?;
    let slot = skin.slot;
    // Booth materials bind a studio light buffer, as the body's rig does.
    palettes.mark_mirrored(slot);
    let root = commands
        .spawn((
            Transform::from_translation(offset),
            Visibility::default(),
            layer.clone(),
            ChildOf(anchor),
        ))
        .id();
    let mut pose =
        benilla_world::rig_anim::RigPose::new(root, &rig.skeleton).without_camera_billboards();
    let mut player = AnimPlayer::default();
    let clock = AnimClock::default();
    match motion {
        BoothMotion::Frozen => {
            player.arm_held(0, idle_idx, idle, 0, &clock);
            crate::entities::frame_scene::freeze_global_bones(&mut pose, anims);
        }
        BoothMotion::Loop => {
            player.arm_bone(
                0,
                idle_idx,
                idle,
                ArmParams {
                    blend: false,
                    auto_vary: true,
                    ..ArmParams::default()
                },
                &clock,
            );
            if let Some(drive) = benilla_world::rig_anim::GlobalSeqDrive::new_rig(
                &anims.global_bones,
                pose.locals.len(),
            ) {
                commands.entity(root).insert(drive);
            }
        }
    }
    commands
        .entity(root)
        .insert((skin, pose, super::StageRig, player, anims.clone()));
    // A still holds t = 0, but of a variation its own load arm rolled by frequency (variation −1,
    // `0x8342e9` → `0x832cdf`): the portrait's arm (`0x61982c`) pins variation 0 on the body
    // alone. Queued after the insert, so the roll replaces the head the player was given.
    if matches!(motion, BoothMotion::Frozen) && anims.idle_variations().nth(1).is_some() {
        let anim_id = idle.anim_id;
        commands
            .entity(root)
            .queue(move |mut item: EntityWorldMut| {
                let Some(roll) = item.world_scope(|world| {
                    world
                        .get_resource_mut::<benilla_assets::AnimRng>()
                        .map(|mut rng| rng.draw())
                }) else {
                    return;
                };
                let Some((clip_idx, clip)) =
                    item.get::<benilla_assets::ModelAnimations>().and_then(|a| {
                        let idx = a.pick_variation_index(anim_id, roll)?;
                        Some((idx, a.clips[idx as usize].clone()))
                    })
                else {
                    return;
                };
                if let Some(mut player) = item.get_mut::<AnimPlayer>() {
                    player.arm_held(0, clip_idx, &clip, 0, &AnimClock::default());
                }
            });
    }
    // A live item's idle id with several variations rolls one by frequency at the arm and at each
    // loop's end, as in the world (`0x832cdf`, `0x8320f6`). The arm's roll is taken here, before
    // the bake's first pose, as the reference's set-up rolls before the first draw; the loop-end
    // rolls are `roll_item_idle`'s.
    if matches!(motion, BoothMotion::Loop) && anims.idle_variations().nth(1).is_some() {
        roll_idle(commands, root, idle.anim_id);
    }
    Some((root, slot))
}

/// Arms `anim_id` on the rig `root` with variation −1, and leaves its loop ends to
/// [`crate::entities::ItemIdleRoll`].
fn roll_idle(commands: &mut Commands, root: Entity, anim_id: u16) {
    commands
        .entity(root)
        .queue(move |mut item: EntityWorldMut| {
            let clock = item
                .world()
                .get_resource::<Time>()
                .map_or_else(AnimClock::default, AnimClock::from_time);
            let mut roll = crate::entities::ItemIdleRoll::new(anim_id, clock);
            let id = item.id();
            item.world_scope(|world| {
                world.try_resource_scope(|world, mut rng: Mut<benilla_assets::AnimRng>| {
                    let mut q =
                        world.query::<(&benilla_assets::ModelAnimations, &mut AnimPlayer)>();
                    if let Ok((anims, mut player)) = q.get_mut(world, id) {
                        roll.arm_due(&mut rng, anims, &mut player);
                    }
                });
            });
            item.insert(roll);
        });
}

/// Spawns a booth bake under `root`: a fresh throwaway instance posed at Stand, never the unit's
/// live pose.
///
/// With a rig, skinned parts draw against a palette slot, riders seat on bone anchors and Stand
/// (anim 0) is armed frozen or looping per `motion`; the reference's bake sampling clock is
/// untraced, and t = 0 is a valid Stand frame. Without a rig, parts bake at bind pose and riders
/// are dropped. Seat any remaining consumers on the returned [`BoothRig`], then `finish()` it.
pub(super) fn spawn_booth_model(
    commands: &mut Commands,
    palettes: &mut benilla_world::rig_palette::RigPalettes,
    root: Entity,
    layer: RenderLayers,
    parts: &[BoothPart],
    riders: &[BoothRider],
    rig: Option<(
        &benilla_assets::ModelSkeleton,
        &Handle<bevy::mesh::skinning::SkinnedMeshInverseBindposes>,
        Option<&benilla_assets::ModelAnimations>,
    )>,
    catalog: Option<&benilla_formats::AnimDataCatalog>,
    motion: BoothMotion,
    // Per-hand weapon grip `[right, left]`: a hand whose attach point holds a weapon keeps its
    // `HandsClosed` pose. Round portraits pass `[false, false]`: the reference's portrait bake arms
    // no grip.
    grip: [bool; 2],
    // Character billboard batches (the eye glow); the boneless bake drops them.
    billboards: &[BoothBillboardSpec],
    // Opaque by default; translucent only for a ghosted character select.
    instance: BoothInstance,
) -> BoothRig {
    // A re-bake must not inherit the previous model's animation state, pose buffer or palette slot.
    clear_booth_rig(commands, root);
    let pane_slot = super::booth_slot_of_layer(&layer);
    let Some((skeleton, ibp, anims)) = rig.filter(|(s, _, _)| !s.joints.is_empty()) else {
        for p in parts {
            let mut child = commands.spawn((
                Mesh3d(p.static_mesh.clone()),
                MeshMaterial3d(instance.material(&p.material, &p.twins)),
                Transform::IDENTITY,
                layer.clone(),
                ChildOf(root),
            ));
            mark_mat_anim(&mut child, p);
            insert_sort(&mut child, p.sort, root, SortOrigin::Part);
            // The batch's material alpha times the instance alpha, the reference's
            // `model+0x180 × the batch factor`; the pane alpha multiplies in per frame.
            let mut tag_alpha = instance.alpha;
            let mat_anim = p.alpha_anim.as_ref().map(|anim| {
                let mat_anim =
                    benilla_world::doodad_anim::MatAnim::driving_tag(anim.clone(), 0.0, None);
                tag_alpha = mat_anim.factor * instance.alpha;
                mat_anim
            });
            child.insert((
                bevy::mesh::MeshTag(benilla_world::mesh_tag::spawn_tag(0, tag_alpha)),
                BoothMatAlpha {
                    base: instance.alpha,
                    slot: pane_slot,
                },
            ));
            if let Some(mat_anim) = mat_anim {
                child.insert(mat_anim);
            }
            if let Some(fm) = instance.fade_materials(&p.material, &p.twins) {
                child.insert(fm);
            }
        }
        return BoothRig {
            root,
            rig: None,
            slot: 0,
            items: Vec::new(),
        };
    };
    // The pose buffer, bind-pose composed; its camera billboards are dropped because the booth's
    // cards face their own camera.
    let mut pose =
        benilla_world::rig_anim::RigPose::new(root, skeleton).without_camera_billboards();
    // The palette rig the skinned parts tag; the booth's studio light buffer mirrors its rows
    // (`rig_palette::RigPaletteMirrors`), so the booth camera sees the pose.
    let rig_slot = benilla_world::rig_palette::RigSkin::allocate_bones(
        palettes,
        skeleton.joints.len() as u32,
        ibp.clone(),
    )
    .map_or(0, |rig| {
        let slot = rig.slot;
        commands.entity(root).insert(rig);
        // Booth materials bind a studio light buffer, so route this rig's rows to the mirrors.
        palettes.mark_mirrored(slot);
        slot
    });
    // Global-sequence bones: `Loop` runs them on the world's clock (fires flicker, the windmill
    // turns, the character blinks); `Frozen` samples t = 0, where the eyelid's scale is 0 and the
    // eye open. Stand keys none of them, so the paused player never overwrites the freeze.
    if let Some(anims) = anims {
        match motion {
            BoothMotion::Loop => {
                if let Some(drive) = benilla_world::rig_anim::GlobalSeqDrive::new_rig(
                    &anims.global_bones,
                    pose.locals.len(),
                ) {
                    commands.entity(root).insert(drive);
                }
            }
            BoothMotion::Frozen => {
                crate::entities::frame_scene::freeze_global_bones(&mut pose, anims)
            }
        }
    }
    for p in parts {
        let use_rig = p.skinned.is_some() && rig_slot != 0;
        let mesh = if use_rig {
            p.skinned.clone().expect("use_rig ⇒ skinned twin present")
        } else {
            p.static_mesh.clone()
        };
        let mut child = commands.spawn((
            Mesh3d(mesh),
            MeshMaterial3d(instance.material(&p.material, &p.twins)),
            Transform::IDENTITY,
            layer.clone(),
            ChildOf(root),
        ));
        mark_mat_anim(&mut child, p);
        insert_sort(&mut child, p.sort, root, SortOrigin::Part);
        // The material alpha drives the tag's alpha field itself beside the rig slot; the pane
        // alpha multiplies in per frame ([`push_booth_mat_alpha`]). `alpha_bits` floors a true
        // zero just above 0, so the shader's all-zero "untagged, opaque" sentinel cannot fire on
        // an invisible batch.
        let tag_slot = if use_rig { rig_slot } else { 0 };
        let mut tag_alpha = instance.alpha;
        let mat_anim = p.alpha_anim.as_ref().map(|anim| {
            // On the root's sequence and seek time, so the batch fades in phase with the pose.
            let mat_anim =
                benilla_world::doodad_anim::MatAnim::driving_tag(anim.clone(), 0.0, None)
                    .following_host(Some(root));
            tag_alpha = mat_anim.factor * instance.alpha;
            mat_anim
        });
        child.insert((
            bevy::mesh::MeshTag(benilla_world::mesh_tag::spawn_tag(tag_slot, tag_alpha)),
            BoothMatAlpha {
                base: instance.alpha,
                slot: pane_slot,
            },
        ));
        if let Some(mat_anim) = mat_anim {
            child.insert(mat_anim);
        }
        // While translucent, `benilla_world::zfill` keeps a colour-masked z-writing child on it, so
        // overlapping limbs blend as one layer (the reference's `M2UseZFill`).
        if let Some(fm) = instance.fade_materials(&p.material, &p.twins) {
            child.insert(fm);
        }
        if use_rig {
            child.insert(benilla_world::rig_palette::RigPart(root));
            // A skinned booth part is never frustum-culled: Bevy's bound is the bind-pose box, the
            // camera frames the Stand pose, and on a model whose rest pose is far from Stand
            // (`Creature\CarrionBird`, bind z to 1.19, Stand z 0.54 to 6.23) every batch culls.
            child.insert(bevy::camera::visibility::NoFrustumCulling);
        }
    }
    let mut booth_rig = BoothRig {
        root,
        rig: Some(pose),
        slot: rig_slot,
        items: Vec::new(),
    };
    // The posed items met so far, by model and seat: a model's parts share its one rig.
    let mut seated: Vec<(*const super::RiderPose, u16, Vec3, Entity, u16)> = Vec::new();
    for r in riders {
        let Some(anchor) = booth_rig.anchor(commands, r.bone) else {
            continue; // bad bone index: bake the body without this rider
        };
        let item = r.pose.as_ref().and_then(|posed| {
            let model = std::sync::Arc::as_ptr(&posed.rig);
            if let Some(&(.., item, slot)) = seated
                .iter()
                .find(|s| s.0 == model && s.1 == r.bone && s.2 == r.offset)
            {
                return Some((item, slot, posed.skinned.clone()));
            }
            let (item, slot) = spawn_booth_item(
                commands, palettes, anchor, r.offset, &layer, &posed.rig, motion,
            )?;
            seated.push((model, r.bone, r.offset, item, slot));
            booth_rig.items.push((item, slot));
            Some((item, slot, posed.skinned.clone()))
        });
        let mut child = match &item {
            // The skinned twin under the item's root, drawn through its own slot.
            Some((item, _, skinned)) => commands.spawn((
                Mesh3d(skinned.clone()),
                MeshMaterial3d(instance.material(&r.material, &r.twins)),
                Transform::IDENTITY,
                layer.clone(),
                ChildOf(*item),
                benilla_world::rig_palette::RigPart(*item),
                // As a skinned body part: its bound is the bind-pose box.
                bevy::camera::visibility::NoFrustumCulling,
            )),
            None => commands.spawn((
                Mesh3d(r.mesh.clone()),
                MeshMaterial3d(instance.material(&r.material, &r.twins)),
                Transform::from_translation(r.offset),
                layer.clone(),
                ChildOf(anchor),
            )),
        };
        let tag_slot = item.as_ref().map_or(rig_slot, |&(_, slot, _)| slot);
        insert_sort(&mut child, r.sort, root, SortOrigin::Host(root));
        if r.mat_anim {
            child.insert(benilla_world::doodad_anim::AnimMatPart);
        }
        // An attached model composes onto its parent's colour and alpha.
        let (base, tag_alpha, mat_anim) = attached_alpha(r.alpha_anim.as_ref(), instance, motion);
        child.insert((
            bevy::mesh::MeshTag(benilla_world::mesh_tag::spawn_tag(tag_slot, tag_alpha)),
            BoothMatAlpha {
                base,
                slot: pane_slot,
            },
        ));
        if let Some(mat_anim) = mat_anim {
            child.insert(mat_anim);
        }
        if let Some(fm) = instance.fade_materials(&r.material, &r.twins) {
            child.insert(fm);
        }
    }
    // Camera-facing batches seat under their bone's anchor for `face_booth_billboards` to face;
    // a bone the rig lacks drops the card, like a rider.
    for bb in billboards {
        let Some(anchor) = booth_rig.anchor(commands, bb.bone) else {
            continue;
        };
        let mut card = commands.spawn((
            Mesh3d(bb.mesh.clone()),
            MeshMaterial3d(instance.material(&bb.material, &bb.twins)),
            Transform::from_translation(bb.offset),
            layer.clone(),
            ChildOf(anchor),
            BoothBillboard { kind: bb.kind },
        ));
        insert_sort(&mut card, bb.sort, root, SortOrigin::Entity(root));
        if bb.mat_anim {
            card.insert(benilla_world::doodad_anim::AnimMatPart);
        }
        // A card of the model itself fades with its pose; an attached model's rests on its own
        // sequence.
        let (base, tag_alpha, mat_anim) = if bb.attached {
            attached_alpha(bb.alpha_anim.as_ref(), instance, motion)
        } else {
            let mat_anim = bb.alpha_anim.as_ref().map(|anim| {
                benilla_world::doodad_anim::MatAnim::driving_tag(anim.clone(), 0.0, None)
                    .following_host(Some(root))
            });
            let factor = mat_anim.as_ref().map_or(1.0, |m| m.factor);
            (instance.alpha, factor * instance.alpha, mat_anim)
        };
        card.insert((
            bevy::mesh::MeshTag(benilla_world::mesh_tag::spawn_tag(rig_slot, tag_alpha)),
            BoothMatAlpha {
                base,
                slot: pane_slot,
            },
        ));
        if let Some(mat_anim) = mat_anim {
            card.insert(mat_anim);
        }
        if let Some(fm) = instance.fade_materials(&bb.material, &bb.twins) {
            card.insert(fm);
        }
    }
    // The player is configured before insertion, so the pose lands with the first animation pass;
    // `ModelAnimations` goes beside it because the rig evaluator reads the player through it.
    if let Some(anims) = anims {
        let stand = catalog.map_or(
            benilla_assets::ResolvedAnim {
                id: 0,
                dir_flags: 0,
            },
            |c| anims.resolve(0, c),
        );
        if let Some(clip_idx) = anims.find_index(stand.id) {
            let clip = &anims.clips[clip_idx as usize];
            let mut player = AnimPlayer::default();
            let clock = AnimClock::default();
            match motion {
                BoothMotion::Frozen => {
                    let hold_ms = if stand.dir_flags == 3 {
                        clip.duration_ms() as i32
                    } else {
                        0
                    };
                    player.arm_held(0, clip_idx, clip, hold_ms, &clock);
                }
                BoothMotion::Loop => {
                    player.arm_bone(
                        0,
                        clip_idx,
                        clip,
                        ArmParams {
                            requested_id: Some(0),
                            dir_flags: stand.dir_flags,
                            blend: false,
                            ..ArmParams::default()
                        },
                        &clock,
                    );
                }
            }
            // A weapon hand arms `HandsClosed` (sequence 15) on its five finger key bones
            // (`0x4e7700`), with blend off; armed once, since a bake's grip never changes.
            if let Some(grip_idx) = anims.find_index(15) {
                let grip_clip = &anims.clips[grip_idx as usize];
                for (hand, want) in grip.into_iter().enumerate() {
                    if want {
                        for &bone in &anims.pose.finger_bones[hand] {
                            player.arm_bone(
                                bone,
                                grip_idx,
                                grip_clip,
                                ArmParams {
                                    requested_id: Some(15),
                                    blend: false,
                                    ..ArmParams::default()
                                },
                                &clock,
                            );
                        }
                    }
                }
            }
            commands.entity(root).insert((player, anims.clone()));
            // A pane's doll is armed with variation −1 (`0x59768f`, `0x4e3ee3`, `0x4eac70`), so its idle
            // rolls again at each loop's end. A glue scene is armed with 0 (`0x4e1460`) and has one.
            // A variation that clamps (the imp's and the cat's rare one) holds its last frame until the
            // pane shows or turns the doll again: the roll passes it by (`0x832098`), the pane's answer
            // is a script no stock pane has (`0x95f370`), and its paint still finds Stand (`0x5971d8`).
            if matches!(motion, BoothMotion::Loop)
                && stand.dir_flags == 0
                && anims.variation_count(stand.id) > 1
            {
                roll_idle(commands, root, stand.id);
            }
        }
    }
    booth_rig
}

/// The ids `PlayerModel:SetRotation` chooses between, from the reference's name table: 0 `Stand`,
/// 11 `ShuffleLeft`, 12 `ShuffleRight`.
const STAND: u16 = 0;
const SHUFFLE_LEFT: u16 = 11;
const SHUFFLE_RIGHT: u16 = 12;

/// The sequence a facing change arms: current facing below the angle arms ShuffleRight, above it
/// ShuffleLeft; equal or NaN arms Stand, an active play, which is why `Model:SetSequence` cannot
/// stick on these panes. Compared on the Lua-facing scalar `SetRotation` takes, so no sign
/// conversion is involved.
pub(super) fn turn_shuffle(faced: f32, angle: f32) -> u16 {
    if faced < angle {
        SHUFFLE_RIGHT
    } else if faced > angle {
        SHUFFLE_LEFT
    } else {
        STAND
    }
}

/// How long one rotation keeps its shuffle stepping: the reference's `[+0x3ec] = clock() + 100`
/// (milliseconds), drained per paint. Every path through the reference's rotation sets it, so a
/// held arrow pushes it out each frame. Taking `spun` before the expiry check matches the
/// `[+0x3e8]` latch: a paint after a `SetRotation` never expires.
const SHUFFLE_HOLD_SECS: f64 = 0.100;

/// Arms one `AnimationData` id as the reference's turn does, with arguments
/// `(bone -1, id, variation -1, offset 0, rate 1.0, blend 1, primary 1)`:
///
/// - variation -1: a frequency-weighted roll on every arm, expiry included (HumanMale authors
///   four Stands).
/// - offset 0: from the top of the clip.
/// - blend 1: a cross-fade over the incoming clip's `M2Sequence.blendTime` (`0x826c40`), on
///   HumanMale 0.25 s into a shuffle and 0.5 s back to Stand, with the `> 0.5` outgoing refusal
///   handled by [`AnimPlayer::arm_bone`].
///
/// Returns false, scheduling nothing, when the display does not author the id (most pets for the
/// shuffles): the doll stays standing.
///
/// The arm meets what the pane's own Stand left in the slots (variation -1, `0x826e60`, rolled
/// again at each loop's end, `0x8320a2`): it fades out of the variation that roll plays, and a fade
/// of the roll's in flight is the secondary one it may be refused by (`0x826c40`). The return to
/// Stand, variation -1 too, rolls on.
fn arm_turn(
    player: &mut AnimPlayer,
    anims: &benilla_assets::ModelAnimations,
    catalog: &benilla_formats::AnimDataCatalog,
    rng: &mut benilla_assets::AnimRng,
    id: u16,
    now_ms: i64,
) -> bool {
    let res = anims.resolve(id, catalog);
    if res.id != id {
        return false;
    }
    let Some(clip_idx) = anims.pick_variation_index(res.id, rng.draw()) else {
        return false;
    };
    let clip = &anims.clips[clip_idx as usize];
    let clock = AnimClock::in_walk(now_ms, now_ms);
    player.arm_bone(
        0,
        clip_idx,
        clip,
        ArmParams {
            requested_id: Some(id),
            dir_flags: res.dir_flags,
            blend: true,
            auto_vary: true,
            ..ArmParams::default()
        },
        &clock,
    );
    true
}

/// Steps a pane doll's feet when it turns: `Model:SetRotation` arms a turn-in-place shuffle by
/// direction and then writes the facing. Both the shuffle and the return to Stand after the
/// 100 ms expiry are blended arms ([`arm_turn`]); the client's `rep movsd` copies the outgoing
/// track's clock, so the shuffle keeps stepping under the whole fade. Body panes only
/// ([`Booth::live`]); a booth root has no `AnimDriver`, so it fires no footstep sounds.
pub(super) fn drive_booth_turn(
    clock: Res<AnimClock>,
    mut booths: ResMut<super::Booths>,
    anim_data: Option<Res<crate::creature_anim::AnimData>>,
    mut rigs: ParamSet<(
        Query<(&mut AnimPlayer, &benilla_assets::ModelAnimations)>,
        benilla_world::rig_anim::PaneAnimate,
    )>,
    // Variation -1 is a frequency-weighted roll off the CRT LCG, the same generator the world's
    // picks use.
    mut rng: ResMut<benilla_assets::AnimRng>,
) {
    let Some(anim_data) = anim_data.as_deref() else {
        return;
    };
    let now = clock.now_ms as f64 / 1000.0;
    // The turns that write their player pose their doll again in this paint (`0x95ff39`).
    let mut turned = Vec::new();
    for booth in booths.0.values_mut() {
        if !booth.live {
            continue;
        }
        // The frame's copy plays the turn (`SetRotation` arms the frame's model), a stand-in's
        // mirror on the stage's root.
        let model = booth.copy.unwrap_or(booth.root);
        let mut players = rigs.p0();
        let Ok((mut player, anims)) = players.get_mut(model) else {
            // No rig: a turn in flight names a player that is gone.
            booth.turn.rebaked();
            continue;
        };
        let turn = &booth.turn;
        let blending = player.bone(0).is_some_and(|b| b.outgoing.clip.is_some());
        if turn.spun.is_some() || turn.shuffle.is_some() || blending {
            turned.push(model);
        }
        step_turn(
            &mut player,
            anims,
            &anim_data.0,
            &mut rng,
            &mut booth.turn,
            now,
        );
    }
    if !turned.is_empty() {
        rigs.p1().trees(&turned);
    }
}

/// One booth's turn for one frame, apart from the ECS so a test can step it at chosen times.
fn step_turn(
    player: &mut AnimPlayer,
    anims: &benilla_assets::ModelAnimations,
    catalog: &benilla_formats::AnimDataCatalog,
    rng: &mut benilla_assets::AnimRng,
    turn: &mut super::Turn,
    now: f64,
) {
    let now_ms = (now * 1000.0).round() as i64;
    // Arm: the reference compares the id against the root bone's, so a held direction arms once and
    // loops while a reversal restarts from t = 0.
    if let Some(want) = turn.spun.take() {
        let armed = turn.shuffle.map_or(STAND, |(id, _)| id);
        if want == armed {
            // Same direction held, or Stand sent to a standing doll: only the deadline moves.
            if let Some((_, until)) = turn.shuffle.as_mut() {
                *until = now + SHUFFLE_HOLD_SECS;
            }
        } else if arm_turn(player, anims, catalog, rng, want, now_ms) {
            // Equal facings and NaN arm Stand, which schedules no expiry.
            turn.shuffle = (want != STAND).then_some((want, now + SHUFFLE_HOLD_SECS));
        }
    }
    // Expire: the arrow came up, so back to Stand, re-rolled and blended.
    if let Some((_, until)) = turn.shuffle {
        if now > until {
            arm_turn(player, anims, catalog, rng, STAND, now_ms);
            turn.shuffle = None;
        }
    }
    // Expire finished outgoing blends on the player.
    player.step_clocks(now_ms);
}

/// A node under a billboard: its pose and its children.
type UnderCard = (
    &'static Transform,
    &'static mut GlobalTransform,
    Option<&'static Children>,
);

/// Faces each [`BoothBillboard`] to the booth camera sharing its render layer: the local rotation
/// cancels the joint's world rotation. The cards draw with their model frame in this paint
/// (`0x4a8720`), so a turned card and what hangs under it are placed here. A model frame view draws
/// unculled (`scene_seen` reads flags and layers, not the pose), so a turn changes no view
/// membership.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn face_booth_billboards(
    cams: Query<(&GlobalTransform, &RenderLayers, &Camera), With<super::BoothCam>>,
    mut nodes: ParamSet<(
        Query<&GlobalTransform, (Without<BoothBillboard>, Without<super::BoothCam>)>,
        Query<UnderCard, (Without<BoothBillboard>, Without<super::BoothCam>)>,
    )>,
    mut cards: Query<
        (
            &BoothBillboard,
            &ChildOf,
            &RenderLayers,
            &mut Transform,
            &mut GlobalTransform,
            Option<&Children>,
        ),
        Without<super::BoothCam>,
    >,
) {
    let mut under: Vec<(Entity, GlobalTransform)> = Vec::new();
    for (card, child_of, layers, mut tf, mut global, children) in &mut cards {
        let Some((cam, _, _)) = cams
            .iter()
            // A parked camera's cards re-face on its first awake frame.
            .find(|(_, l, c)| c.is_active && l.intersects(layers))
        else {
            continue; // or the booth is torn down
        };
        let Ok(joint) = nodes.p0().get(child_of.parent()).copied() else {
            continue;
        };
        let basis = benilla_world::billboard::billboard_basis(
            card.kind,
            Quat::IDENTITY,
            *cam.forward(),
            *cam.right(),
            *cam.up(),
        );
        let rotation = joint.rotation().inverse() * basis;
        if tf.rotation == rotation {
            continue;
        }
        tf.rotation = rotation;
        *global = benilla_world::rig_anim::world_of(Some(&joint), &tf);
        under.extend(
            children
                .into_iter()
                .flat_map(|c| c.iter())
                .map(|c| (c, *global)),
        );
    }
    // What hangs under a turned card follows it.
    let mut below = nodes.p1();
    while let Some((e, parent)) = under.pop() {
        let Ok((local, mut global, children)) = below.get_mut(e) else {
            continue;
        };
        *global = benilla_world::rig_anim::world_of(Some(&parent), local);
        under.extend(
            children
                .into_iter()
                .flat_map(|c| c.iter())
                .map(|c| (c, *global)),
        );
    }
}

/// Spends each [`BoothMatAlpha`] part's alpha, as the world's visibility pass does: the sampled
/// material alpha, the instance alpha and the model frame's pane alpha (`0x95fb40` -> model
/// `+0x178`, folded into the model's `+0x19c` at `0x82f1ad`/`0x82f288` and `+0x198` at
/// `0x82f26e`). `A < 0.0001` hides it, since the reference culls before reading the blend mode; while
/// `A < 0.99999` (`0x821a20`) the part draws through its blend twin (and its z-fill twin), and at
/// 1 its steady material. A frame's effect batch with an alpha of its own picks from its
/// [`benilla_world::model_fade::AlphaTwin`] the same way, as the world's walk picks it, and a base
/// material blending above AlphaKey takes the blend twin at every alpha (`0x821f32`-`0x821f4c`).
/// The alpha field is written alone, keeping the rig slot. Writes on change only. A frame's batch
/// is left alone until its frame's light reaches it ([`super::frame_units::FrameRelit`]).
/// `Visibility` is required, not optional: every marked part has a `Mesh3d`, which requires it.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn push_booth_mat_alpha(
    alphas: Res<crate::model_frame::ModelFrameAlphas>,
    mut parts: Query<
        (
            &BoothMatAlpha,
            Option<&benilla_world::doodad_anim::MatAnim>,
            &mut bevy::mesh::MeshTag,
            &mut Visibility,
            Option<&FadeMaterials>,
            Option<&mut bevy::prelude::MeshMaterial3d<WowModelMaterial>>,
            Option<&benilla_world::model_fade::AlphaTwin>,
            Option<&super::frame_units::FrameRelit>,
        ),
        With<BoothMatAlpha>,
    >,
) {
    for (marker, anim, mut tag, mut vis, fm, mat, own, relit) in &mut parts {
        if relit.is_some_and(|r| !r.0) {
            continue; // a frame's batch its frame's light has not reached: `frame_lights` holds it
        }
        let (anim_alpha, anim_factor) = anim.map_or((1.0, 1.0), |a| (a.current, a.factor));
        let pane_alpha = marker
            .slot
            .and_then(|s| alphas.0.get(&s).copied())
            .unwrap_or(1.0);
        let alpha = marker.base * anim_alpha * pane_alpha;
        // `Inherited`, so a hidden bake root still hides its parts.
        let want = if benilla_formats::batch_draws(alpha) {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        // The part draws with its model frame in this paint (`0x4a8720`), which lists it after.
        if *vis != want {
            *vis = want;
        }
        let bits =
            benilla_world::mesh_tag::with_alpha(tag.0, marker.base * anim_factor * pane_alpha);
        if tag.0 != bits {
            tag.0 = bits;
        }
        let partial = benilla_world::model_render::is_partial_alpha(alpha);
        match (fm, own, mat) {
            (Some(fm), _, Some(mut mat)) => fm.apply(&mut mat, partial),
            (None, Some(own), Some(mut mat)) => {
                let want = if own.always_transparent || partial {
                    &own.blend
                } else {
                    &own.steady
                };
                if mat.0 != *want {
                    mat.0 = want.clone();
                }
            }
            _ => {}
        }
    }
}

/// Scales each booth emitter's particles by its model frame's pane alpha: 12340 folds the frame
/// fade `+0x178` into the model's `+0x198` (`0x82f26e`) and clamps that into the emitter's `+0x130`
/// (`0x830c05`, stored `0x830c29`).
pub(super) fn push_booth_pane_emitters(
    alphas: Res<crate::model_frame::ModelFrameAlphas>,
    mut emitters: Query<(
        &BoothEmitter,
        &mut benilla_world::particles::ParticleEmitter,
    )>,
) {
    for (marker, mut em) in &mut emitters {
        let alpha = marker
            .slot
            .and_then(|s| alphas.0.get(&s).copied())
            .unwrap_or(1.0);
        em.set_alpha(alpha);
    }
}

/// As [`push_booth_pane_emitters`], for the ribbons: 12340 multiplies the model's `+0x198` into
/// each ribbon's sampled alpha (`0x828d71`).
pub(super) fn push_booth_pane_ribbons(
    alphas: Res<crate::model_frame::ModelFrameAlphas>,
    mut ribbons: Query<(&BoothEmitter, &mut benilla_world::ribbons::RibbonTrail)>,
) {
    for (marker, mut trail) in &mut ribbons {
        let alpha = marker
            .slot
            .and_then(|s| alphas.0.get(&s).copied())
            .unwrap_or(1.0);
        trail.set_alpha(alpha);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_world::doodad_anim::MatAnim;

    /// A constant authored alpha, the shape the glue scenes use (UI_Tauren's vignette is 0.55).
    fn constant_alpha(v: f32) -> std::sync::Arc<benilla_formats::AlphaAnim> {
        std::sync::Arc::new(
            benilla_formats::AlphaAnim::new(vec![benilla_formats::AlphaSeq {
                color: None,
                weight: Some(benilla_formats::ScalarAnim {
                    period: 0.0,
                    step: true,
                    wrap: true, // period 0: a constant has no clock
                    gseq: false,
                    keys: vec![(0.0, v)],
                }),
            }])
            .expect("a dimming constant is worth carrying"),
        )
    }

    /// An item glow fading in over a second reads its first frame in a round portrait, whenever the
    /// portrait is shot, and runs in a live pane.
    #[test]
    fn a_still_takes_an_attached_models_first_frame() {
        let fade = std::sync::Arc::new(
            benilla_formats::AlphaAnim::new(vec![benilla_formats::AlphaSeq {
                color: None,
                weight: Some(benilla_formats::ScalarAnim {
                    period: 1.0,
                    step: false,
                    wrap: true,
                    gseq: false,
                    keys: vec![(0.0, 0.25), (1.0, 1.0)],
                }),
            }])
            .expect("a keyed fade is worth carrying"),
        );
        let ghost = BoothInstance { alpha: 0.5 };
        let (base, tag, sampler) = attached_alpha(Some(&fade), ghost, BoothMotion::Frozen);
        assert_eq!((base, tag), (0.125, 0.125));
        assert!(sampler.is_none(), "nothing moves it off the first frame");
        let (base, tag, sampler) = attached_alpha(Some(&fade), ghost, BoothMotion::Loop);
        assert_eq!((base, tag), (0.5, 0.125));
        assert!(sampler.is_some());
    }

    /// A constant alpha is in the batch's material, so the tag leaves it out; the sampler still
    /// carries it to the cull and the material pick, in a round portrait as in a live pane.
    #[test]
    fn an_attached_models_constant_alpha_is_not_applied_twice() {
        let constant = std::sync::Arc::new(
            benilla_formats::AlphaAnim::new(vec![benilla_formats::AlphaSeq {
                color: None,
                weight: Some(benilla_formats::ScalarAnim {
                    period: 0.0,
                    step: true,
                    wrap: true,
                    gseq: false,
                    keys: vec![(0.0, 0.25)],
                }),
            }])
            .expect("a constant is worth carrying")
            .in_material(),
        );
        let ghost = BoothInstance { alpha: 0.5 };
        for motion in [BoothMotion::Frozen, BoothMotion::Loop] {
            let (base, tag, sampler) = attached_alpha(Some(&constant), ghost, motion);
            assert_eq!((base, tag), (0.5, 0.5));
            assert_eq!(sampler.map(|s| s.current), Some(0.25));
        }
    }

    fn booth_marker(slot: Option<crate::ui_pass::ModelSlot>) -> BoothMatAlpha {
        BoothMatAlpha { base: 1.0, slot }
    }

    /// A writer that clobbered bits 19..=29 would unbind the skinned part's palette.
    #[test]
    fn the_booth_alpha_writer_preserves_the_rig_slot() {
        let mut app = App::new();
        app.init_resource::<crate::model_frame::ModelFrameAlphas>();
        app.add_systems(Update, push_booth_mat_alpha);
        let rig_slot = 7u16;
        let anim = MatAnim::driving_tag(constant_alpha(0.55), 0.0, None);
        let part = app
            .world_mut()
            .spawn((
                bevy::mesh::MeshTag(benilla_world::mesh_tag::spawn_tag(rig_slot, 1.0)),
                anim,
                booth_marker(None),
                // A real booth part's `Mesh3d` requires `Visibility` and `Transform`, which the
                // writer takes with what the passes derive from them.
                Visibility::Inherited,
                Transform::IDENTITY,
            ))
            .id();
        app.update();

        let tag = app
            .world()
            .entity(part)
            .get::<bevy::mesh::MeshTag>()
            .unwrap();
        assert_eq!(
            benilla_world::mesh_tag::rig_of(tag.0),
            rig_slot,
            "the palette slot must survive an alpha write"
        );
        let alpha = benilla_world::mesh_tag::alpha_of(tag.0);
        assert!(
            (alpha - 0.55).abs() <= 1.0 / 63.0,
            "authored 0.55 reached the tag (got {alpha})"
        );
    }

    /// A pane's emitters and trails rank in its model's transparent order (`0x81ef30`), in the group
    /// [`insert_sort`] gives the model's batches.
    #[test]
    fn a_panes_effects_rank_among_its_models_batches() {
        use benilla_world::{particles::ParticleEmitter, ribbons::RibbonTrail};
        let emitters = [benilla_assets::ModelEmitter {
            def: benilla_world::testing::plain_particle_def(),
            texture: Some(Handle::default()),
            bone_pivot: [0.0; 3],
            billboard: None,
            recursion: None,
            geometry: None,
            owner_reach: 0.0,
            water_bound: (Vec3::ZERO, 0.0),
            idle_seq: 0,
        }];
        let ribbons = [benilla_assets::ModelRibbon {
            def: benilla_world::testing::plain_ribbon_def(),
            texture: Some(Handle::default()),
            bone_pivot: [0.0; 3],
            owner_reach: 0.0,
            water_bound: (Vec3::ZERO, 0.0),
        }];
        let mut world = World::new();
        let root = world.spawn(Transform::IDENTITY).id();
        let mut rig = BoothRig {
            root,
            rig: None,
            slot: 0,
            items: Vec::new(),
        };
        let mut queue = bevy::ecs::world::CommandQueue::default();
        let spawned = spawn_pane_effects(
            &mut Commands::new(&mut queue, &world),
            &mut rig,
            root,
            &RenderLayers::layer(9),
            None,
            false,
            crate::entities::DisplayEffects {
                emitters: &emitters,
                ribbons: &ribbons,
            },
        );
        assert_eq!(spawned, (1, 1));
        queue.apply(&mut world);
        let mut clouds = world.query::<&ParticleEmitter>();
        let cloud = clouds.single(&world).expect("one emitter").sort_group();
        let mut trails = world.query::<&RibbonTrail>();
        let trail = trails.single(&world).expect("one trail").sort_group();
        let model = Some(root.to_bits());
        assert_eq!((cloud, trail), (model, model));
    }

    /// The reference culls the batch before reading the blend mode.
    #[test]
    fn a_batch_the_artist_zeroed_in_this_sequence_is_culled_not_merely_dimmed() {
        let mut app = App::new();
        app.init_resource::<crate::model_frame::ModelFrameAlphas>();
        app.add_systems(Update, push_booth_mat_alpha);
        let spawn = |app: &mut App, v: f32| {
            app.world_mut()
                .spawn((
                    bevy::mesh::MeshTag(benilla_world::mesh_tag::spawn_tag(0, 1.0)),
                    MatAnim::driving_tag(constant_alpha(v), 0.0, None),
                    booth_marker(None),
                    Visibility::Inherited,
                    Transform::IDENTITY,
                ))
                .id()
        };
        // The Voidwalker's Stand: the shoulder shackles keyed to 0, the wrist pair left at 1.
        let shoulder = spawn(&mut app, 0.0);
        let wrist = spawn(&mut app, 1.0);
        app.update();

        let vis = |app: &App, e: Entity| *app.world().entity(e).get::<Visibility>().unwrap();
        assert_eq!(
            vis(&app, shoulder),
            Visibility::Hidden,
            "A <= 0 is a disappearance, not a fade to nothing — an Opaque draw ignores the tag"
        );
        assert_eq!(
            vis(&app, wrist),
            Visibility::Inherited,
            "and a live batch stays drawable — Inherited, so a hidden bake root still wins"
        );

        // A batch keyed back on comes back.
        app.world_mut()
            .entity_mut(shoulder)
            .insert(MatAnim::driving_tag(constant_alpha(1.0), 0.0, None));
        app.update();
        assert_eq!(
            vis(&app, shoulder),
            Visibility::Inherited,
            "the cull tracks the sample; it does not latch"
        );
    }

    /// `LShoulder_Mail_PVPAlliance_C_01`'s billboard bone 1 pivot and sparkle emitter (raw WoW
    /// model space), under a posed joint whose rotation the frame must cancel: the emitter lands
    /// 0.24 yd behind the pivot along the booth camera's view axis and follows the camera.
    #[test]
    fn a_booth_billboard_frame_puts_an_item_emitter_behind_its_pivot() {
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
        app.add_systems(Update, face_booth_billboards);
        let layer = RenderLayers::layer(9);
        // The booth camera, aimed off every world axis so nothing can pass by coincidence.
        let mut cam_tf = Transform::from_translation(Vec3::new(1.1, 1.6, 2.4))
            .looking_at(Vec3::new(0.0, 1.1, 0.0), Vec3::Y);
        let cam = app
            .world_mut()
            .spawn((
                crate::portrait::BoothCam("glue".to_string()),
                // The facer skips an inactive camera; the default is active.
                Camera::default(),
                GlobalTransform::from(cam_tf),
                layer.clone(),
            ))
            .id();
        // The item's host: the shoulder attach point under a joint holding a Stand-pose rotation.
        let host_tf = Transform {
            translation: Vec3::new(0.21, 1.42, 0.06),
            rotation: Quat::from_euler(EulerRot::YXZ, 0.7, -0.3, 0.2),
            scale: Vec3::ONE,
        };
        let host_gt = GlobalTransform::from(host_tf);
        let host = app.world_mut().spawn(host_gt).id();
        let frame = app
            .world_mut()
            .spawn((
                Transform::from_translation(wow_to_bevy(PIVOT)),
                layer.clone(),
                ChildOf(host),
                BoothBillboard::frame(BillboardKind::Spherical),
            ))
            .id();
        let pivot_world = host_gt.transform_point(wow_to_bevy(PIVOT));

        // The system writes the frame's local transform; this composes it as the animate would.
        let sparkle_offset = |app: &App| {
            let local_tf = *app.world().entity(frame).get::<Transform>().unwrap();
            let world = host_gt.mul_transform(local_tf).compute_transform();
            assert!(
                (world.translation - pivot_world).length() < 1e-5,
                "the frame sits AT the billboard pivot — only the rotation is replaced"
            );
            world.transform_point(local) - pivot_world
        };

        app.update();
        let fwd = *cam_tf.forward();
        let sparkle = sparkle_offset(&app);
        assert!(
            (sparkle.dot(fwd) - 0.240).abs() < 2e-3,
            "0.24 yd along the BOOTH camera's view axis, away from the eye: {sparkle:?}"
        );
        assert!(
            (sparkle - fwd * sparkle.dot(fwd)).length() < 0.025,
            "…and all but ~2 cm of the offset is in that one axis: {sparkle:?}"
        );

        // Move the booth camera, as the preview's yaw drag does relative to the model.
        cam_tf = Transform::from_translation(Vec3::new(-2.6, 1.0, 0.4))
            .looking_at(Vec3::new(0.0, 1.1, 0.0), Vec3::Y);
        app.world_mut()
            .entity_mut(cam)
            .insert(GlobalTransform::from(cam_tf));
        app.update();
        let turned = sparkle_offset(&app);
        let fwd2 = *cam_tf.forward();
        assert!(
            (turned.dot(fwd2) - 0.240).abs() < 2e-3
                && (turned - fwd2 * turned.dot(fwd2)).length() < 0.025,
            "the same 0.24 yd, now along the new view axis: {turned:?}"
        );
        assert!(
            (turned - sparkle).length() > 0.2,
            "…which means it MOVED — a rest-pose placement would not have"
        );
    }

    /// A static part draws at bind pose, so it keeps the ordinary test as the control.
    #[test]
    fn a_skinned_booth_part_is_never_frustum_culled() {
        let mut app = App::new();
        benilla_world::rig_anim::place_plugin(&mut app);

        // A two-bone rest skeleton, enough for `RigPose::new` and a real palette slot.
        let skeleton = benilla_assets::ModelSkeleton {
            joints: vec![
                benilla_assets::ModelJoint {
                    parent: -1,
                    local_translation: Vec3::ZERO,
                    billboard: None,
                    parent_arm: None,
                },
                benilla_assets::ModelJoint {
                    parent: 0,
                    local_translation: Vec3::Y,
                    billboard: None,
                    parent_arm: None,
                },
            ],
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        };
        let ibp = Handle::default();
        // One skinned batch and one static one, through the same call.
        let parts = vec![
            BoothPart {
                sort: None,
                skinned: Some(Handle::default()),
                static_mesh: Handle::default(),
                material: Handle::default(),
                alpha_anim: None,
                twins: BoothTwins::default(),
                mat_anim: false,
            },
            BoothPart {
                sort: None,
                skinned: None,
                static_mesh: Handle::default(),
                material: Handle::default(),
                alpha_anim: None,
                twins: BoothTwins::default(),
                mat_anim: false,
            },
        ];

        let root = app.world_mut().spawn(Transform::IDENTITY).id();
        let mut palettes = app
            .world_mut()
            .remove_resource::<benilla_world::rig_palette::RigPalettes>()
            .expect("just inserted");
        let mut queue = bevy::ecs::world::CommandQueue::default();
        {
            let mut commands = Commands::new(&mut queue, app.world());
            spawn_booth_model(
                &mut commands,
                &mut palettes,
                root,
                RenderLayers::layer(9),
                &parts,
                &[],
                Some((&skeleton, &ibp, None)),
                None,
                BoothMotion::Frozen,
                [false, false],
                &[],
                BoothInstance::default(),
            )
            .finish(&mut commands);
        }
        app.world_mut().insert_resource(palettes);
        queue.apply(app.world_mut());

        let children: Vec<Entity> = app
            .world()
            .entity(root)
            .get::<Children>()
            .expect("the bake spawned its parts")
            .iter()
            .collect();
        let rigged: Vec<Entity> = children
            .iter()
            .copied()
            .filter(|e| {
                app.world()
                    .entity(*e)
                    .contains::<benilla_world::rig_palette::RigPart>()
            })
            .collect();
        assert_eq!(rigged.len(), 1, "one of the two batches skins");
        assert!(
            app.world()
                .entity(rigged[0])
                .contains::<bevy::camera::visibility::NoFrustumCulling>(),
            "a palette-skinned booth part must not be tested against its bind-pose bound"
        );
        let statics: Vec<Entity> = children
            .iter()
            .copied()
            .filter(|e| !rigged.contains(e))
            .collect();
        assert!(
            statics.iter().all(|e| !app
                .world()
                .entity(*e)
                .contains::<bevy::camera::visibility::NoFrustumCulling>()),
            "…and the static twin keeps the ordinary test — its own box IS where it draws"
        );
    }

    /// A worn item whose own bones move poses on a rig of its own in a booth, as a model frame's
    /// attachment pass animates each child on its own sequence and the frame's scene clock
    /// (`0x82e550`, `0x82f0f0`; the frame advances its own scene at `0x960313`): its parts share one
    /// root on the seat, with its own palette slot, a pose and a player on its idle, looping live
    /// and held at t = 0 in a still, its global-sequence bones too: driven live, sampled at t = 0
    /// in a still, as the body's. A resting item keeps the bind-pose mesh on the body's slot, and
    /// so does a posed one when the palette has no slot left for it.
    #[test]
    fn a_booth_poses_a_worn_item_whose_bones_move_on_its_own_rig() {
        use std::sync::Arc;
        let joint = |parent| benilla_assets::ModelJoint {
            parent,
            local_translation: Vec3::ZERO,
            billboard: None,
            parent_arm: None,
        };
        let skeleton = |n: usize| benilla_assets::ModelSkeleton {
            joints: (0..n).map(|i| joint(i as i16 - 1)).collect(),
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        };
        // The helm's one sequence, Stand, which keys its root down onto the head.
        let mut anims = turning_model();
        anims.clips.truncate(1);
        anims.first_seq = Some(0);
        // A bone on a global sequence (a lens that turns), whose t = 0 key is off its rest.
        let lens_at_zero = Vec3::new(0.0, 0.25, 0.0);
        anims.global_bones = vec![benilla_assets::GlobalBone {
            bone: 1,
            translation: Some(benilla_assets::GlobalSeqChannel {
                period: 1.0,
                keys: vec![(0.0, lens_at_zero), (0.5, Vec3::new(0.0, 0.5, 0.0))],
            }),
            rotation: None,
            scale: None,
        }];
        let helm = Arc::new(super::super::RiderPose {
            skeleton: skeleton(2),
            inverse_bindposes: Handle::default(),
            animations: anims,
        });
        let seat = Vec3::new(0.0, 1.7, 0.1);
        let rider = |pose: Option<super::super::PosedRider>| BoothRider {
            mesh: Handle::default(),
            material: Handle::default(),
            bone: 1,
            offset: seat,
            twins: BoothTwins::default(),
            alpha_anim: None,
            mat_anim: false,
            sort: None,
            pose,
        };
        let posed = || {
            Some(super::super::PosedRider {
                skinned: Handle::default(),
                rig: helm.clone(),
            })
        };
        let bake = |motion, full: bool| {
            let mut app = App::new();
            benilla_world::rig_anim::place_plugin(&mut app);
            let root = app.world_mut().spawn(Transform::IDENTITY).id();
            let mut palettes = app
                .world_mut()
                .remove_resource::<benilla_world::rig_palette::RigPalettes>()
                .expect("just inserted");
            if full {
                // Every slot taken but one, which the body takes.
                let mut taken = Vec::new();
                while let Some(skin) = benilla_world::rig_palette::RigSkin::allocate_bones(
                    &mut palettes,
                    1,
                    Handle::default(),
                ) {
                    taken.push(skin.slot);
                }
                palettes.free(taken.pop().expect("a fresh palette has slots"));
            }
            let mut queue = bevy::ecs::world::CommandQueue::default();
            let body_slot;
            {
                let mut commands = Commands::new(&mut queue, app.world());
                // Two parts of the posed helm and one resting item at the same seat.
                let rig = spawn_booth_model(
                    &mut commands,
                    &mut palettes,
                    root,
                    RenderLayers::layer(9),
                    &[],
                    &[rider(posed()), rider(posed()), rider(None)],
                    Some((&skeleton(3), &Handle::default(), None)),
                    None,
                    motion,
                    [false, false],
                    &[],
                    BoothInstance::default(),
                );
                body_slot = rig.slot();
                assert_eq!(
                    rig.item_slots().count(),
                    usize::from(!full),
                    "one rig for the helm's two parts, none from a full palette"
                );
                rig.finish(&mut commands);
            }
            app.world_mut().insert_resource(palettes);
            queue.apply(app.world_mut());
            (app, root, body_slot)
        };

        for motion in [BoothMotion::Loop, BoothMotion::Frozen] {
            let (mut app, root, body_slot) = bake(motion, false);
            let items = app
                .world()
                .get::<StageItems>(root)
                .expect("the stage lists its posed items, to park them with it")
                .0
                .clone();
            assert_eq!(items.len(), 1);
            let item = app.world().entity(items[0]);
            let skin = item
                .get::<benilla_world::rig_palette::RigSkin>()
                .expect("the helm has a palette slot of its own");
            let item_slot = skin.slot;
            assert!(item_slot != 0 && item_slot != body_slot);
            assert!(
                item.contains::<benilla_world::rig_anim::RigPose>()
                    && item.contains::<super::super::StageRig>(),
                "…a pose, on a stage the world's parker leaves alone"
            );
            assert_eq!(item.get::<Transform>().unwrap().translation, seat);
            let player = item.get::<AnimPlayer>().expect("…and its own clock");
            let b = player.bone(0).expect("playing its idle");
            assert_eq!(b.current.clip, Some(0));
            match motion {
                BoothMotion::Loop => assert!(
                    b.current.rate != 0.0 && b.current.looping,
                    "a live pane loops the helm's idle"
                ),
                BoothMotion::Frozen => assert_eq!(b.current.rate, 0.0, "a still holds its t = 0"),
            }
            let lens = item
                .get::<benilla_world::rig_anim::RigPose>()
                .expect("checked above")
                .locals[1]
                .translation;
            match motion {
                BoothMotion::Loop => assert!(
                    item.contains::<benilla_world::rig_anim::GlobalSeqDrive>(),
                    "a live pane drives the helm's global-sequence bone on its clock"
                ),
                BoothMotion::Frozen => assert!(
                    !item.contains::<benilla_world::rig_anim::GlobalSeqDrive>()
                        && lens == lens_at_zero,
                    "a still holds the helm's global-sequence bone at its t = 0 key, got {lens}"
                ),
            }
            let mut parts = app.world_mut().query::<(&ChildOf, &bevy::mesh::MeshTag)>();
            let tags: Vec<(Entity, u16)> = parts
                .iter(app.world())
                .map(|(up, tag)| (up.parent(), benilla_world::mesh_tag::rig_of(tag.0)))
                .collect();
            let on_item: Vec<_> = tags.iter().filter(|(up, _)| *up == items[0]).collect();
            assert_eq!(on_item.len(), 2, "both helm parts hang on its root");
            assert!(on_item.iter().all(|&&(_, slot)| slot == item_slot));
            let resting: Vec<_> = tags.iter().filter(|(up, _)| *up != items[0]).collect();
            assert_eq!(
                resting.len(),
                1,
                "a resting item keeps the bind-pose mesh on the seat"
            );
            assert_eq!(resting[0].1, body_slot, "…on the body's slot");
        }

        // A palette with no slot for the helm seats its parts at their bind pose on the body's
        // slot, as before.
        let (mut app, root, body_slot) = bake(BoothMotion::Loop, true);
        assert_ne!(body_slot, 0, "the body took the last slot");
        assert!(
            app.world().get::<StageItems>(root).is_none(),
            "no posed item to park"
        );
        let mut parts = app.world_mut().query::<(
            &bevy::mesh::MeshTag,
            Has<benilla_world::rig_palette::RigPart>,
        )>();
        let tags: Vec<(u16, bool)> = parts
            .iter(app.world())
            .map(|(tag, skinned)| (benilla_world::mesh_tag::rig_of(tag.0), skinned))
            .collect();
        assert_eq!(tags.len(), 3, "all three parts are drawn");
        assert!(
            tags.iter()
                .all(|&(slot, skinned)| slot == body_slot && !skinned),
            "each as the bind-pose mesh on the body's slot, got {tags:?}"
        );
    }

    /// A booth rolls a posed item's idle variations as the world does: a live one at the arm (in
    /// the bake, so its first frame shows the pick) and at each loop's end (`0x832cdf`,
    /// `0x8320f6`), a still once at the bake, since the portrait's arm (`0x61982c`, variation 0)
    /// pins the body alone and each item's load arm rolls with variation −1 (`0x8342e9`). One
    /// Stand has nothing to roll.
    #[test]
    fn a_booth_rolls_a_posed_items_idle_variations() {
        use bevy::ecs::system::RunSystemOnce;
        // Where each Stand keys the helm's bone 1 at t = 0: the head, and the one a roll lands on.
        const HEAD_STAND_Y: f32 = -0.2;
        const ROLLED_STAND_Y: f32 = 0.3;

        let skeleton = benilla_assets::ModelSkeleton {
            joints: (0..2)
                .map(|i| benilla_assets::ModelJoint {
                    parent: i - 1,
                    local_translation: Vec3::ZERO,
                    billboard: None,
                    parent_arm: None,
                })
                .collect(),
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        };
        let rolls = |stands: usize, motion| {
            // `turning_model`'s first two clips are both Stand.
            let mut anims = turning_model();
            anims.clips.truncate(stands);
            // Each Stand keys the helm's bone 1 to a place of its own, so the bake's pose tells
            // which one it sampled.
            let mut pose = benilla_assets::PoseSource {
                bone_parents: vec![-1, 0],
                ..Default::default()
            };
            for y in [HEAD_STAND_Y, ROLLED_STAND_Y] {
                let mut keys = benilla_assets::PoseClip::default();
                keys.push(benilla_assets::PoseBone {
                    bone: 1,
                    translation: benilla_assets::PoseTrack::new(&[(0.0, Vec3::new(0.0, y, 0.0))]),
                    rotation: benilla_assets::PoseTrack::default(),
                    scale: benilla_assets::PoseTrack::default(),
                });
                pose.clips.push(keys);
            }
            anims.pose = std::sync::Arc::new(pose);
            let helm = std::sync::Arc::new(super::super::RiderPose {
                skeleton: skeleton.clone(),
                inverse_bindposes: Handle::default(),
                animations: anims,
            });
            let mut app = App::new();
            benilla_world::rig_anim::place_plugin(&mut app);
            app.init_resource::<benilla_assets::AnimRng>();
            // The seat stays where it is spawned through the bake and the paint below: 12340
            // poses an attached model whether or not its bone moved (`0x82e608`, `0x82e6fd`).
            let root = app.world_mut().spawn(Transform::IDENTITY).id();
            let mut palettes = app
                .world_mut()
                .remove_resource::<benilla_world::rig_palette::RigPalettes>()
                .expect("just inserted");
            let mut queue = bevy::ecs::world::CommandQueue::default();
            {
                let mut commands = Commands::new(&mut queue, app.world());
                let rider = BoothRider {
                    mesh: Handle::default(),
                    material: Handle::default(),
                    bone: 1,
                    offset: Vec3::ZERO,
                    twins: BoothTwins::default(),
                    alpha_anim: None,
                    mat_anim: false,
                    sort: None,
                    pose: Some(super::super::PosedRider {
                        skinned: Handle::default(),
                        rig: helm,
                    }),
                };
                let rig = spawn_booth_model(
                    &mut commands,
                    &mut palettes,
                    root,
                    RenderLayers::layer(9),
                    &[],
                    &[rider],
                    Some((&skeleton, &Handle::default(), None)),
                    None,
                    motion,
                    [false, false],
                    &[],
                    BoothInstance::default(),
                );
                rig.finish(&mut commands);
            }
            app.world_mut().insert_resource(palettes);
            queue.apply(app.world_mut());
            let items = app
                .world()
                .get::<StageItems>(root)
                .expect("the helm is posed")
                .0
                .clone();
            // What the bake's first pose sees, then what the roll system leaves a frame later.
            let seen = |app: &App| {
                let item = app.world().entity(items[0]);
                let player = item.get::<AnimPlayer>().expect("the helm's player");
                let b = player.bone(0).expect("the helm plays its idle");
                assert!(b.outgoing.clip.is_none(), "one Stand at a time");
                (
                    item.contains::<crate::entities::ItemIdleRoll>(),
                    b.current.clip.expect("armed"),
                    b.current.rate == 0.0,
                )
            };
            let baked = seen(&app);
            // The pose the bake's own `pose_scene` wrote: a roll taken after it would leave the
            // player on the rolled Stand but this bone where the head keys it.
            let posed = app
                .world()
                .get::<benilla_world::rig_anim::RigPose>(items[0])
                .expect("the helm's pose")
                .locals[1]
                .translation
                .y;
            app.init_resource::<Time>();
            app.world_mut()
                .run_system_once(crate::entities::roll_item_idle)
                .expect("the roll runs");
            assert_eq!(seen(&app), baked, "the next frame keeps the bake's roll");
            if stands == 2 {
                // A later pane paint, the seat still: the helm's player switched to the head's
                // Stand is posed in that paint, as the frame's animate poses it each time.
                let head_clip = app
                    .world()
                    .get::<benilla_assets::ModelAnimations>(items[0])
                    .unwrap()
                    .clips[0]
                    .clone();
                {
                    let mut item = app.world_mut().entity_mut(items[0]);
                    let mut player = item.get_mut::<AnimPlayer>().expect("the helm's player");
                    player.arm_held(0, 0, &head_clip, 0, &AnimClock::default());
                }
                benilla_world::rig_anim::animate_trees(app.world_mut(), &[root]);
                let painted = app
                    .world()
                    .get::<benilla_world::rig_anim::RigPose>(items[0])
                    .expect("the helm's pose")
                    .locals[1]
                    .translation
                    .y;
                assert_eq!(
                    painted, HEAD_STAND_Y,
                    "a pane paint poses the helm, its seat still"
                );
            }
            (baked, posed)
        };
        // Every live booth (dressing room, character pane, inspect, character select) bakes
        // through this `Loop` path. The arm's roll is taken before the bake's first pose, so the
        // first frame already shows the rolled Stand: the default stream's first draw (41) lands
        // on the second (clip 1).
        assert_eq!(
            rolls(2, BoothMotion::Loop),
            ((true, 1, false), ROLLED_STAND_Y),
            "a live pane's first frame plays the rolled Stand of the helm's two"
        );
        assert_eq!(
            rolls(1, BoothMotion::Loop),
            ((false, 0, false), HEAD_STAND_Y),
            "…and has nothing to roll with one Stand"
        );
        // The first draw of the default stream (41) passes the head (frequency 1) and lands on
        // the second Stand (clip 1), as the item's load arm rolls it in a still too.
        assert_eq!(
            rolls(2, BoothMotion::Frozen),
            ((false, 1, true), ROLLED_STAND_Y),
            "a still holds t = 0 of the rolled Stand, rolled once at the bake"
        );
        assert_eq!(
            rolls(1, BoothMotion::Frozen),
            ((false, 0, true), HEAD_STAND_Y),
            "…and the only Stand with one"
        );
    }

    /// Every see-through batch reaches the sort with its key (`0x81ef30`): the body's and a worn
    /// item's mesh, card and emitters alike by the booth root (`0x82e371`), or a helm's glow and
    /// the hair would rank at two depths and never by plane.
    #[test]
    fn a_booth_batch_ranks_at_its_top_models_origin() {
        use benilla_world::model_render::M2BatchSort;
        let mut app = App::new();
        benilla_world::rig_anim::place_plugin(&mut app);
        let skeleton = benilla_assets::ModelSkeleton {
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
        let key = |priority_plane| benilla_formats::BatchSort {
            model_depth: true,
            priority_plane,
            ..Default::default()
        };
        let part = BoothPart {
            skinned: None,
            static_mesh: Handle::default(),
            material: Handle::default(),
            alpha_anim: None,
            twins: BoothTwins::default(),
            mat_anim: false,
            sort: Some(key(1)),
        };
        let helm = Vec3::new(0.1, 1.7, 0.0);
        let rider = BoothRider {
            mesh: Handle::default(),
            material: Handle::default(),
            bone: 0,
            offset: helm,
            twins: BoothTwins::default(),
            alpha_anim: None,
            mat_anim: false,
            sort: Some(key(2)),
            pose: None,
        };
        let card = |attached, plane| BoothBillboardSpec {
            mesh: Handle::default(),
            material: Handle::default(),
            bone: 0,
            offset: if attached { helm + Vec3::Y } else { Vec3::ZERO },
            kind: BillboardKind::Spherical,
            twins: BoothTwins::default(),
            alpha_anim: None,
            mat_anim: false,
            sort: Some(key(plane)),
            attached,
        };
        let root = app.world_mut().spawn(Transform::IDENTITY).id();
        let mut palettes = app
            .world_mut()
            .remove_resource::<benilla_world::rig_palette::RigPalettes>()
            .expect("just inserted");
        let mut queue = bevy::ecs::world::CommandQueue::default();
        {
            let mut commands = Commands::new(&mut queue, app.world());
            let mut rig = spawn_booth_model(
                &mut commands,
                &mut palettes,
                root,
                RenderLayers::layer(9),
                &[part],
                &[rider],
                Some((&skeleton, &Handle::default(), None)),
                None,
                BoothMotion::Loop,
                [false, false],
                &[card(false, 3), card(true, 4)],
                BoothInstance::default(),
            );
            let glow = BoothEffects {
                bone: 0,
                offset: helm,
                scale: 1.0,
                emitters: vec![benilla_assets::ModelEmitter {
                    def: benilla_world::testing::plain_particle_def(),
                    texture: Some(Handle::default()),
                    bone_pivot: [0.0; 3],
                    billboard: None,
                    recursion: None,
                    geometry: None,
                    owner_reach: 0.0,
                    water_bound: (Vec3::ZERO, 0.0),
                    idle_seq: 0,
                }],
            };
            spawn_booth_effects(
                &mut commands,
                &mut rig,
                &RenderLayers::layer(9),
                None,
                &[glow],
                BoothInstance::default(),
            );
            rig.finish(&mut commands);
        }
        app.world_mut().insert_resource(palettes);
        queue.apply(app.world_mut());
        let mut sorts = app.world_mut().query::<(&M2BatchSort, &Transform)>();
        let mut found: Vec<_> = sorts
            .iter(app.world())
            .map(|(s, at)| {
                assert_eq!(s.group, root.to_bits());
                let origin = match s.origin {
                    SortOrigin::Part => at.translation,
                    SortOrigin::Entity(e) | SortOrigin::Host(e) => {
                        app.world().get::<Transform>(e).unwrap().translation
                    }
                    SortOrigin::Fixed(p) => p,
                };
                (s.key.priority_plane, origin)
            })
            .collect();
        found.sort_by_key(|(plane, _)| *plane);
        assert_eq!(found, [1, 2, 3, 4].map(|plane| (plane, Vec3::ZERO)));
        let mut clouds = app
            .world_mut()
            .query::<&benilla_world::particles::ParticleEmitter>();
        let cloud = clouds.single(app.world()).expect("the glow's emitter");
        assert_eq!(
            (cloud.sort_group(), cloud.sort_host()),
            (Some(root.to_bits()), Some(root))
        );
    }

    /// A scene spawned late (a return to the login screen) fades its batches on its own Stand clock,
    /// or the login wyrm's body hides mid-perch and leaves its glow.
    #[test]
    fn a_booth_batch_fades_on_its_bakes_clock_not_the_apps() {
        let mut app = App::new();
        benilla_world::rig_anim::place_plugin(&mut app);
        app.init_resource::<Time>();
        app.init_resource::<crate::model_frame::ModelFrameAlphas>();
        app.add_systems(
            Update,
            (
                benilla_world::doodad_anim::sample_mat_anim,
                push_booth_mat_alpha,
            )
                .chain(),
        );
        let skeleton = benilla_assets::ModelSkeleton {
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
        let anims = benilla_assets::ModelAnimations {
            clips: vec![benilla_assets::AnimClip {
                anim_id: 0,
                seq_index: 0,
                looping: true,
                duration: 4.0,
                move_speed: 0.0,
                blend_time: 0.15,
                bounds_center: Vec3::ZERO,
                bounds_radius: 0.0,
                bounds_min: Vec3::ZERO,
                bounds_max: Vec3::ZERO,
                events: Vec::new().into(),
                frequency: 0,
                replay: (0, 0),
                poses_bones: true,
                outgoing_clamps: false,
            }],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        };
        // Hidden for the first 2 s of the 4 s sequence, shown after.
        let alpha = std::sync::Arc::new(
            benilla_formats::AlphaAnim::new(vec![benilla_formats::AlphaSeq {
                color: None,
                weight: Some(benilla_formats::ScalarAnim {
                    period: 4.0,
                    step: true,
                    wrap: true,
                    gseq: false,
                    keys: vec![(0.0, 0.0), (2.0, 1.0)],
                }),
            }])
            .expect("a keyed fade is worth carrying"),
        );
        let parts = vec![BoothPart {
            sort: None,
            skinned: Some(Handle::default()),
            static_mesh: Handle::default(),
            material: Handle::default(),
            alpha_anim: Some(alpha),
            twins: BoothTwins::default(),
            mat_anim: false,
        }];
        let root = app.world_mut().spawn(Transform::IDENTITY).id();
        let mut palettes = app
            .world_mut()
            .remove_resource::<benilla_world::rig_palette::RigPalettes>()
            .expect("just inserted");
        let mut queue = bevy::ecs::world::CommandQueue::default();
        {
            let mut commands = Commands::new(&mut queue, app.world());
            spawn_booth_model(
                &mut commands,
                &mut palettes,
                root,
                RenderLayers::layer(9),
                &parts,
                &[],
                Some((&skeleton, &Handle::default(), Some(&anims))),
                None,
                BoothMotion::Loop,
                [false, false],
                &[],
                BoothInstance::default(),
            )
            .finish(&mut commands);
        }
        app.world_mut().insert_resource(palettes);
        queue.apply(app.world_mut());
        // The app has run 0.5 s; the scene's Stand stands at 3 s.
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(std::time::Duration::from_millis(500));
        app.world_mut()
            .entity_mut(root)
            .get_mut::<AnimPlayer>()
            .expect("the bake armed Stand")
            .seek_bone_ms(0, 3000, 500);
        let part = app
            .world()
            .entity(root)
            .get::<Children>()
            .unwrap()
            .iter()
            .find(|e| app.world().entity(*e).contains::<BoothMatAlpha>())
            .expect("the faded batch");
        // `Mesh3d` brings `Visibility` in the app; this bare one seats it as the spawn's t = 0 left it.
        app.world_mut().entity_mut(part).insert(Visibility::Hidden);
        app.update();

        let part = app.world().entity(part);
        assert_eq!(
            *part.get::<Visibility>().unwrap(),
            Visibility::Inherited,
            "Stand's 3 s is past the fade-in"
        );
        assert_eq!(
            benilla_world::mesh_tag::alpha_of(part.get::<bevy::mesh::MeshTag>().unwrap().0),
            1.0
        );
    }

    /// World parts carry `MatAnim` too; their alpha belongs to the world's visibility pass.
    #[test]
    fn the_booth_alpha_writer_ignores_unmarked_parts() {
        let mut app = App::new();
        app.init_resource::<crate::model_frame::ModelFrameAlphas>();
        app.add_systems(Update, push_booth_mat_alpha);
        let part = app
            .world_mut()
            .spawn((
                bevy::mesh::MeshTag(benilla_world::mesh_tag::spawn_tag(0, 1.0)),
                MatAnim::driving_tag(constant_alpha(0.1), 0.0, None),
            ))
            .id();
        app.update();
        assert_eq!(
            benilla_world::mesh_tag::alpha_of(
                app.world()
                    .entity(part)
                    .get::<bevy::mesh::MeshTag>()
                    .unwrap()
                    .0
            ),
            1.0,
            "no BoothMatAlpha marker ⇒ untouched"
        );
    }

    /// The stock Lua turns opposite ways in its two callers: a held left arrow adds
    /// (`Model_OnUpdate`, `UIParent.lua:1449`), a left click subtracts (`Model_RotateLeft`,
    /// `UIParent.lua:1429`).
    #[test]
    fn a_turn_arms_the_shuffle_for_the_way_it_turned() {
        assert_eq!(turn_shuffle(0.9, 1.0), SHUFFLE_RIGHT, "facing rose");
        assert_eq!(turn_shuffle(1.0, 0.9), SHUFFLE_LEFT, "facing fell");
        assert_eq!(turn_shuffle(0.61, 0.61), STAND, "a re-pose arms Stand");
        assert_eq!(
            turn_shuffle(0.61, f32::NAN),
            STAND,
            "unordered falls to Stand"
        );
        let facing = 0.61;
        // Held: left adds, so a held left arrow steps ShuffleRight.
        assert_eq!(
            turn_shuffle(facing, facing + 0.05),
            SHUFFLE_RIGHT,
            "held left"
        );
        assert_eq!(
            turn_shuffle(facing, facing - 0.05),
            SHUFFLE_LEFT,
            "held right"
        );
        // Clicked: left subtracts, so the same arrow lands on the other shuffle.
        assert_eq!(
            turn_shuffle(facing, facing - 0.03),
            SHUFFLE_LEFT,
            "clicked left"
        );
        assert_eq!(
            turn_shuffle(facing, facing + 0.03),
            SHUFFLE_RIGHT,
            "clicked right"
        );
    }

    // ── The turn's cross-fades ────────────────────────────────────────────

    /// The three ids a turn arms, with HumanMale's authored blend times (shuffles 0.25 s, Stand
    /// 0.5 s). Two Stands, weighted so a roll never lands on the head, which `find` would return.
    fn turning_model() -> benilla_assets::ModelAnimations {
        let clip = |anim_id, blend_time, frequency| benilla_assets::AnimClip {
            anim_id,
            seq_index: 0,
            looping: true,
            duration: 0.5,
            move_speed: 0.0,
            blend_time,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: Vec::new().into(),
            frequency,
            replay: (0, 0),
            poses_bones: true,
            outgoing_clamps: false,
        };
        benilla_assets::ModelAnimations {
            clips: vec![
                clip(STAND, 0.5, 1),          // clip 0: the head, all but unreachable by the roll
                clip(STAND, 0.5, 32766),      // clip 1: where a roll lands
                clip(SHUFFLE_LEFT, 0.25, 0),  // clip 2: the only variation
                clip(SHUFFLE_RIGHT, 0.25, 0), // clip 3
            ],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    /// The bake's own arm, Stand's head variation looping, which the first turn fades out of.
    fn baked(anims: &benilla_assets::ModelAnimations) -> AnimPlayer {
        let mut player = AnimPlayer::default();
        player.arm_bone(
            0,
            0,
            &anims.clips[0],
            ArmParams::default(),
            &AnimClock::default(),
        );
        player
    }

    fn weight(player: &AnimPlayer, clip_idx: u16, now: f64) -> Option<f32> {
        let now_ms = (now * 1000.0).round() as i64;
        let b = player.bone(0)?;
        let w_out = b.raw_blend_weight(now_ms);
        if b.outgoing.clip == Some(clip_idx) && w_out > 0.0 {
            return Some(w_out);
        }
        if b.current.clip == Some(clip_idx) {
            return Some(1.0 - w_out);
        }
        None
    }

    /// A live pane's doll takes its Stand with variation −1 (`0x59768f`): one rolled by frequency at the
    /// arm, and another at each loop's end. A variation that clamps holds its last frame (`0x832098`), a
    /// still holds the head, a Stand of one variation loops on, and an emptied booth rolls no more.
    #[test]
    fn a_live_dolls_idle_rolls_at_the_bake_and_at_each_loops_end() {
        use bevy::ecs::system::RunSystemOnce;
        let skeleton = benilla_assets::ModelSkeleton {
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
        let bake = |motion, stands: usize, clamps: bool| {
            let mut anims = turning_model();
            anims.clips[1].looping = !clamps;
            anims.clips.drain(stands..2);
            let mut app = App::new();
            benilla_world::rig_anim::place_plugin(&mut app);
            app.init_resource::<benilla_assets::AnimRng>()
                .init_resource::<Time>();
            let root = app.world_mut().spawn(Transform::IDENTITY).id();
            let mut palettes = app
                .world_mut()
                .remove_resource::<benilla_world::rig_palette::RigPalettes>()
                .expect("just inserted");
            let mut queue = bevy::ecs::world::CommandQueue::default();
            spawn_booth_model(
                &mut Commands::new(&mut queue, app.world()),
                &mut palettes,
                root,
                RenderLayers::layer(9),
                &[],
                &[],
                Some((&skeleton, &Handle::default(), Some(&anims))),
                Some(&benilla_formats::AnimDataCatalog::from_rows([])),
                motion,
                [false, false],
                &[],
                BoothInstance::default(),
            )
            .finish(&mut Commands::new(&mut queue, app.world()));
            app.world_mut().insert_resource(palettes);
            queue.apply(app.world_mut());
            (app, root)
        };
        let stand = |app: &App, root| {
            let player = app.world().get::<AnimPlayer>(root).unwrap();
            let slot = player.root().unwrap().current;
            (slot.clip, slot.start_ms)
        };
        let loop_ends = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(505));
            app.world_mut()
                .run_system_once(crate::entities::roll_item_idle)
                .expect("the roll runs");
        };

        let (mut app, root) = bake(BoothMotion::Loop, 2, false);
        assert_eq!(stand(&app, root), (Some(1), 1), "the roll, not the head");
        loop_ends(&mut app);
        assert_eq!(stand(&app, root), (Some(1), 500), "from the pass's end");
        clear_booth_rig(&mut app.world_mut().commands(), root);
        app.world_mut().flush();
        assert!(!app
            .world()
            .entity(root)
            .contains::<crate::entities::ItemIdleRoll>());

        for (motion, stands, clamps, holds) in [
            (BoothMotion::Loop, 1, false, 0),
            (BoothMotion::Frozen, 2, false, 0),
            (BoothMotion::Loop, 2, true, 1),
        ] {
            let (mut app, root) = bake(motion, stands, clamps);
            let was = stand(&app, root);
            assert_eq!(was.0, Some(holds));
            loop_ends(&mut app);
            assert_eq!(stand(&app, root), was);
        }
    }

    /// A pane's first turn fades out of the Stand variation its own roll plays (`0x826e60`), not the
    /// head one; the shuffle, of one variation, loops on past its own end (`0x8320a2`-`0x8320b9`),
    /// and the turn's return to Stand (variation -1) rolls again at its loop's end (`0x8320f6`).
    #[test]
    fn a_copys_first_turn_fades_out_of_the_stand_its_roll_plays() {
        use bevy::ecs::system::RunSystemOnce;
        let anims = turning_model();
        let catalog = benilla_formats::AnimDataCatalog::from_rows([]);
        let mut world = World::new();
        world.init_resource::<Time>();
        world.init_resource::<benilla_assets::AnimRng>();
        let copy = world
            .spawn((
                crate::entities::ItemIdleRoll::new(STAND, AnimClock::at(0)),
                anims.clone(),
                AnimPlayer::default(),
            ))
            .id();
        let roll_at = |world: &mut World, ms: u64| {
            world
                .resource_mut::<Time>()
                .advance_to(std::time::Duration::from_millis(ms));
            world
                .run_system_once(crate::entities::roll_item_idle)
                .expect("the roll runs");
        };
        let mut turn = super::super::Turn::default();
        let mut turn_at = |world: &mut World, spun: Option<u16>, ms: u64| {
            turn.spun = spun;
            world.resource_scope(|world, mut rng: Mut<benilla_assets::AnimRng>| {
                let mut player = world.get_mut::<AnimPlayer>(copy).expect("the copy's");
                let now = ms as f64 / 1000.0;
                step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, now);
            });
        };
        // The clip in the current slot, its start, and the clip in the outgoing one.
        let slots = |world: &World| {
            let root = world.get::<AnimPlayer>(copy).unwrap().root().unwrap();
            (root.current.clip, root.current.start_ms, root.outgoing.clip)
        };
        roll_at(&mut world, 100);
        assert_eq!(
            slots(&world).0,
            Some(1),
            "the roll lands on the frequent one"
        );
        turn_at(&mut world, Some(SHUFFLE_LEFT), 200);
        assert_eq!(
            slots(&world),
            (Some(2), 200, Some(1)),
            "the shuffle fades out of the rolled Stand"
        );
        roll_at(&mut world, 750);
        assert_eq!(slots(&world).0, Some(2), "past its end the shuffle loops");
        // The arrow came up: back to Stand, whose loop's end rolls again.
        turn_at(&mut world, None, 760);
        assert_eq!(slots(&world), (Some(1), 760, Some(2)));
        roll_at(&mut world, 1300);
        let (clip, start, _) = slots(&world);
        // A pass ends on its last millisecond, `start + length - 1` (`0x832364`-`0x8323a0`).
        assert_eq!((clip, start), (Some(1), 1259), "rolled from the loop's end");
    }

    /// The turn plays on the frame's copy of its unit, the frame's model (`SetRotation`), and not
    /// on the stage under it: a pane whose copy stands on the stage steps the copy's feet.
    #[test]
    fn a_panes_turn_plays_on_its_frames_copy() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        benilla_world::rig_anim::place_plugin(&mut app);
        app.init_resource::<benilla_assets::AnimRng>()
            .init_resource::<AnimClock>()
            .insert_resource(crate::creature_anim::AnimData(
                benilla_formats::AnimDataCatalog::from_rows([]),
            ));
        let root = app.world_mut().spawn(Transform::IDENTITY).id();
        let copy = app
            .world_mut()
            .spawn((
                Transform::IDENTITY,
                ChildOf(root),
                baked(&turning_model()),
                turning_model(),
            ))
            .id();
        let mut booth = super::super::Booth::new(
            RenderLayers::layer(9),
            root,
            super::super::BoothTarget::Frame,
        );
        booth.live = true;
        booth.copy = Some(copy);
        booth.turn.spun = Some(SHUFFLE_LEFT);
        let mut booths = super::super::Booths::default();
        booths.0.insert("turn".to_string(), booth);
        app.insert_resource(booths)
            .add_systems(Update, drive_booth_turn);
        app.update();
        let player = app.world().get::<AnimPlayer>(copy).unwrap();
        assert_eq!(player.root_clip(), Some(2), "the copy steps");
        assert!(!app.world().entity(root).contains::<AnimPlayer>());
        let booths = app.world().resource::<super::super::Booths>();
        assert_eq!(
            booths.0["turn"].turn.shuffle.map(|(id, _)| id),
            Some(SHUFFLE_LEFT)
        );
    }

    /// Every arm the turn makes carries `blendFlag = 1`, each over the incoming clip's `blendTime`;
    /// the weights sum to 1 throughout.
    #[test]
    fn a_turn_blends_both_ways_over_the_incoming_clips_own_time() {
        let (anims, catalog) = (
            turning_model(),
            benilla_formats::AnimDataCatalog::from_rows([]),
        );
        let (mut player, mut rng) = (baked(&anims), benilla_assets::AnimRng::default());
        let mut turn = super::super::Turn {
            // Arrow down: the shuffle is armed but contributes nothing yet.
            spun: Some(SHUFFLE_LEFT),
            ..Default::default()
        };
        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.0);
        assert_eq!(player.bone_clip(0), Some(2), "the shuffle is the primary");
        assert_eq!(
            weight(&player, 2, 1.0),
            Some(0.0),
            "and it starts at nothing"
        );
        assert_eq!(
            weight(&player, 0, 1.0),
            Some(1.0),
            "the bake's Stand still holds"
        );

        // Mid-blend, on the shuffle's 0.25 s.
        turn.spun = Some(SHUFFLE_LEFT);
        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.2);
        let (out, inc) = (
            weight(&player, 0, 1.2).unwrap(),
            weight(&player, 2, 1.2).unwrap(),
        );
        assert!((out + inc - 1.0).abs() < 1e-5, "{out} + {inc}");
        assert!(inc > 0.8, "four fifths in, the shuffle dominates: {inc}");

        // Past 0.25 s the fade is done and the pose it faded out of is gone from the player.
        turn.spun = Some(SHUFFLE_LEFT);
        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.3);
        assert_eq!(weight(&player, 2, 1.3), Some(1.0));
        assert_eq!(
            weight(&player, 0, 1.3),
            None,
            "the outgoing Stand is stopped"
        );
        assert!(player.bone(0).unwrap().outgoing.clip.is_none());

        // Arrow up: 100 ms later the expiry arms Stand, and this frame must not move the doll.
        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.41);
        let stand = player.bone_clip(0).expect("Stand armed");
        assert_ne!(stand, 0, "a fresh frequency roll, not `find`'s head");
        assert_eq!(stand, 1);
        assert_eq!(
            weight(&player, 1, 1.41),
            Some(0.0),
            "the release frame does not jump"
        );
        assert_eq!(
            weight(&player, 2, 1.41),
            Some(1.0),
            "the shuffle still holds the pose"
        );
        assert!(turn.shuffle.is_none());

        // It runs for Stand's 0.5 s, so it is still blending 0.3 s in.
        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.71);
        let (out, inc) = (
            weight(&player, 2, 1.71).unwrap(),
            weight(&player, 1, 1.71).unwrap(),
        );
        assert!((out + inc - 1.0).abs() < 1e-5, "{out} + {inc}");
        assert!(
            out > 0.0 && inc > 0.0,
            "both still contribute: {out} / {inc}"
        );

        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.92);
        assert_eq!(weight(&player, 1, 1.92), Some(1.0), "settled on Stand");
        assert_eq!(
            weight(&player, 2, 1.92),
            None,
            "the shuffle is stopped, not muted"
        );
    }

    /// Inside a blend's first half the reference refuses the arm; at or past halfway the arm takes
    /// the one secondary slot.
    #[test]
    fn a_reversal_is_refused_inside_the_half_blend_and_displaces_it_after() {
        let (anims, catalog) = (
            turning_model(),
            benilla_formats::AnimDataCatalog::from_rows([]),
        );

        // Reverse at 0.1 s of a 0.25 s blend: 60% still to run, λ = 0.648, refused.
        let (mut player, mut rng) = (baked(&anims), benilla_assets::AnimRng::default());
        let mut turn = super::super::Turn {
            spun: Some(SHUFFLE_LEFT),
            ..Default::default()
        };
        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.0);
        turn.spun = Some(SHUFFLE_RIGHT);
        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.1);

        let b = player.bone(0).unwrap();
        assert_eq!(b.current.clip, Some(3), "the opposite shuffle took over");
        assert_eq!(
            (b.outgoing.clip, b.blend_end_ms),
            (Some(0), 1250),
            "the ORIGINAL fade is untouched — same pose, same window"
        );
        assert_eq!(
            weight(&player, 2, 1.1),
            None,
            "the first shuffle is dropped, not faded"
        );
        assert_eq!(turn.shuffle.map(|(id, _)| id), Some(SHUFFLE_RIGHT));

        // Reverse at 0.2 s instead: 20% still to run, λ = 0.104, the slot is taken.
        let (mut player, mut rng) = (baked(&anims), benilla_assets::AnimRng::default());
        let mut turn = super::super::Turn {
            spun: Some(SHUFFLE_LEFT),
            ..Default::default()
        };
        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.0);
        turn.spun = Some(SHUFFLE_RIGHT);
        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.2);

        let b = player.bone(0).unwrap();
        assert_eq!(b.outgoing.clip, Some(2), "…fading out of the first");
        assert_eq!(weight(&player, 0, 1.2), None, "the displaced Stand is gone");
    }

    /// Stand blends in over 0.5 s, so a nudge within 250 ms of a release meets a blend more than
    /// half to run.
    #[test]
    fn a_second_nudge_inside_stands_own_blend_is_refused() {
        let (anims, catalog) = (
            turning_model(),
            benilla_formats::AnimDataCatalog::from_rows([]),
        );
        let (mut player, mut rng) = (baked(&anims), benilla_assets::AnimRng::default());
        let mut turn = super::super::Turn {
            spun: Some(SHUFFLE_LEFT),
            ..Default::default()
        };
        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.0);
        turn.spun = Some(SHUFFLE_LEFT);
        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.1);
        // Released: the expiry arms Stand, fading out of the shuffle over Stand's own 0.5 s.
        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.3);
        let settling = player.bone_clip(0).expect("Stand armed");
        let b = player.bone(0).unwrap();
        assert_eq!((b.outgoing.clip, b.blend_end_ms), (Some(2), 1800));

        // Nudged again 100 ms later: 80% of Stand's blend still to run, λ = 0.896, refused.
        turn.spun = Some(SHUFFLE_RIGHT);
        step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, 1.4);

        let b = player.bone(0).unwrap();
        assert_eq!(b.current.clip, Some(3), "the new shuffle is the primary");
        assert_eq!(
            (b.outgoing.clip, b.blend_end_ms),
            (Some(2), 1800),
            "still fading the shuffle it was already fading, on the same window"
        );
        assert_eq!(
            weight(&player, settling, 1.4),
            None,
            "the half-faded Stand is dropped, not layered on"
        );
    }

    #[test]
    fn a_display_with_no_shuffle_never_leaves_stand() {
        let mut anims = turning_model();
        anims.clips.retain(|c| c.anim_id == STAND);
        // The model's own baked resolution: both shuffles fall back to Stand.
        anims.playable_animation_lookup = vec![
            benilla_formats::PlayableAnim {
                resolved_id: STAND,
                dir_flags: 0,
            };
            usize::from(SHUFFLE_RIGHT) + 1
        ];
        let catalog = benilla_formats::AnimDataCatalog::from_rows([]);
        let (mut player, mut rng) = (baked(&anims), benilla_assets::AnimRng::default());
        let mut turn = super::super::Turn::default();
        for t in [1.0, 1.1, 1.2, 2.0] {
            turn.spun = Some(SHUFFLE_LEFT);
            step_turn(&mut player, &anims, &catalog, &mut rng, &mut turn, t);
        }
        assert!(turn.shuffle.is_none(), "no expiry was ever scheduled");
        assert!(
            player.bone(0).unwrap().outgoing.clip.is_none(),
            "and nothing was cross-faded"
        );
        assert_eq!(
            weight(&player, 0, 2.0),
            Some(1.0),
            "the bake's Stand, untouched"
        );
    }

    /// A pane at alpha 0.5 draws its parts at half their animated alpha, and the glue scene's
    /// ModelFFX does the same (`0x95fb40` -> model `+0x178` -> `0x82f1ad`).
    #[test]
    fn a_pane_alpha_halves_its_parts_material_alpha_and_the_model_ffx() {
        use crate::ui_pass::ModelSlot;
        let mut app = App::new();
        app.init_resource::<crate::model_frame::ModelFrameAlphas>();
        app.add_systems(Update, push_booth_mat_alpha);
        {
            let mut alphas = app
                .world_mut()
                .resource_mut::<crate::model_frame::ModelFrameAlphas>();
            alphas.0.insert(ModelSlot::Booth("paperdoll"), 0.5);
            alphas.0.insert(ModelSlot::GlueScene, 0.5);
        }
        let spawn = |app: &mut App, slot: ModelSlot| {
            app.world_mut()
                .spawn((
                    bevy::mesh::MeshTag(benilla_world::mesh_tag::spawn_tag(0, 1.0)),
                    MatAnim::driving_tag(constant_alpha(0.8), 0.0, None),
                    booth_marker(Some(slot)),
                    Visibility::Inherited,
                    Transform::IDENTITY,
                ))
                .id()
        };
        let pane = spawn(&mut app, ModelSlot::Booth("paperdoll"));
        let ffx = spawn(&mut app, ModelSlot::GlueScene);
        app.update();
        let alpha_of = |app: &App, e: Entity| {
            benilla_world::mesh_tag::alpha_of(
                app.world()
                    .entity(e)
                    .get::<bevy::mesh::MeshTag>()
                    .unwrap()
                    .0,
            )
        };
        for (name, entity) in [("pane", pane), ("ModelFFX", ffx)] {
            let got = alpha_of(&app, entity);
            assert!(
                (got - 0.4).abs() <= 1.0 / 63.0,
                "{name}: 0.8 animated × 0.5 pane = 0.4, got {got}"
            );
        }
    }

    /// An opaque bake's part draws its blend twin once its model frame's pane alpha drops below 1,
    /// and returns to the steady material at 1 (`0x95fb40` -> model `+0x178`, folded into `+0x19c`
    /// at `0x82f288`).
    #[test]
    fn an_opaque_bake_part_carries_the_blend_material_at_pane_alpha_half() {
        use crate::ui_pass::ModelSlot;
        let assets = Assets::<WowModelMaterial>::default();
        let cutout = assets.reserve_handle();
        let blend = assets.reserve_handle();
        let zfill = assets.reserve_handle();
        let mut app = App::new();
        app.insert_resource(assets);
        benilla_world::rig_anim::place_plugin(&mut app);
        app.init_resource::<crate::model_frame::ModelFrameAlphas>();
        app.add_systems(Update, push_booth_mat_alpha);
        let root = app.world_mut().spawn(Transform::IDENTITY).id();
        let layer = RenderLayers::layer(super::super::PAPERDOLL_LAYER);
        let parts = vec![BoothPart {
            sort: None,
            skinned: None,
            static_mesh: Handle::default(),
            material: cutout.clone(),
            alpha_anim: None,
            twins: BoothTwins {
                blend: Some(blend.clone()),
                zfill: Some(zfill.clone()),
            },
            mat_anim: false,
        }];
        let mut palettes = benilla_world::rig_palette::RigPalettes::default();
        let mut queue = bevy::ecs::world::CommandQueue::default();
        {
            let mut commands = Commands::new(&mut queue, app.world());
            spawn_booth_model(
                &mut commands,
                &mut palettes,
                root,
                layer,
                &parts,
                &[],
                None,
                None,
                BoothMotion::Frozen,
                [false, false],
                &[],
                BoothInstance::default(),
            )
            .finish(&mut commands);
        }
        app.world_mut().insert_resource(palettes);
        queue.apply(app.world_mut());
        let part = app
            .world()
            .entity(root)
            .get::<Children>()
            .expect("the bake spawned its part")
            .iter()
            .next()
            .expect("one part");
        let material = |app: &App| {
            app.world()
                .entity(part)
                .get::<MeshMaterial3d<WowModelMaterial>>()
                .expect("the part draws a material")
                .0
                .clone()
        };
        assert_eq!(material(&app), cutout, "an opaque bake starts steady");
        assert!(
            app.world().entity(part).contains::<FadeMaterials>(),
            "the fade record rides even at alpha 1"
        );
        // `VisibilityPlugin` gives a `Mesh3d` its `Visibility` in the game app; this bare one
        // seats it as the spawn leaves it.
        app.world_mut()
            .entity_mut(part)
            .insert(Visibility::Inherited);
        let slot = ModelSlot::Booth(super::super::PAPERDOLL_SLOT);
        assert_eq!(
            app.world()
                .entity(part)
                .get::<BoothMatAlpha>()
                .unwrap()
                .slot,
            Some(slot),
            "the bake's layer names the pane slot"
        );
        app.world_mut()
            .resource_mut::<crate::model_frame::ModelFrameAlphas>()
            .0
            .insert(slot, 0.5);
        app.update();
        let alpha = benilla_world::mesh_tag::alpha_of(
            app.world()
                .entity(part)
                .get::<bevy::mesh::MeshTag>()
                .unwrap()
                .0,
        );
        assert!(
            (alpha - 0.5).abs() <= 1.0 / 63.0,
            "tag alpha 0.5, got {alpha}"
        );
        assert_eq!(
            material(&app),
            blend,
            "a pane alpha below 1 draws the blend twin"
        );

        app.world_mut()
            .resource_mut::<crate::model_frame::ModelFrameAlphas>()
            .0
            .insert(slot, 0.999_995);
        app.update();
        assert_eq!(
            material(&app),
            cutout,
            "a hair under 1 stays opaque, the 0x821a20 alpha < 0.99999 threshold"
        );

        app.world_mut()
            .resource_mut::<crate::model_frame::ModelFrameAlphas>()
            .0
            .insert(slot, 1.0);
        app.update();
        assert_eq!(
            material(&app),
            cutout,
            "alpha 1 settles back to the steady material"
        );
    }

    /// A part whose combined alpha rises above or falls to zero enters or leaves the booth
    /// camera's visible list in the same frame.
    #[test]
    fn a_booth_part_visibility_toggle_updates_the_visible_list_in_the_same_frame() {
        use crate::ui_pass::ModelSlot;
        let mut app = App::new();
        app.init_resource::<crate::model_frame::ModelFrameAlphas>();
        app.world_mut()
            .resource_mut::<crate::model_frame::ModelFrameAlphas>()
            .0
            .insert(ModelSlot::Booth("paperdoll"), 1.0);
        app.add_systems(
            Update,
            (
                push_booth_mat_alpha,
                benilla_world::scene_draw::fill_layer_views,
            )
                .chain(),
        );
        let layer = RenderLayers::layer(9);
        let cam = app
            .world_mut()
            .spawn((
                super::super::BoothCam("paperdoll".to_string()),
                Camera {
                    is_active: true,
                    ..default()
                },
                layer.clone(),
                bevy::camera::visibility::VisibleEntities::default(),
            ))
            .id();
        let mesh_class = std::any::TypeId::of::<bevy::mesh::Mesh3d>();
        let mut class = bevy::camera::visibility::VisibilityClass::default();
        class.0.push(mesh_class);
        let part = app
            .world_mut()
            .spawn((
                bevy::mesh::MeshTag(benilla_world::mesh_tag::spawn_tag(0, 1.0)),
                MatAnim::driving_tag(constant_alpha(0.0), 0.0, None),
                booth_marker(Some(ModelSlot::Booth("paperdoll"))),
                Visibility::Inherited,
                Transform::IDENTITY,
                layer,
                class,
            ))
            .id();
        let seen = |app: &App| {
            app.world()
                .get::<bevy::camera::visibility::VisibleEntities>(cam)
                .unwrap()
                .get(mesh_class)
                .contains(&part)
        };
        let shown = |app: &App| {
            app.world()
                .get::<bevy::camera::visibility::ViewVisibility>(part)
                .unwrap()
                .get()
        };
        app.update();
        assert!(!shown(&app) && !seen(&app), "alpha 0 is hidden");

        app.world_mut()
            .entity_mut(part)
            .insert(MatAnim::driving_tag(constant_alpha(1.0), 0.0, None));
        app.update();
        assert!(
            shown(&app) && seen(&app),
            "rising above 0 enters the view set in the same update"
        );

        app.world_mut()
            .entity_mut(part)
            .insert(MatAnim::driving_tag(constant_alpha(0.0), 0.0, None));
        app.update();
        assert!(
            !shown(&app) && !seen(&app),
            "falling to 0 leaves it in the same update"
        );
    }
}

#[cfg(test)]
mod instance_tests {
    use super::*;

    /// Three unequal handles.
    fn handles() -> (
        Handle<WowModelMaterial>,
        Handle<WowModelMaterial>,
        Handle<WowModelMaterial>,
    ) {
        let assets = Assets::<WowModelMaterial>::default();
        let one = || assets.reserve_handle();
        (one(), one(), one())
    }

    /// An opaque bake draws steady; the record still rides so a model frame alpha below 1 can
    /// swap to the blend twin (`0x95fb8a` -> model `+0x178`, folded into `+0x19c` at `0x82f288`).
    #[test]
    fn an_opaque_bake_draws_steady_and_carries_the_fade_record() {
        let (steady, blend, zfill) = handles();
        let twins = BoothTwins {
            blend: Some(blend.clone()),
            zfill: Some(zfill.clone()),
        };
        let opaque = BoothInstance::default();
        assert!(!opaque.feathering());
        assert_eq!(opaque.material(&steady, &twins), steady);
        let fm = opaque
            .fade_materials(&steady, &twins)
            .expect("the record rides even at alpha 1");
        assert_eq!(fm.cutout, steady);
        assert_eq!(fm.blend, blend);
        assert_eq!(fm.zfill, Some(zfill));
    }

    /// The zfill twin keeps an arm over the torso from compounding 0.5 over 0.5 (`M2UseZFill`).
    #[test]
    fn a_ghosted_bake_takes_the_blend_twin_and_carries_the_zfill() {
        let (steady, blend, zfill) = handles();
        let twins = BoothTwins {
            blend: Some(blend.clone()),
            zfill: Some(zfill.clone()),
        };
        let ghost = BoothInstance { alpha: 0.5 };
        assert!(ghost.feathering());
        assert_eq!(ghost.material(&steady, &twins), blend);
        let fm = ghost
            .fade_materials(&steady, &twins)
            .expect("a feathering batch with a twin carries the record");
        assert_eq!(fm.cutout, steady, "the steady material it settles back to");
        assert_eq!(fm.blend, blend);
        assert_eq!(fm.zfill, Some(zfill));
        assert!(
            fm.bake_blend.is_none(),
            "a booth is never interior-classified"
        );
    }

    /// An attached model's emitters compose onto the instance alpha (into `emitter+0x130`, the
    /// model's `+0x198` clamped at `0x830c05`); the fold is tested in `benilla_world`, this pins
    /// the gate.
    #[test]
    fn a_feathering_bake_hands_its_effect_host_an_alpha_to_compose() {
        assert!(BoothInstance { alpha: 0.5 }.feathering());
        assert!(
            !BoothInstance::default().feathering(),
            "and an opaque bake hands it none, so every existing booth is untouched"
        );
    }

    /// A Mod/Mod2x blend reads no alpha, so no swap can feather it.
    #[test]
    fn a_twinless_batch_stays_steady_even_while_the_instance_feathers() {
        let (steady, _, _) = handles();
        let none = BoothTwins::default();
        let ghost = BoothInstance { alpha: 0.5 };
        assert_eq!(ghost.material(&steady, &none), steady);
        assert!(ghost.fade_materials(&steady, &none).is_none());
    }
}
