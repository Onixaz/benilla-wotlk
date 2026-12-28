//! Model particles: an emitter whose record names a geometry model draws each particle as a small
//! instance of it (Whirlwind's blades), placed after the sim each frame: its quaternion at its
//! position, scaled by over-life size, colour in its own mat-anim row, alpha in the `MeshTag`. Each
//! blended instance sorts by its own depth in the transparent pass; the reference visits an
//! emitter's particles back to front only under `rt+0x1ac & 0x10`, and the order its model pass
//! draws them in is untraced. Rigged models are not animated: every spell geometry model probed is
//! static.

use benilla_assets::coords::wow_to_bevy;
use benilla_assets::M2Model;
use bevy::camera::visibility::NoFrustumCulling;
use bevy::mesh::MeshTag;
use bevy::prelude::*;

use crate::mat_anim_table::{tint_row, MatAnimTable};
use crate::model_render::{model_material, MaterialCache, ShadeSel};
use benilla_assets::materials::WowModelMaterial;

use super::{ChildDraw, GeometryEmitter, ParticleEmitter};

/// Cap on one emitter's instances (the corpus stays under ~25/s × 3 s); the rest don't draw.
const MAX_INSTANCES: usize = 128;

/// The tint [`model_material`] builds without an M2Color loop, which a row is a delta from.
const BUILT_TINT: [f32; 3] = [1.0; 3];

/// One pooled instance: the model's submeshes as flat world-root [`ChildDraw`] entities, so the
/// direct transform write is exact, each with its own material.
pub(super) struct ModelInstance {
    pub(super) meshes: Vec<(Entity, Handle<WowModelMaterial>)>,
    /// The mat-anim row all its materials read their colour from (`anim_slots.y`), `None` where the
    /// table had none to spare: the colour is then written into each material.
    row: Option<u16>,
}

/// The rows handed to instances, each with a material that reads it: a row is freed when that is
/// gone, so no mesh still up reads another instance's colour.
#[derive(Default)]
pub(super) struct InstanceRows(Vec<(u16, AssetId<WowModelMaterial>)>);

impl InstanceRows {
    /// `table` stays a `ResMut`, so a frame that frees nothing does not mark it changed.
    fn free_dead(
        &mut self,
        table: &mut ResMut<MatAnimTable>,
        materials: &Assets<WowModelMaterial>,
    ) {
        self.0.retain(|&(row, material)| {
            let live = materials.contains(material);
            if !live {
                table.free(row);
            }
            live
        });
    }
}

/// A geometry draw's place, show and tag, which the model-particle pass writes.
type DrawParts = (
    &'static mut Transform,
    &'static mut GlobalTransform,
    &'static mut Visibility,
    &'static mut MeshTag,
);

/// Grow and place each model-particle emitter's instances; runs after
/// [`super::sim::simulate_particles`], so they land on this frame's positions.
pub(super) fn update_model_particles(
    mut commands: Commands,
    models: Res<Assets<M2Model>>,
    mut forms: ResMut<crate::model_forms::ModelForms>,
    mut mesh_assets: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<WowModelMaterial>>,
    light: Res<crate::lighting::SharedLightBuffer>,
    mut table: ResMut<MatAnimTable>,
    mut rows: Local<InstanceRows>,
    mut emitters: Query<&mut ParticleEmitter, With<GeometryEmitter>>,
    mut draws: Query<DrawParts, (With<ChildDraw>, crate::view::SceneObject)>,
) {
    rows.free_dead(&mut table, &materials);
    for mut emitter in &mut emitters {
        let Some(geometry) = emitter.geometry.clone() else {
            continue;
        };
        // Gated: the sim hid these instances, and `Visibility::Inherited` below would re-show
        // them. The sim clears `gated` first, so a thawed pool resumes the frame it wakes.
        if emitter.gated {
            continue;
        }
        let Some(model) = models.get(&geometry) else {
            continue; // still loading: particles simulate meanwhile, nothing draws yet
        };
        // Built now, not paced: a spell's visual must not lag its cast, and these models are tiny.
        forms.ensure_now_static(&geometry, &model.submeshes, &mut mesh_assets);
        let rung = emitter.owner_rung();
        let want = emitter.particles.len().min(MAX_INSTANCES);
        while emitter.model_instances.len() < want {
            let stat_forms = forms.slices(&geometry).stat;
            let row = (!model.submeshes.is_empty())
                .then(|| table.alloc_spare())
                .flatten();
            let meshes: Vec<_> = model
                .submeshes
                .iter()
                .enumerate()
                .map(|(pi, sub)| {
                    // A fresh material per instance: the over-life ramp has its own colour.
                    let mut throwaway = MaterialCache::default();
                    let material = model_material(
                        &mut throwaway,
                        &mut materials,
                        sub.texture.clone(),
                        sub.blend,
                        sub.two_sided,
                        false,
                        false,
                        sub.emissive,
                        sub.additive,
                        false,
                        sub.no_depth_write,
                        sub.no_depth_test,
                        sub.fog_policy,
                        sub.env_map, // texture_unit_lookup > 2 ⇒ the runtime generates this batch's UVs
                        sub.geometry.shadow,
                        // Lit like every entity M2.
                        ShadeSel::Lit,
                        0,
                        None,
                        None, // no turning or scaling texture transform
                        None, // the over-life tint owns the colour, never the M2Color loop
                        None,
                        None,
                        false,
                        None,
                        false, // an effect model is never a skybox
                        &light.0,
                        None, // no animated loop, so no placement key
                        None,
                        1.0,
                    );
                    // Realized now: it is drawn this frame.
                    crate::model_render::lazy::realize(&mut materials, material.id());
                    // The owner-last rung (`ParticleEmitter::owner_rung`), bucketed up: bevy keys
                    // pipelines on `depth_bias`, only buckets are pre-warmed, and a bucket never
                    // sorts a shard under its quad cloud. Opaque batches take no sort bias.
                    if let Some(m) = materials.get_mut(&material) {
                        m.extension.anim_slots.y = f32::from(row.unwrap_or(0));
                        if m.base.alpha_mode == AlphaMode::Blend {
                            m.base.depth_bias = benilla_formats::owner_last_rung_bucket(rung);
                        }
                    }
                    let entity = commands
                        .spawn((
                            Mesh3d(
                                stat_forms
                                    .get(pi)
                                    .map(|(h, _)| h.clone())
                                    .unwrap_or_default(),
                            ),
                            MeshMaterial3d(material.clone()),
                            Transform::IDENTITY,
                            Visibility::Hidden,
                            NoFrustumCulling,
                            MeshTag(crate::mesh_tag::alpha_bits(1.0)),
                            ChildDraw,
                        ))
                        .id();
                    (entity, material)
                })
                .collect();
            rows.0
                .extend(row.zip(meshes.first().map(|(_, material)| material.id())));
            emitter.model_instances.push(ModelInstance { meshes, row });
        }
        let anchored = !emitter.def.model_space();
        let inst_scale = if emitter.def.scale_size_by_instance() {
            emitter.placement.scale.x.max(1e-4)
        } else {
            1.0
        };
        for (i, slot) in emitter.model_instances.iter().enumerate() {
            let Some(p) = emitter.particles.get(i) else {
                for (e, _) in &slot.meshes {
                    if let Ok((_, _, mut vis, _)) = draws.get_mut(*e) {
                        if *vis != Visibility::Hidden {
                            *vis = Visibility::Hidden;
                        }
                    }
                }
                continue;
            };
            let u = (p.age / p.life).clamp(0.0, 1.0);
            // No texture atlas here: only colour and size reach a model particle.
            let ol = emitter.def.over_life.sample(u);
            // A model particle scales uniformly by the x extent and its roll.
            let (mut rgba, size) = (ol.color, ol.size[0] * p.size_mul[0]);
            // The owning model's render alpha, into the instance's `MeshTag` alpha.
            rgba[3] *= emitter.render_alpha();
            let quat = emitter.tumble.get(i).map_or(Quat::IDENTITY, |tb| tb.quat);
            let tf = if anchored {
                Transform {
                    // World mode: through the ride frame (identity off a transport).
                    translation: emitter.ride.to_world(p.pos),
                    rotation: emitter.ride.rotation() * quat,
                    scale: Vec3::splat(size * inst_scale),
                }
            } else {
                Transform {
                    translation: emitter
                        .placement
                        .transform_point(wow_to_bevy(p.pos.to_array())),
                    rotation: emitter.placement.rotation * quat,
                    scale: Vec3::splat(size * inst_scale),
                }
            };
            let rgb = [rgba[0], rgba[1], rgba[2]];
            if let Some(row) = slot.row {
                table.set(row, tint_row(rgb, BUILT_TINT));
            }
            for (e, mat) in &slot.meshes {
                if let Ok((mut t, mut g, mut vis, mut tag)) = draws.get_mut(*e) {
                    *t = tf;
                    *g = GlobalTransform::from(tf);
                    if *vis != Visibility::Inherited {
                        *vis = Visibility::Inherited;
                    }
                    *tag = MeshTag(crate::mesh_tag::alpha_bits(rgba[3]));
                }
                if slot.row.is_none() {
                    let tint = Vec3::from(rgb).extend(1.0);
                    if materials.get(mat).is_some_and(|m| m.extension.tint != tint) {
                        if let Some(m) = materials.get_mut(mat) {
                            m.extension.tint = tint;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::particles::{spawn_emitter, EmitClock, Particle};
    use benilla_formats::LifeTrack;
    use bevy::asset::AssetPlugin;
    use bevy::ecs::system::RunSystemOnce;

    const BIRTH: [f32; 3] = [1.0, 0.0, 0.0];
    const DEATH: [f32; 3] = [0.0, 0.0, 1.0];

    fn particle(age: f32) -> Particle {
        Particle {
            pos: Vec3::ZERO,
            vel: Vec3::ZERO,
            age,
            life: 1.0,
            life_seed: 0.0,
            size_mul: [1.0; 2],
            base_spin: 0.0,
            spin: 0.0,
            cell: 0,
            phase: 0,
            fresh: false,
        }
    }

    /// The handles below a test app's own range of material ids: a built material parks in a
    /// process-wide table by id, where another test's app would take it.
    #[derive(Resource)]
    struct Below(
        #[expect(dead_code, reason = "held, or the ids are handed out again")]
        Vec<Handle<WowModelMaterial>>,
    );

    /// An app with one emitter of a two-batch model, red at birth and blue at death; `range` is the
    /// test's own.
    fn app(range: usize) -> (App, Entity) {
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let light = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 64,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<WowModelMaterial>()
            .init_asset::<M2Model>()
            .init_asset::<Mesh>()
            .init_resource::<crate::model_forms::ModelForms>()
            .init_resource::<MatAnimTable>()
            .insert_resource(crate::lighting::SharedLightBuffer(light.into()))
            .add_systems(PostUpdate, update_model_particles);
        let materials = app.world().resource::<Assets<WowModelMaterial>>();
        let below = (0..range * 10_000).map(|_| materials.reserve_handle());
        let below = Below(below.collect());
        app.insert_resource(below);
        let mut model = crate::particles::animate_list_tests::recursion_model(Vec::new());
        model.submeshes = vec![
            crate::model_forms::tests::sub(3),
            crate::model_forms::tests::sub(3),
        ];
        let geometry = app.world_mut().resource_mut::<Assets<M2Model>>().add(model);
        let mut def = crate::testing::plain_particle_def();
        def.over_life.color = LifeTrack {
            times: vec![0.0, 1.0],
            values: vec![BIRTH.map(|c| c * 255.0), DEATH.map(|c| c * 255.0)],
        };
        let emitter = benilla_assets::ModelEmitter {
            def,
            texture: Some(Handle::default()),
            bone_pivot: [0.0; 3],
            billboard: None,
            recursion: None,
            geometry: Some(geometry),
            owner_reach: 0.0,
            water_bound: (Vec3::ZERO, 0.0),
            idle_seq: 0,
        };
        let e = app
            .world_mut()
            .run_system_once(move |mut c: Commands| {
                let place = Transform::IDENTITY;
                spawn_emitter(&mut c, &emitter, place, default(), EmitClock::Pinned)
            })
            .expect("the spawn runs")
            .expect("an emitter");
        (app, e)
    }

    /// One frame with the emitter's particles at `ages`.
    fn frame(app: &mut App, e: Entity, ages: &[f32]) {
        app.world_mut()
            .get_mut::<ParticleEmitter>(e)
            .expect("the emitter")
            .particles = ages.iter().copied().map(particle).collect();
        app.update();
    }

    /// Each instance's materials, as `(row, the colour the shader adds up)`.
    fn drawn(app: &App, e: Entity) -> Vec<Vec<(u16, [f32; 3])>> {
        let materials = app.world().resource::<Assets<WowModelMaterial>>();
        let table = app.world().resource::<MatAnimTable>();
        let emitter = app.world().get::<ParticleEmitter>(e).expect("the emitter");
        let colour = |m: &Handle<WowModelMaterial>| {
            let ext = &materials.get(m).expect("realized").extension;
            let row = ext.anim_slots.y as u16;
            let delta = table.row(row);
            let tint = ext.tint.to_array();
            (row, std::array::from_fn(|i| tint[i] + delta[i]))
        };
        emitter
            .model_instances
            .iter()
            .map(|i| i.meshes.iter().map(|(_, m)| colour(m)).collect())
            .collect()
    }

    fn edits(app: &mut App) -> usize {
        app.world_mut()
            .resource_mut::<Messages<AssetEvent<WowModelMaterial>>>()
            .drain()
            .filter(|e| matches!(e, AssetEvent::Modified { .. }))
            .count()
    }

    /// Every batch of an instance reads the instance's one row, each instance its own, and once
    /// built its materials are never written again; the rows go back with the emitter.
    #[test]
    fn an_instances_colour_reaches_its_batches_through_one_row() {
        let (mut app, e) = app(1);
        let fresh = app.world().resource::<MatAnimTable>().spare();
        frame(&mut app, e, &[0.0, 1.0]);
        let first = drawn(&app, e);
        let [young, old] = &first[..] else {
            panic!("two instances: {first:?}");
        };
        assert_eq!(young.len(), 2, "a mesh per batch");
        assert!(young.iter().all(|m| *m == (young[0].0, BIRTH)), "{first:?}");
        assert!(old.iter().all(|m| *m == (old[0].0, DEATH)), "{first:?}");
        assert!(young[0].0 != 0 && old[0].0 != 0 && young[0].0 != old[0].0);
        assert_eq!(app.world().resource::<MatAnimTable>().spare(), fresh - 2);
        app.update();
        edits(&mut app);
        frame(&mut app, e, &[1.0, 0.0]);
        app.update();
        let next = drawn(&app, e);
        assert_eq!((next[0][0].1, next[1][0].1), (DEATH, BIRTH));
        assert_eq!(edits(&mut app), 0, "a new colour writes no material");
        app.world_mut().entity_mut(e).despawn();
        let meshes: Vec<Entity> = app
            .world_mut()
            .query_filtered::<Entity, With<ChildDraw>>()
            .iter(app.world())
            .collect();
        for mesh in meshes {
            app.world_mut().entity_mut(mesh).despawn();
        }
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(app.world().resource::<MatAnimTable>().spare(), fresh);
    }

    /// With no row to spare the colour goes into the materials, and only when it changed.
    #[test]
    fn an_instance_with_no_row_writes_its_materials_when_its_colour_changes() {
        let (mut app, e) = app(2);
        let mut table = app.world_mut().resource_mut::<MatAnimTable>();
        while table.alloc_spare().is_some() {}
        frame(&mut app, e, &[0.0]);
        assert_eq!(drawn(&app, e), [[(0, BIRTH); 2]]);
        app.update();
        edits(&mut app);
        frame(&mut app, e, &[0.0]);
        app.update();
        assert_eq!(edits(&mut app), 0, "the same colour writes nothing");
        frame(&mut app, e, &[1.0]);
        app.update();
        assert_eq!(drawn(&app, e), [[(0, DEATH); 2]]);
        assert_eq!(edits(&mut app), 2, "one write a material");
    }
}
