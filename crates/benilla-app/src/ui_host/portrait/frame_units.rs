//! A model frame's units in the booths' scenes: what the frame, not the unit, gives each batch of
//! its copy. 12340 keys the light and the alpha a copy draws with on its frame: `SetModel` points
//! the model's light callback at the frame (`[copy+0x2ac] = 0x960070`, `[copy+0x2b0] = frame`,
//! `0x96015d`-`0x960167`), the round portrait at its own (`0x616bc0`, `0x619d1a`), and folds the
//! frame's effective alpha into the model's (`[copy+0x178]`, `0x96010a`-`0x960145`), which the
//! walk multiplies into every batch of it and of what is attached to it (`0x82e1d6`-`0x82e2c1`)
//! and culls below `1e-4` (`0x821ef0`-`0x821efd`). So a batch takes them by its frame's layer,
//! whatever unit it was copied from.

use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;

use benilla_assets::materials::WowModelMaterial;
use benilla_world::model_fade::{AlphaTwin, FadeMaterials};
use benilla_world::scene_list::FrameSceneMember;

use super::booth::{BoothEmitter, BoothMatAlpha};
use super::{light, BoothTwins, Booths, BOOTH_SETTLE_FRAMES};

/// Which of the booths' two lights a frame's layer draws with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FrameLight {
    /// The round portrait's own callback (`0x616bc0`): [`light::studio_light`].
    Studio,
    /// A `<PlayerModel>` pane's light, its class constructor's (`0x597370`, on at `0x597450`):
    /// [`light::model_pane_light`].
    Pane,
    /// The glue model frame's: its scene's light callback (`0x4e3a20`), which lights the
    /// background, the character and the pet from the scene's rig
    /// ([`super::glue_booth::CreateScene`]).
    Scene,
}

/// The booth a frame unit's layer belongs to, by its slot token, and the light it draws with: the
/// 17 round-portrait layers, the six `<PlayerModel>` panes and the dressing room, a
/// `<PlayerModel>` too (`DressUpModel`, vtable `0xa146c0`), and the glue screens' model frame
/// (vtable `0x9f66d0`), lit by its scene.
pub(super) fn frame_booth(layers: &RenderLayers) -> Option<(&'static str, FrameLight)> {
    let layer = layers.iter().next()?;
    if let Some(i) = layer.checked_sub(super::PORTRAIT_LAYER_BASE) {
        if let Some(&token) = super::SLOTS.get(i) {
            return Some((token, FrameLight::Studio));
        }
    }
    if layer == super::GLUE_LAYER {
        return Some((super::GLUE_SLOT, FrameLight::Scene));
    }
    let token = match layer {
        super::PAPERDOLL_LAYER => super::PAPERDOLL_SLOT,
        super::TABARD_LAYER => super::TABARD_SLOT,
        super::INSPECT_LAYER => super::INSPECT_SLOT,
        super::PETDOLL_LAYER => super::PETDOLL_SLOT,
        super::STABLE_LAYER => super::STABLE_SLOT,
        super::COMPANION_LAYER => super::COMPANION_SLOT,
        super::DRESSUP_LAYER => super::dressup::DRESSUP_SLOT,
        _ => return None,
    };
    Some((token, FrameLight::Pane))
}

/// A frame batch's moving texture and tint, stamped by the dressing path on a frame's batch whose
/// loops move: its relit material joins the UV and tint lane on its own id, as the world's joins
/// on its own (`0x82f0f0` animates a frame's model as a world one).
#[derive(Component, Clone)]
pub(crate) struct FrameLoops(pub(crate) super::PreviewLoops);

/// Whether a frame batch draws with its frame's light yet: born unset with the batch
/// ([`batch_marks`]) and set once by [`frame_lights`]. While unset the frame's alpha pass leaves
/// the batch alone, so it stays hidden until it can be relit.
#[derive(Component)]
pub(crate) struct FrameRelit(pub(crate) bool);

/// The marks a frame unit's batch is born with on `layers`: its frame's alpha ([`BoothMatAlpha`],
/// the pane's slot; none for a portrait) and [`FrameRelit`] unset. They come with the batch
/// rather than after it, since 12340 hands the copy its frame's light and alpha once, on the model
/// (`0x96015d`-`0x960167`, `0x96010a`-`0x960145`), and does nothing per batch afterwards. `None`
/// on a layer of no booth, whose batches the frame's passes leave alone.
pub(crate) fn batch_marks(layers: &RenderLayers) -> Option<impl Bundle> {
    frame_booth(layers)?;
    Some((
        BoothMatAlpha {
            base: 1.0,
            slot: super::booth_slot_of_layer(layers),
        },
        FrameRelit(false),
    ))
}

/// The lane a relit frame batch's moving texture joins.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct FrameMats<'w> {
    materials: ResMut<'w, Assets<WowModelMaterial>>,
    uv: ResMut<'w, benilla_world::doodad_anim::UvAnimMaterials>,
    tint: ResMut<'w, benilla_world::doodad_anim::TintAnimMaterials>,
    table: ResMut<'w, benilla_world::mat_anim_table::MatAnimTable>,
}

/// What [`frame_lights`] reads of one frame batch.
type FrameBatch = (
    Entity,
    &'static RenderLayers,
    &'static mut MeshMaterial3d<WowModelMaterial>,
    Option<&'static mut FadeMaterials>,
    &'static mut Visibility,
    Option<&'static FrameLoops>,
    Option<&'static mut AlphaTwin>,
    &'static mut FrameRelit,
    Option<&'static mut BoothMatAlpha>,
);

/// Gives each new batch of a frame unit its frame's light and alpha, once:
///
/// - its steady material and its fade twins become the frame light's twins ([`light::BoothRig`]),
///   the light swapped and nothing else, an effect batch's own alpha twins ([`AlphaTwin`]) too; a
///   twin whose source is not resident yet keeps the batch hidden and its booth awake, and is
///   retried, so no batch draws under the world's light;
/// - it takes its frame's alpha ([`BoothMatAlpha`], the pane's slot; none for a portrait), which
///   it was born with ([`batch_marks`]) and which reaches it from now on;
/// - its emitters and trails take the frame's light buffer and alpha ([`BoothEmitter`]);
/// - the unit's rig rows reach the booth lights, which the relit batches bind, and its billboard
///   bones face the frame's camera.
///
/// Each relit batch wakes its booth and holds it for its texture, as a booth's bake did.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn frame_lights(
    mut commands: Commands,
    mut booths: ResMut<Booths>,
    mut lights: ResMut<light::BoothLight>,
    mut mats: FrameMats,
    mut batches: Query<FrameBatch, With<FrameSceneMember>>,
    effects: Query<
        (Entity, &RenderLayers),
        (
            With<FrameSceneMember>,
            Or<(
                With<benilla_world::particles::ParticleEmitter>,
                With<benilla_world::ribbons::RibbonTrail>,
            )>,
            Without<BoothEmitter>,
        ),
    >,
    rigs: Query<
        &benilla_world::rig_palette::RigSkin,
        (
            With<FrameSceneMember>,
            Changed<benilla_world::rig_palette::RigSkin>,
        ),
    >,
    mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>,
    // The glue frame's scene light ([`FrameLight::Scene`]); absent off the glue booths.
    mut scene: Option<ResMut<super::glue_booth::CreateScene>>,
    // A batch's model: the nearest ancestor that is a frame unit or an attached model, and its
    // composed alpha.
    (parents, models, alphas): (
        Query<&ChildOf>,
        Query<(), ModelRoot>,
        benilla_world::model_fade::ModelAlphas,
    ),
    (mut poses, cams): (
        Query<
            (
                &mut benilla_world::rig_anim::RigPose,
                Option<&crate::units::entities::frame_scene::FrameBody>,
                Option<&RenderLayers>,
            ),
            (
                With<FrameSceneMember>,
                Added<benilla_world::rig_anim::RigPose>,
            ),
        >,
        Query<(Entity, &super::BoothCam)>,
    ),
) {
    for rig in &rigs {
        palettes.mark_mirrored(rig.slot);
    }
    // A frame's rig faces its billboard bones to the frame's camera (`0x95ff39`).
    for (mut pose, body, layers) in &mut poses {
        let Some((token, _)) = body.map(|b| &b.layer).or(layers).and_then(frame_booth) else {
            continue;
        };
        pose.view = cams.iter().find(|(_, c)| c.0 == token).map(|(e, _)| e);
    }
    for (entity, layers, mut material, fade, mut vis, loops, alpha_twin, mut relit, mark) in
        &mut batches
    {
        if relit.0 {
            continue;
        }
        let Some((token, which)) = frame_booth(layers) else {
            continue;
        };
        let mut rig = match which {
            FrameLight::Studio => Lit::Rig(&mut lights.studio),
            FrameLight::Pane => Lit::Rig(&mut lights.pane),
            FrameLight::Scene => match scene.as_deref_mut() {
                Some(s) => Lit::Scene(s),
                // No glue scene to light it: hidden, as an unready twin, and retried.
                None => {
                    if *vis != Visibility::Hidden {
                        *vis = Visibility::Hidden;
                    }
                    continue;
                }
            },
        };
        let steady = rig.variant(&material.0, &mut mats.materials);
        let twins = fade.as_deref().map(|fm| {
            (
                rig.variant(&fm.cutout, &mut mats.materials),
                rig.relight(
                    &BoothTwins {
                        blend: Some(fm.blend.clone()),
                        zfill: fm.zfill.clone(),
                    },
                    &mut mats.materials,
                ),
            )
        });
        // An effect batch with an alpha of its own blends through its twin while that is partial
        // (`0x821f52`-`0x821f68`), in a frame's walk as in the world's (`0x95ff39` -> `0x821a20`).
        let own = alpha_twin.as_deref().map(|t| {
            (
                rig.variant(&t.steady, &mut mats.materials),
                rig.relight(
                    &BoothTwins {
                        blend: Some(t.blend.clone()),
                        zfill: t.zfill.clone(),
                    },
                    &mut mats.materials,
                ),
            )
        });
        let booth = booths.0.get_mut(token);
        if rig.take_unready() {
            // Never a world-lit batch in a frame: hidden until its twin can be built.
            if *vis != Visibility::Hidden {
                *vis = Visibility::Hidden;
            }
            if let Some(booth) = booth {
                booth.wake = booth.wake.max(BOOTH_SETTLE_FRAMES);
            }
            continue;
        }
        let mut lane = BoothTwins::default();
        if let (Some(mut fm), Some((cutout, relit))) = (fade, twins) {
            fm.cutout = cutout;
            if let Some(blend) = relit.blend.clone() {
                fm.blend = blend;
            }
            fm.zfill = relit.zfill.clone();
            // A frame's scene has no interior light: its light is the frame's.
            fm.bake_blend = None;
            lane = relit;
        } else if let (Some(mut twin), Some((relit_steady, relit))) = (alpha_twin, own) {
            twin.steady = relit_steady;
            if let Some(blend) = relit.blend.clone() {
                twin.blend = blend;
            }
            twin.zfill = relit.zfill.clone();
            lane = relit;
        }
        let animates = loops.is_some_and(|l| {
            super::glue_booth::register_preview_loops(
                &l.0,
                &steady,
                &lane,
                (&mut mats.uv, &mut mats.tint, &mut mats.table),
                &mut mats.materials,
            )
        });
        if let Some(booth) = booth {
            booth.wake = booth.wake.max(BOOTH_SETTLE_FRAMES);
            if let Some(tex) = mats
                .materials
                .get(&steady)
                .and_then(|m| m.base.base_color_texture.clone())
            {
                booth.pending.push(tex);
            }
        }
        material.0 = steady;
        if *vis == Visibility::Hidden {
            *vis = Visibility::Inherited;
        }
        // The model's own alpha (a ghost's, a pet's display alpha) under its frame's, as the walk
        // multiplies the model's `+0x178` into each of its batches (`0x82e1d6`-`0x82e2c1`).
        if let Some(mut mark) = mark {
            let base = model_of(entity, &parents, &models).map_or(1.0, |m| alphas.get(m));
            if mark.base != base {
                mark.base = base;
            }
        }
        relit.0 = true;
        if animates {
            commands
                .entity(entity)
                .insert(benilla_world::doodad_anim::AnimMatPart);
        }
    }
    for (entity, layers) in &effects {
        let Some((_, which)) = frame_booth(layers) else {
            continue;
        };
        let buffer = match which {
            FrameLight::Studio => lights.studio.buffer.clone(),
            FrameLight::Pane => lights.pane.buffer.clone(),
            FrameLight::Scene => scene.as_deref().and_then(|s| s.light_buffer()),
        };
        let mut effect = commands.entity(entity);
        effect.insert(BoothEmitter {
            slot: super::booth_slot_of_layer(layers),
        });
        if let Some(buffer) = buffer {
            effect.insert(benilla_world::particles::buffer::EffectLightOverride(
                buffer,
            ));
        }
    }
}

/// The light a frame batch is relit onto: a booth light, or the glue frame's scene.
enum Lit<'a> {
    Rig(&'a mut light::BoothRig),
    Scene(&'a mut super::glue_booth::CreateScene),
}

impl Lit<'_> {
    /// The batch material's twin on this light; while its source is not resident, the source,
    /// with [`Self::take_unready`] set.
    fn variant(
        &mut self,
        world: &Handle<WowModelMaterial>,
        materials: &mut Assets<WowModelMaterial>,
    ) -> Handle<WowModelMaterial> {
        match self {
            Self::Rig(rig) => rig.variant(world, materials),
            Self::Scene(scene) => scene.lit(world, materials),
        }
    }

    /// The fade twins' twins on this light, as [`light::BoothRig::relight`] relights them.
    fn relight(
        &mut self,
        twins: &BoothTwins,
        materials: &mut Assets<WowModelMaterial>,
    ) -> BoothTwins {
        match self {
            Self::Rig(rig) => rig.relight(twins, materials),
            Self::Scene(scene) => BoothTwins {
                blend: twins.blend.as_ref().map(|m| scene.lit(m, materials)),
                zfill: twins.zfill.as_ref().map(|m| scene.lit(m, materials)),
            },
        }
    }

    /// Whether a twin could not be built since the last call.
    fn take_unready(&mut self) -> bool {
        match self {
            Self::Rig(rig) => rig.take_unready(),
            Self::Scene(scene) => scene.take_unready(),
        }
    }
}

/// What a model's root carries: a frame unit's body, an attached model's link or a declared fade.
type ModelRoot = Or<(
    With<crate::units::entities::frame_scene::FrameBody>,
    With<benilla_world::model_fade::ParentModel>,
    With<benilla_world::model_fade::ModelFade>,
)>;

/// The model `batch` draws for: itself or its nearest ancestor that is a model's root
/// ([`ModelRoot`]). The walk is bounded, as a model's tree is shallow.
fn model_of(
    batch: Entity,
    parents: &Query<&ChildOf>,
    models: &Query<(), ModelRoot>,
) -> Option<Entity> {
    let mut at = batch;
    for _ in 0..32 {
        if models.contains(at) {
            return Some(at);
        }
        at = parents.get(at).ok()?.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_host::pass::ModelSlot;

    fn buffer(
        device: &bevy::render::renderer::RenderDevice,
    ) -> bevy::render::render_resource::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        })
    }

    /// A frame batch as the dressing path spawns it: with its frame's marks on a booth's layer.
    fn born(app: &mut App, e: Entity, layer: usize) -> Entity {
        if let Some(marks) = batch_marks(&RenderLayers::layer(layer)) {
            app.world_mut().entity_mut(e).insert(marks);
        }
        e
    }

    fn built(light_buf: &bevy::render::render_resource::Buffer) -> WowModelMaterial {
        WowModelMaterial {
            base: StandardMaterial::default(),
            extension: benilla_assets::materials::WowModelExt {
                clutter_fade: Vec4::ZERO,
                model_flags: Vec4::ZERO,
                sun_scale: Vec4::ZERO,
                tint: Vec4::ONE,
                sidn: Vec4::ZERO,
                anim_slots: Vec4::ZERO,
                wmo_unified: Vec4::ZERO,
                combiner: Vec4::ZERO,
                stage1: Vec4::ZERO,
                texture2: None,
                light_buf: light_buf.clone(),
            },
        }
    }

    /// A frame's batch is born with its frame's alpha and its relight pending, in the spawn that
    /// makes it, as 12340 hands the copy its frame's light and alpha once on the model
    /// (`0x96015d`-`0x960167`, `0x96010a`-`0x960145`) and nothing per batch afterwards: a pane's
    /// with the pane's slot, a portrait's with none; a world batch, or one on a layer of no booth,
    /// with neither. An entity of the frame that draws nothing (a card's anchor) takes the frame's
    /// layer and scene mark but no batch marks, as before.
    #[test]
    fn a_frames_batch_is_born_with_its_frames_marks() {
        use crate::units::entities::frame_scene::SceneOf;
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        let spawned = app
            .world_mut()
            .run_system_once(|mut commands: Commands| {
                let pane = RenderLayers::layer(super::super::PAPERDOLL_LAYER);
                let portrait = RenderLayers::layer(super::super::PORTRAIT_LAYER_BASE);
                let tile = RenderLayers::layer(super::super::UI_MODEL_FRAME_LAYER_BASE);
                let mut one = |scene: SceneOf| scene.spawn(&mut commands, (), || ()).id();
                let batches = [
                    one(SceneOf::Frame(&pane, true)),
                    one(SceneOf::Frame(&portrait, false)),
                    one(SceneOf::Frame(&tile, true)),
                    one(SceneOf::World),
                ];
                let holder = SceneOf::Frame(&pane, true)
                    .spawn_holder(&mut commands, (), || ())
                    .id();
                (batches, holder)
            })
            .expect("the batches spawn");
        let world = app.world();
        let marks = |e: Entity| {
            (
                world.get::<BoothMatAlpha>(e).map(|m| (m.base, m.slot)),
                world.get::<FrameRelit>(e).map(|r| r.0),
            )
        };
        let ([pane, portrait, tile, world_batch], holder) = spawned;
        assert_eq!(
            marks(pane),
            (
                Some((1.0, Some(ModelSlot::Booth(super::super::PAPERDOLL_SLOT)))),
                Some(false)
            )
        );
        assert_eq!(marks(portrait), (Some((1.0, None)), Some(false)));
        assert_eq!(marks(tile), (None, None), "no booth's layer");
        assert_eq!(marks(world_batch), (None, None), "the world's");
        assert_eq!(marks(holder), (None, None), "a card's anchor draws nothing");
        assert!(world.get::<FrameSceneMember>(holder).is_some());
    }

    /// A frame unit's batch draws with its frame's light and alpha, by its frame's layer
    /// (`0x96015d`-`0x960167`, `0x619d1a`, `0x96010a`-`0x960145`): on a pane's layer the pane's
    /// light, its fade twins too, and the pane's alpha, which hides it below `1e-4`
    /// (`0x821ef0`-`0x821efd`) and draws it through its relit blend twin while partial
    /// (`0x821f52`-`0x821f68`); on a round portrait's layer the portrait's light and no pane alpha;
    /// on a layer of no booth nothing. A batch whose material is not resident yet waits hidden,
    /// never drawn under the world's light. Its emitters take the frame's light and alpha.
    #[test]
    fn a_frame_batch_takes_its_frames_light_and_alpha_by_its_layer() {
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let device = bevy::render::renderer::RenderDevice::from(device);
        let (world_buf, pane_buf, studio_buf) = (buffer(&device), buffer(&device), buffer(&device));
        let mut lights = light::BoothLight::default();
        lights.pane.buffer = Some(pane_buf.clone());
        lights.studio.buffer = Some(studio_buf.clone());
        let mut store = Assets::<WowModelMaterial>::default();
        let steady = store.add(built(&world_buf));
        let blend = store.add(built(&world_buf));
        let mut app = App::new();
        app.register_required_components::<Mesh3d, Visibility>();
        app.insert_resource(store)
            .insert_resource(lights)
            .init_resource::<Booths>()
            .init_resource::<crate::ui_host::model_frame::ModelFrameAlphas>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::doodad_anim::TintAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>();
        let batch = |app: &mut App, layer: usize, material: &Handle<WowModelMaterial>| {
            app.world_mut()
                .spawn((
                    Mesh3d(Handle::default()),
                    MeshMaterial3d(material.clone()),
                    bevy::mesh::MeshTag(0),
                    FadeMaterials {
                        cutout: material.clone(),
                        blend: blend.clone(),
                        bake_blend: None,
                        zfill: None,
                        always_transparent: false,
                        instance_alpha: 1.0,
                    },
                    RenderLayers::layer(layer),
                    FrameSceneMember,
                ))
                .id()
        };
        let batch = |app: &mut App, layer: usize, material: &Handle<WowModelMaterial>| {
            let e = batch(app, layer, material);
            born(app, e, layer)
        };
        let pane = batch(&mut app, super::super::PAPERDOLL_LAYER, &steady);
        let portrait = batch(&mut app, super::super::PORTRAIT_LAYER_BASE, &steady);
        let tile = batch(&mut app, super::super::UI_MODEL_FRAME_LAYER_BASE, &steady);
        // A handle no store holds: its source is not resident.
        let missing = Handle::<WowModelMaterial>::Uuid(
            bevy::asset::uuid::Uuid::from_u128(0xf4a3_0001),
            std::marker::PhantomData,
        );
        let waiting = batch(&mut app, super::super::PAPERDOLL_LAYER, &missing);
        let cloud = {
            use bevy::ecs::system::RunSystemOnce;
            app.world_mut()
                .run_system_once(|mut commands: Commands| {
                    let em = benilla_assets::ModelEmitter {
                        def: benilla_world::testing::plain_particle_def(),
                        texture: Some(Handle::default()),
                        bone_pivot: [0.0; 3],
                        billboard: None,
                        recursion: None,
                        geometry: None,
                        owner_reach: 0.0,
                        water_bound: (Vec3::ZERO, 0.0),
                        idle_seq: 0,
                    };
                    let e = benilla_world::particles::spawn_emitter(
                        &mut commands,
                        &em,
                        Transform::IDENTITY,
                        Default::default(),
                        benilla_world::particles::EmitClock::Pinned,
                    )
                    .expect("a cloud");
                    commands.entity(e).insert((
                        RenderLayers::layer(super::super::PAPERDOLL_LAYER),
                        FrameSceneMember,
                    ));
                    e
                })
                .expect("the cloud spawns")
        };
        app.add_systems(
            Update,
            (frame_lights, super::super::booth::push_booth_mat_alpha).chain(),
        );
        app.update();

        let world = app.world();
        let lit_by = |e: Entity| {
            let mat = world.get::<MeshMaterial3d<WowModelMaterial>>(e).unwrap();
            let mats = world.resource::<Assets<WowModelMaterial>>();
            mats.get(&mat.0).unwrap().extension.light_buf.id()
        };
        let fade_lit_by = |e: Entity| {
            let fm = world.get::<FadeMaterials>(e).unwrap();
            let mats = world.resource::<Assets<WowModelMaterial>>();
            let of = |h: &Handle<WowModelMaterial>| mats.get(h).unwrap().extension.light_buf.id();
            (of(&fm.cutout), of(&fm.blend))
        };
        assert_eq!(lit_by(pane), pane_buf.id(), "the pane's light");
        assert_eq!(fade_lit_by(pane), (pane_buf.id(), pane_buf.id()));
        assert_eq!(lit_by(portrait), studio_buf.id(), "the portrait's light");
        assert_eq!(fade_lit_by(portrait), (studio_buf.id(), studio_buf.id()));
        assert_eq!(lit_by(tile), world_buf.id(), "no booth's layer: untouched");
        let slot = |e: Entity| world.get::<BoothMatAlpha>(e).map(|m| m.slot);
        assert_eq!(
            slot(pane),
            Some(Some(ModelSlot::Booth(super::super::PAPERDOLL_SLOT)))
        );
        assert_eq!(slot(portrait), Some(None), "a portrait has no pane alpha");
        assert_eq!(slot(tile), None);
        assert_eq!(
            *world.get::<Visibility>(waiting).unwrap(),
            Visibility::Hidden,
            "no world-lit batch in a frame"
        );
        assert!(!world.get::<FrameRelit>(waiting).unwrap().0, "retried");
        assert!(world.get::<FrameRelit>(pane).unwrap().0, "relit once");
        let em = world.entity(cloud);
        assert_eq!(
            em.get::<BoothEmitter>().map(|b| b.slot),
            Some(Some(ModelSlot::Booth(super::super::PAPERDOLL_SLOT)))
        );
        assert_eq!(
            em.get::<benilla_world::particles::buffer::EffectLightOverride>()
                .map(|o| o.0.id()),
            Some(pane_buf.id())
        );

        // The pane's alpha: below the floor the batch is skipped, partial it blends.
        let pane_slot = ModelSlot::Booth(super::super::PAPERDOLL_SLOT);
        let set_alpha = |app: &mut App, a: f32| {
            app.world_mut()
                .resource_mut::<crate::ui_host::model_frame::ModelFrameAlphas>()
                .0
                .insert(pane_slot, a);
            app.update();
        };
        set_alpha(&mut app, 0.00005);
        assert_eq!(
            *app.world().get::<Visibility>(pane).unwrap(),
            Visibility::Hidden
        );
        assert_ne!(
            *app.world().get::<Visibility>(portrait).unwrap(),
            Visibility::Hidden,
            "the pane's alpha is not the portrait's"
        );
        set_alpha(&mut app, 0.5);
        let world = app.world();
        assert_ne!(*world.get::<Visibility>(pane).unwrap(), Visibility::Hidden);
        let drawn = world
            .get::<MeshMaterial3d<WowModelMaterial>>(pane)
            .unwrap()
            .0
            .id();
        assert_eq!(drawn, world.get::<FadeMaterials>(pane).unwrap().blend.id());
    }

    /// A batch's frame alpha starts from its model's own (`[copy+0x178]`, multiplied into each of
    /// its batches and of what hangs on it by the walk, `0x82e1d6`-`0x82e2c1`): a pane's unit,
    /// which declares none, gives 1, as before; a glue unit that declares one (a ghost's kit
    /// alpha, a pet's display alpha) gives it to its own batches and to its attached models'. The
    /// glue frame's batches and emitters take its scene's light (`0x4e3a20`), and wait hidden while
    /// the scene has none.
    #[test]
    fn a_frame_batch_takes_its_models_own_alpha_and_the_glue_frame_its_scenes_light() {
        use crate::units::entities::frame_scene::FrameBody;
        use benilla_world::model_fade::{ModelFade, ParentModel};
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let device = bevy::render::renderer::RenderDevice::from(device);
        let (world_buf, pane_buf, scene_buf) = (buffer(&device), buffer(&device), buffer(&device));
        let mut lights = light::BoothLight::default();
        lights.pane.buffer = Some(pane_buf.clone());
        let mut store = Assets::<WowModelMaterial>::default();
        let steady = store.add(built(&world_buf));
        let mut app = App::new();
        app.register_required_components::<Mesh3d, Visibility>();
        app.insert_resource(store)
            .insert_resource(lights)
            .init_resource::<Booths>()
            .init_resource::<crate::ui_host::model_frame::ModelFrameAlphas>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::doodad_anim::TintAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>();
        let unit = |app: &mut App, layer: usize, fade: Option<f32>| {
            let mut e = app.world_mut().spawn((
                FrameBody {
                    net: benilla_session::net::NetEntity {
                        kind: benilla_protocol::EntityKind::Player,
                        display_id: Some(49),
                        scale: 1.0,
                    },
                    layer: RenderLayers::layer(layer),
                    source: None,
                },
                Transform::IDENTITY,
            ));
            if let Some(a) = fade {
                e.insert(ModelFade(a));
            }
            e.id()
        };
        let batch = |app: &mut App, layer: usize, parent: Entity| {
            let e = app
                .world_mut()
                .spawn((
                    Mesh3d(Handle::default()),
                    MeshMaterial3d(steady.clone()),
                    bevy::mesh::MeshTag(0),
                    RenderLayers::layer(layer),
                    FrameSceneMember,
                    ChildOf(parent),
                ))
                .id();
            born(app, e, layer)
        };
        let pane_unit = unit(&mut app, super::super::PAPERDOLL_LAYER, None);
        let pane = batch(&mut app, super::super::PAPERDOLL_LAYER, pane_unit);
        let glue = super::super::GLUE_LAYER;
        let ghost = unit(&mut app, glue, Some(0.5));
        let body = batch(&mut app, glue, ghost);
        // A held item: its root links to the body, its batch under a joint of its own.
        let item = app
            .world_mut()
            .spawn((Transform::IDENTITY, ParentModel(ghost), ChildOf(ghost)))
            .id();
        let joint = app
            .world_mut()
            .spawn((Transform::IDENTITY, ChildOf(item)))
            .id();
        let held = batch(&mut app, glue, joint);
        app.add_systems(
            Update,
            (frame_lights, super::super::booth::push_booth_mat_alpha).chain(),
        );

        // No scene up: the glue batches wait hidden, the pane's is relit.
        app.update();
        let relit = |app: &App, e: Entity| app.world().get::<FrameRelit>(e).unwrap().0;
        assert!(relit(&app, pane));
        assert!(
            !relit(&app, body) && !relit(&app, held),
            "no scene: retried"
        );
        assert_eq!(
            *app.world().get::<Visibility>(body).unwrap(),
            Visibility::Hidden
        );

        let scene = super::super::glue_booth::CreateScene::lit_by(
            Entity::PLACEHOLDER,
            Entity::PLACEHOLDER,
            scene_buf.clone(),
        );
        app.insert_resource(scene);
        app.update();
        let world = app.world();
        let base = |e: Entity| world.get::<BoothMatAlpha>(e).map(|m| m.base);
        assert_eq!(base(pane), Some(1.0), "a pane's unit declares no alpha");
        assert_eq!(base(body), Some(0.5), "the ghost's own alpha");
        assert_eq!(
            base(held),
            Some(0.5),
            "…and its held item's, composed onto it"
        );
        let lit_by = |e: Entity| {
            let mat = world.get::<MeshMaterial3d<WowModelMaterial>>(e).unwrap();
            let mats = world.resource::<Assets<WowModelMaterial>>();
            mats.get(&mat.0).unwrap().extension.light_buf.id()
        };
        assert_eq!(lit_by(pane), pane_buf.id());
        assert_eq!(lit_by(body), scene_buf.id(), "the glue frame's scene light");
        assert_eq!(lit_by(held), scene_buf.id());
        assert_eq!(
            world.get::<BoothMatAlpha>(body).map(|m| m.slot),
            Some(Some(ModelSlot::GlueScene))
        );
    }

    /// An effect batch with an alpha of its own (an item glow's or a hung kit's solid batch) keeps
    /// its own twins ([`AlphaTwin`]), and in a frame they are its frame's too: relit by the
    /// frame's light, and picked by the frame's alpha, as the frame's walk picks any batch
    /// (`0x95ff39` -> `0x821a20`): the blend twin while `A < 0.99999` (`0x821f52`-`0x821f68`), and
    /// at every alpha for a base material blending above AlphaKey (`0x821f32`-`0x821f4c`).
    #[test]
    fn a_frames_effect_batch_blends_through_its_own_twin_in_its_frames_light() {
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let device = bevy::render::renderer::RenderDevice::from(device);
        let (world_buf, pane_buf, studio_buf) = (buffer(&device), buffer(&device), buffer(&device));
        let mut lights = light::BoothLight::default();
        lights.pane.buffer = Some(pane_buf.clone());
        lights.studio.buffer = Some(studio_buf.clone());
        let mut store = Assets::<WowModelMaterial>::default();
        let steady = store.add(built(&world_buf));
        let blend = store.add(built(&world_buf));
        let mut app = App::new();
        app.register_required_components::<Mesh3d, Visibility>();
        app.insert_resource(store)
            .insert_resource(lights)
            .init_resource::<Booths>()
            .init_resource::<crate::ui_host::model_frame::ModelFrameAlphas>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::doodad_anim::TintAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>();
        let batch = |app: &mut App, layer: usize, always_transparent: bool| {
            app.world_mut()
                .spawn((
                    Mesh3d(Handle::default()),
                    MeshMaterial3d(steady.clone()),
                    bevy::mesh::MeshTag(0),
                    AlphaTwin {
                        steady: steady.clone(),
                        blend: blend.clone(),
                        zfill: None,
                        always_transparent,
                    },
                    RenderLayers::layer(layer),
                    FrameSceneMember,
                ))
                .id()
        };
        let batch = |app: &mut App, layer: usize, always_transparent: bool| {
            let e = batch(app, layer, always_transparent);
            born(app, e, layer)
        };
        let pane = batch(&mut app, super::super::PAPERDOLL_LAYER, false);
        let portrait = batch(&mut app, super::super::PORTRAIT_LAYER_BASE, true);
        app.add_systems(
            Update,
            (frame_lights, super::super::booth::push_booth_mat_alpha).chain(),
        );
        app.update();

        let lit_by = |app: &App, h: &Handle<WowModelMaterial>| {
            let mats = app.world().resource::<Assets<WowModelMaterial>>();
            mats.get(h).unwrap().extension.light_buf.id()
        };
        let twins = |app: &App, e: Entity| {
            let t = app.world().get::<AlphaTwin>(e).unwrap();
            (t.steady.clone(), t.blend.clone())
        };
        let drawn = |app: &App, e: Entity| {
            app.world()
                .get::<MeshMaterial3d<WowModelMaterial>>(e)
                .unwrap()
                .0
                .clone()
        };
        let (pane_steady, pane_blend) = twins(&app, pane);
        assert_eq!(
            (lit_by(&app, &pane_steady), lit_by(&app, &pane_blend)),
            (pane_buf.id(), pane_buf.id()),
            "the pane's light on both twins"
        );
        assert_eq!(drawn(&app, pane), pane_steady, "whole, its steady material");
        let (portrait_steady, portrait_blend) = twins(&app, portrait);
        assert_eq!(
            (
                lit_by(&app, &portrait_steady),
                lit_by(&app, &portrait_blend)
            ),
            (studio_buf.id(), studio_buf.id()),
            "the portrait's light on both twins"
        );
        assert_eq!(
            drawn(&app, portrait),
            portrait_blend,
            "blending above AlphaKey: its blend twin at every alpha"
        );

        let pane_slot = ModelSlot::Booth(super::super::PAPERDOLL_SLOT);
        let set_alpha = |app: &mut App, a: f32| {
            app.world_mut()
                .resource_mut::<crate::ui_host::model_frame::ModelFrameAlphas>()
                .0
                .insert(pane_slot, a);
            app.update();
        };
        set_alpha(&mut app, 0.5);
        assert_eq!(drawn(&app, pane), pane_blend, "partial: its blend twin");
        set_alpha(&mut app, 1.0);
        assert_eq!(
            drawn(&app, pane),
            pane_steady,
            "whole again: its steady material"
        );
    }

    /// The pick's edge and its product, and the relit depth twin: the frame's effect batch takes
    /// its blend twin just under `0.99999` and its steady material at it (`0x821f52`-`0x821f68`,
    /// `0xa45528`), on the product of its own alpha (colour × weight) and the frame's, which the
    /// walk multiplies through the parent chain into `+0x19c` (`0x82f27f`-`0x82f28e`), each
    /// factor whole enough alone; its z-fill twin takes the frame's light with the other two.
    #[test]
    fn a_frames_effect_batch_picks_its_twin_at_the_edge_on_its_whole_alpha() {
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let device = bevy::render::renderer::RenderDevice::from(device);
        let (world_buf, pane_buf, studio_buf) = (buffer(&device), buffer(&device), buffer(&device));
        let mut lights = light::BoothLight::default();
        lights.pane.buffer = Some(pane_buf.clone());
        lights.studio.buffer = Some(studio_buf.clone());
        let mut store = Assets::<WowModelMaterial>::default();
        let steady = store.add(built(&world_buf));
        let blend = store.add(built(&world_buf));
        let zfill = store.add(built(&world_buf));
        let mut app = App::new();
        app.register_required_components::<Mesh3d, Visibility>();
        app.insert_resource(store)
            .insert_resource(lights)
            .init_resource::<Booths>()
            .init_resource::<crate::ui_host::model_frame::ModelFrameAlphas>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::doodad_anim::TintAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>();
        // Its own alpha: a constant colour track, sampled to just over the edge.
        let own_alpha = |current: f32| {
            let anim = benilla_formats::AlphaAnim::new(vec![benilla_formats::AlphaSeq {
                color: Some(benilla_formats::ScalarAnim {
                    period: 0.0,
                    step: false,
                    wrap: true,
                    gseq: false,
                    keys: vec![(0.0, current)],
                }),
                weight: None,
            }])
            .map(std::sync::Arc::new)
            .expect("a colour track");
            let mut m = benilla_world::doodad_anim::MatAnim::driving_tag(anim, 0.0, None);
            m.current = current;
            m
        };
        let batch = |app: &mut App, own: Option<f32>| {
            let mut e = app.world_mut().spawn((
                Mesh3d(Handle::default()),
                MeshMaterial3d(steady.clone()),
                bevy::mesh::MeshTag(0),
                AlphaTwin {
                    steady: steady.clone(),
                    blend: blend.clone(),
                    zfill: Some(zfill.clone()),
                    always_transparent: false,
                },
                RenderLayers::layer(super::super::PAPERDOLL_LAYER),
                FrameSceneMember,
            ));
            if let Some(a) = own {
                e.insert(own_alpha(a));
            }
            let e = e.id();
            born(app, e, super::super::PAPERDOLL_LAYER)
        };
        let plain = batch(&mut app, None);
        let own = batch(&mut app, Some(0.999_994));
        app.add_systems(
            Update,
            (frame_lights, super::super::booth::push_booth_mat_alpha).chain(),
        );
        app.update();

        let lit_by = |app: &App, h: &Handle<WowModelMaterial>| {
            let mats = app.world().resource::<Assets<WowModelMaterial>>();
            mats.get(h).unwrap().extension.light_buf.id()
        };
        let twin = |app: &App, e: Entity| app.world().get::<AlphaTwin>(e).unwrap().clone();
        let drawn = |app: &App, e: Entity| {
            app.world()
                .get::<MeshMaterial3d<WowModelMaterial>>(e)
                .unwrap()
                .0
                .clone()
        };
        let t = twin(&app, plain);
        assert_eq!(
            lit_by(&app, t.zfill.as_ref().expect("a depth twin")),
            pane_buf.id(),
            "the depth twin takes the frame's light too"
        );
        assert_eq!(drawn(&app, plain), t.steady);
        assert_eq!(
            drawn(&app, own),
            twin(&app, own).steady,
            "its own alpha alone is whole"
        );

        let pane_slot = ModelSlot::Booth(super::super::PAPERDOLL_SLOT);
        let set_alpha = |app: &mut App, a: f32| {
            app.world_mut()
                .resource_mut::<crate::ui_host::model_frame::ModelFrameAlphas>()
                .0
                .insert(pane_slot, a);
            app.update();
        };
        set_alpha(&mut app, 0.999_98);
        assert_eq!(
            drawn(&app, plain),
            t.blend,
            "just under the edge: its blend twin"
        );
        set_alpha(&mut app, 0.999_99);
        assert_eq!(
            drawn(&app, plain),
            t.steady,
            "at the edge: its steady material"
        );
        set_alpha(&mut app, 0.999_994);
        assert_eq!(
            drawn(&app, plain),
            t.steady,
            "the frame's alpha alone is whole"
        );
        assert_eq!(
            drawn(&app, own),
            twin(&app, own).blend,
            "its own alpha times the frame's is under the edge: its blend twin"
        );
    }
}
