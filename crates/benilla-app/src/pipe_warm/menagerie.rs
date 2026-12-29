//! The menagerie, `pipe_warm`'s warm set: one tiny rig per reachable pipeline variant, and the
//! lane-coverage tests that keep a new lane from shipping unwarmed.

use benilla_formats::{FogPolicy, ModelBlend, RenderSubmesh};
use bevy::asset::RenderAssetUsages;
use bevy::camera::primitives::MeshAabb;
use bevy::ecs::system::SystemParam;
use bevy::mesh::{Indices, MeshTag, PrimitiveTopology};
use bevy::prelude::*;
use bevy::render::render_resource::Buffer;

use benilla_assets::materials::{LiquidMaterial, WowModelMaterial};
use benilla_world::clouds::CloudMaterial;
use benilla_world::model_render::{
    far_twin_of, model_material, skybox_order, zfill_material, MaterialCache, ShadeSel,
};
use benilla_world::sky::SkyMaterial;
use benilla_world::sun::{CelestialMaterial, StarMaterial};

use super::WarmRig;

// --------------------------------------------------------------------------------------------
// The warm set: the model lane (4 vertex layouts by the blend and depth-flag families, 4 more
// with a combiner's second UV set), its shard-rung and far-side-of-water twins, and the sky and
// water lanes. Each rig is 1 cm on a camera that renders under the cover, so its draw queues its
// pipeline through the production specialize path. A variant this misses shows as the tripwire's
// "compiled LIVE" warn.

/// The lanes' material stores, bundled for [`run_warm_pass`]'s arity. The sky and water stores
/// are complete at `Startup`, so iterating them is the reachable set; the WMO skybox is a cross of
/// `WowModelMaterial` keys, warmed with the model cross.
#[derive(SystemParam)]
pub(super) struct WarmLanes<'w> {
    celestial: ResMut<'w, Assets<CelestialMaterial>>,
    stars: ResMut<'w, Assets<StarMaterial>>,
    clouds: ResMut<'w, Assets<CloudMaterial>>,
    sky: ResMut<'w, Assets<SkyMaterial>>,
    liquid: ResMut<'w, Assets<LiquidMaterial>>,
    /// For representatives of the on-demand nameplate and raid-mark materials.
    standard: ResMut<'w, Assets<StandardMaterial>>,
    /// The fallback cube: production mesh + materials, drawn while a model streams.
    cubes: Option<Res<'w, crate::entities::CubeAssets>>,
    /// For the twin booth's render target and the stand-in textures.
    pub(super) images: ResMut<'w, Assets<Image>>,
    /// For the minimap interior composite's tile material, through its production builder.
    ui_quads: ResMut<'w, Assets<crate::ui_pass::UiQuadMaterial>>,
}

/// A booth camera, its layer and whether it is a bake (HDR) or a model frame (not). Booths run
/// `Msaa::Off`, so each model pipeline has a samples=1 twin per projection class and HDR bit: a
/// real booth's Perspective placeholder, and the custom projection its first bake installs, which
/// the twins ([`crate::portrait::spawn_warm_booth`], [`crate::portrait::spawn_warm_frame`]) carry.
pub(super) type BoothCamQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static bevy::camera::visibility::RenderLayers,
        Has<bevy::render::view::Hdr>,
    ),
    With<crate::portrait::BoothCam>,
>;

/// One material in the world/booth model cross: the flags `model_material` keys its pipeline
/// specialization apart by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ModelVariant {
    two_sided: bool,
    emissive: bool,
    blend: ModelBlend,
    additive: bool,
    fade: bool,
    no_depth_write: bool,
    no_depth_test: bool,
}

/// Every steady blend, additive glow card and fade twin the M2 producers can build
/// (`entity_variants`, `char_variants`, `steady_twins`, `off_world_variants`), lit and unlit; an
/// alpha-key fade twin carries its own `twin_cutout` pipeline.
fn model_variants() -> Vec<ModelVariant> {
    let mut out = Vec::new();
    for two_sided in [false, true] {
        for emissive in [false, true] {
            for blend in [
                ModelBlend::Opaque,
                ModelBlend::AlphaTest,
                ModelBlend::Blend,
                ModelBlend::Mod,
                ModelBlend::Mod2x,
            ] {
                // M2 Mod/Mod2x are unlit already (`WOW_UNLIT_M2`), so an M2 UNLIT 0x01 copy is the
                // same pipeline.
                if emissive && matches!(blend, ModelBlend::Mod | ModelBlend::Mod2x) {
                    continue;
                }
                for no_depth_write in [false, true] {
                    for no_depth_test in [false, true] {
                        out.push(ModelVariant {
                            two_sided,
                            emissive,
                            blend,
                            additive: false,
                            fade: false,
                            no_depth_write,
                            no_depth_test,
                        });
                    }
                }
            }
            // The additive glow-card blend and the distance-fade blend, each over the full
            // depth-flag cross: the builders forward the batch's 0x10/0x08 flags into both.
            for additive in [true, false] {
                for no_depth_write in [false, true] {
                    for no_depth_test in [false, true] {
                        out.push(ModelVariant {
                            two_sided,
                            emissive,
                            blend: ModelBlend::Blend,
                            additive,
                            fade: !additive,
                            no_depth_write,
                            no_depth_test,
                        });
                    }
                }
            }
            // The opaque and alpha-key sources' fade twins; an alpha-key source also carries its
            // own `twin_cutout` pipeline (`WOW_TWIN_CUTOUT`).
            for blend in [ModelBlend::Opaque, ModelBlend::AlphaTest] {
                for no_depth_write in [false, true] {
                    for no_depth_test in [false, true] {
                        out.push(ModelVariant {
                            two_sided,
                            emissive,
                            blend,
                            additive: false,
                            fade: true,
                            no_depth_write,
                            no_depth_test,
                        });
                    }
                }
            }
        }
    }
    out
}

/// The off-world rig lane's material cross: the glue scene and character and the UI tiles
/// relight the same builders' materials under `VariantLane::RigUnfogged`/`RigFogged`
/// (`ShadeSel::Rig`), a distinct `WOW_RIG_LANE` pipeline.
fn rig_lane_variants() -> Vec<ModelVariant> {
    model_variants()
}

/// The depth-prime twins `zfill_material` builds: plain and alpha-key, either sidedness.
fn zfill_combos() -> Vec<(bool, bool)> {
    let mut out = Vec::new();
    for two_sided in [false, true] {
        for cutout in [false, true] {
            out.push((two_sided, cutout));
        }
    }
    out
}

/// One material of the model cross: the variant's batch axes with the lane's shade selector.
fn model_cross_material(
    v: &ModelVariant,
    cache: &mut MaterialCache,
    materials: &mut Assets<WowModelMaterial>,
    light: &Buffer,
    shade: ShadeSel,
) -> Handle<WowModelMaterial> {
    model_material(
        cache,
        materials,
        None,
        v.blend,
        v.two_sided,
        false,
        false,
        v.emissive,
        v.additive,
        v.fade,
        v.no_depth_write,
        v.no_depth_test,
        FogPolicy::Scene,
        false,
        benilla_formats::ShadowRule::default(),
        shade,
        0,
        None,
        None, // no turning or scaling texture transform
        None,
        None,
        None,
        false,
        None,
        false,
        light,
        None,
        None,
        1.0,
    )
}

/// The layouts the off-world rig lane's cell-scissor clones warm on: every layout, both UV sets.
fn rig_cell_layouts<'a>(
    layouts: &'a [(Handle<Mesh>, Option<bevy::camera::primitives::Aabb>, bool)],
    uv2_layouts: &'a [(Handle<Mesh>, Option<bevy::camera::primitives::Aabb>, bool)],
) -> impl Iterator<Item = &'a (Handle<Mesh>, Option<bevy::camera::primitives::Aabb>, bool)> {
    layouts.iter().chain(uv2_layouts)
}

/// Spawn one tiny quad per reachable pipeline variant and return the count. Materials come from
/// the production builders or live stores and meshes from the production builders, so neither
/// can drift from the real spawn paths.
pub(super) fn spawn_menagerie(
    commands: &mut Commands,
    cam: Entity,
    booths: &[(Entity, bevy::camera::visibility::RenderLayers, bool)],
    twins: &[(Entity, bevy::camera::visibility::RenderLayers)],
    warm_frame: &(Entity, bevy::camera::visibility::RenderLayers),
    warm_ortho: &(Entity, bevy::camera::visibility::RenderLayers),
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<WowModelMaterial>,
    lanes: &mut WarmLanes,
    cache: &mut MaterialCache,
    light: &Buffer,
) -> usize {
    // The model lane's layouts: static and skinned, plain and vertex-coloured (strides
    // 32/48/56/72). Statics are render-world-only, so their Aabb is inserted explicitly.
    let mut layouts: Vec<(Handle<Mesh>, Option<bevy::camera::primitives::Aabb>, bool)> = Vec::new();
    // The same four with a combiner's second UV set, an M2 entity's or a booth's: the main cross
    // only, never far-twinned, on a UI tile or a shard rung.
    let mut uv2_layouts = Vec::new();
    for uv2 in [false, true] {
        for colors in [false, true] {
            let stat = benilla_assets::submesh_to_static_mesh(&warm_quad(colors, false, uv2));
            let aabb = stat.compute_aabb();
            let skin = benilla_assets::submesh_to_skinned_mesh(&warm_quad(colors, true, uv2));
            let into = if uv2 { &mut uv2_layouts } else { &mut layouts };
            into.push((meshes.add(stat), aabb, false));
            into.push((meshes.add(skin), None, true));
        }
    }

    // The full cross is deliberate: every branch is authorable in an M2 or WMO (blends, the
    // 0x10/0x08 depth flags, sidedness).
    let mut mats: Vec<Handle<WowModelMaterial>> = Vec::new();
    // The sky lane stays apart: static layout only, never far-twinned or on a booth.
    let mut sky_mats: Vec<Handle<WowModelMaterial>> = Vec::new();
    // M2 UNLIT 0x01 over the lit blends (`WOW_UNLIT_M2`): the world camera only, every layout.
    let mut unlit_mats: Vec<Handle<WowModelMaterial>> = Vec::new();
    for v in &model_variants() {
        let mat = model_cross_material(v, cache, materials, light, ShadeSel::Lit);
        if v.emissive {
            unlit_mats.push(mat);
        } else {
            mats.push(mat);
        }
    }
    // The depth-prime twins (colour writes masked off), plain and cutout.
    let mut zfill_mats: Vec<Handle<WowModelMaterial>> = Vec::new();
    for (two_sided, cutout) in zfill_combos() {
        let z = zfill_material(cache, materials, None, two_sided, cutout, light);
        zfill_mats.push(z.clone());
        mats.push(z);
    }
    // The skybox lane: `sky_depth` is a `WowModelKey` axis (the forced-far-depth branch), and
    // each draw rung its own `depth_bias` integer. Built as `M2BatchMaterials::skybox` builds
    // it: depth-write off, depth-test on, every blend and sidedness, steady and fade twin.
    for two_sided in [false, true] {
        for rung in 0..benilla_world::skybox::SKY_RUNGS {
            for blend in [
                ModelBlend::Opaque,
                ModelBlend::AlphaTest,
                ModelBlend::Blend,
                ModelBlend::Mod,
                ModelBlend::Mod2x,
            ] {
                for additive in [false, true] {
                    for fade in [false, true] {
                        sky_mats.push(model_material(
                            cache,
                            materials,
                            None,
                            blend,
                            two_sided,
                            false,
                            false,
                            true, // every shipped skybox batch is unlit
                            additive,
                            fade,
                            true,  // depth-write off
                            false, // depth-test on
                            FogPolicy::Off,
                            false,
                            benilla_formats::ShadowRule::default(),
                            ShadeSel::Lit,
                            skybox_order(rung, 0),
                            None,
                            None, // no turning or scaling texture transform
                            None,
                            None,
                            None,
                            false,
                            None,
                            true, // the sky lane
                            light,
                            None, // the shared lane
                            None,
                            1.0,
                        ));
                    }
                }
            }
        }
    }
    // The ground-clutter lane, both sidednesses and all three alpha modes its builder maps to
    // (Opaque, Mask, Blend). The pipeline sees only key bits, so `clutter_fade` is armed on a
    // copy of the plain material, leaving the dedup cache's entry untouched.
    for two_sided in [false, true] {
        for blend in [ModelBlend::Opaque, ModelBlend::AlphaTest, ModelBlend::Blend] {
            let plain = model_material(
                cache,
                materials,
                None,
                blend,
                two_sided,
                false,
                false,
                false,
                false,
                false,
                false,
                false,
                FogPolicy::Scene,
                // Not a `WowModelKey` axis: it swaps a sampled UV, not pipeline state.
                false,
                benilla_formats::ShadowRule::default(),
                ShadeSel::Lit,
                0,
                None,
                None, // no turning or scaling texture transform
                None,
                None,
                None,
                false,
                None,
                false, // the world lane
                light,
                None, // the shared lane
                None,
                1.0,
            );
            // `model_render::lazy` parks a built material until something binds it.
            benilla_world::model_render::lazy::realize_all(materials);
            if let Some(m) = materials.get(&plain) {
                let mut m = m.clone();
                m.extension.clutter_fade = Vec4::new(52.5, 70.0, 0.0, 1.0);
                let clutter = materials.add(m);
                mats.push(clutter);
            }
        }
    }

    // The shard-rung rows: a model particle's `depth_bias` carries its owner-last rung, a key
    // axis, so the runtime stamps only the closed bucket set and this compiles it. Every 1.12.1
    // shard batch is Blend, either sidedness, either additive, no depth write (`benilla-extract
    // shardcensus`); built as bias-stamped copies as the runtime does.
    let mut shard_mats: Vec<Handle<WowModelMaterial>> = Vec::new();
    for &bucket in benilla_formats::OWNER_RUNG_BUCKETS.iter() {
        for two_sided in [false, true] {
            for additive in [false, true] {
                for no_depth_write in [false, true] {
                    let h = model_material(
                        cache,
                        materials,
                        None,
                        ModelBlend::Blend,
                        two_sided,
                        false,
                        false,
                        false,
                        additive,
                        false,
                        no_depth_write,
                        false,
                        FogPolicy::Scene,
                        // Not a `WowModelKey` axis: it swaps a sampled UV, not pipeline state.
                        false,
                        benilla_formats::ShadowRule::default(),
                        ShadeSel::Lit,
                        0,
                        None,
                        None, // no turning or scaling texture transform
                        None,
                        None,
                        None,
                        false,
                        None,
                        false, // the world lane
                        light,
                        None, // the shared lane
                        None,
                        1.0,
                    );
                    benilla_world::model_render::lazy::realize_all(materials);
                    if let Some(m) = materials.get(&h) {
                        let mut m = m.clone();
                        m.base.depth_bias = bucket;
                        shard_mats.push(materials.add(m));
                    }
                }
            }
        }
    }

    // The far-side-of-water twins: `classify_water_side` swaps a transparent material for its
    // `far_twin_of`, a distinct pipeline key the cache never dedups against the near one.
    let far_mats = far_twins_of(materials, &mats);
    let far_shard_mats = far_twins_of(materials, &shard_mats);
    // The far-wall twins: `far_wall` draws a world part wholly inside the wall through its opaque
    // material's wall-free twin, on the world camera only.
    let wall_mats = wall_twins_of(materials, &mats);
    let wall_sky_mats = wall_twins_of(materials, &sky_mats);
    let far_unlit_mats = far_twins_of(materials, &unlit_mats);
    let wall_unlit_mats = wall_twins_of(materials, &unlit_mats);
    // The off-world rig lane: the same cross under `ShadeSel::Rig`, with its cell-scissor
    // (`anim_slots.w`, the `ui_cell` key) tile clones craft in `ui_models::build_tile`, and the
    // relit depth-prime twins.
    let rig_mats: Vec<Handle<WowModelMaterial>> = rig_lane_variants()
        .iter()
        .map(|v| model_cross_material(v, cache, materials, light, ShadeSel::Rig))
        .collect();
    benilla_world::model_render::lazy::realize_all(materials);
    let cell_clone = |materials: &mut Assets<WowModelMaterial>,
                      src: &[Handle<WowModelMaterial>]|
     -> Vec<Handle<WowModelMaterial>> {
        src.iter()
            .filter_map(|h| {
                let mut m = materials.get(h)?.clone();
                m.extension.anim_slots.w = 1.0;
                Some(materials.add(m))
            })
            .collect()
    };
    let rig_cell_mats = cell_clone(materials, &rig_mats);
    let rig_zfill_mats: Vec<Handle<WowModelMaterial>> = zfill_mats
        .iter()
        .filter_map(|h| {
            let mut m = materials.get(h)?.clone();
            m.extension.sun_scale.x = ShadeSel::Rig.selector();
            Some(materials.add(m))
        })
        .collect();
    let rig_zfill_cell_mats = cell_clone(materials, &rig_zfill_mats);

    let mut count = 0;
    for (mesh, aabb, skinned) in layouts.iter().chain(&uv2_layouts) {
        for mat in unlit_mats.iter().chain(&wall_unlit_mats) {
            spawn_model_rig(commands, cam, None, mesh, aabb, *skinned, mat);
            count += 1;
        }
    }
    for (mesh, aabb, skinned) in &layouts {
        for mat in &far_unlit_mats {
            spawn_model_rig(commands, cam, None, mesh, aabb, *skinned, mat);
            count += 1;
        }
    }
    for (mesh, aabb, skinned) in layouts.iter().chain(&uv2_layouts) {
        for mat in &wall_mats {
            spawn_model_rig(commands, cam, None, mesh, aabb, *skinned, mat);
            count += 1;
        }
    }
    {
        let (mesh, aabb, _) = &layouts[0];
        for mat in &wall_sky_mats {
            spawn_model_rig(commands, cam, None, mesh, aabb, false, mat);
            count += 1;
        }
    }
    for (mesh, aabb, skinned) in &uv2_layouts {
        for mat in &mats {
            spawn_model_rig(commands, cam, None, mesh, aabb, *skinned, mat);
            count += 1;
            for (booth_cam, layers, _) in booths {
                spawn_model_rig(
                    commands,
                    *booth_cam,
                    Some(layers.clone()),
                    mesh,
                    aabb,
                    *skinned,
                    mat,
                );
                count += 1;
            }
        }
    }
    // The main cross and its far twins ride every layout, on the world camera, a real bake and a
    // real model frame booth, and the twins; the orthographic twin (an orthographic UI model tile's
    // camera) takes the main cross only, as no water classify runs over a tile. Shard rows ride
    // the static layouts on the world camera only: shard models are static and never on a booth.
    for (mesh, aabb, skinned) in &layouts {
        for mat in mats.iter().chain(far_mats.iter()) {
            spawn_model_rig(commands, cam, None, mesh, aabb, *skinned, mat);
            count += 1;
            for (booth_cam, layers, _) in booths {
                spawn_model_rig(
                    commands,
                    *booth_cam,
                    Some(layers.clone()),
                    mesh,
                    aabb,
                    *skinned,
                    mat,
                );
                count += 1;
            }
            for (twin, layers) in twins {
                spawn_model_rig(
                    commands,
                    *twin,
                    Some(layers.clone()),
                    mesh,
                    aabb,
                    *skinned,
                    mat,
                );
                count += 1;
            }
        }
        for mat in &mats {
            spawn_model_rig(
                commands,
                warm_ortho.0,
                Some(warm_ortho.1.clone()),
                mesh,
                aabb,
                *skinned,
                mat,
            );
            count += 1;
        }
        if !*skinned {
            for mat in shard_mats.iter().chain(far_shard_mats.iter()) {
                spawn_model_rig(commands, cam, None, mesh, aabb, false, mat);
                count += 1;
            }
        }
    }
    // The off-world rig lane: the glue scene and glue character draw it on the glue camera (the
    // HDR Perspective booth), and the UI tiles draw it on the non-HDR custom and orthographic
    // model-frame cameras, with the tile's cell scissor clone (`anim_slots.w`).
    if let Some((glue_cam, glue_layers, _)) = booths.iter().find(|(_, _, hdr)| *hdr) {
        for (mesh, aabb, skinned) in layouts.iter().chain(&uv2_layouts) {
            for mat in rig_mats.iter().chain(rig_zfill_mats.iter()) {
                spawn_model_rig(
                    commands,
                    *glue_cam,
                    Some(glue_layers.clone()),
                    mesh,
                    aabb,
                    *skinned,
                    mat,
                );
                count += 1;
            }
        }
    }
    for (mesh, aabb, skinned) in rig_cell_layouts(&layouts, &uv2_layouts) {
        for mat in rig_cell_mats.iter().chain(rig_zfill_cell_mats.iter()) {
            spawn_model_rig(
                commands,
                warm_frame.0,
                Some(warm_frame.1.clone()),
                mesh,
                aabb,
                *skinned,
                mat,
            );
            spawn_model_rig(
                commands,
                warm_ortho.0,
                Some(warm_ortho.1.clone()),
                mesh,
                aabb,
                *skinned,
                mat,
            );
            count += 2;
        }
    }

    // The merged-blob layouts (`WOW_STATIC_MERGE`): the static layouts plus the baked fade
    // sphere and the interior-prop probe slot, strides 48/52 and 64/68, keyed by the
    // `WOW_MERGED_FADE`/`WOW_MERGED_SLOT` defs. World camera only: a blob never far-twins or
    // reaches a booth.
    for colors in [false, true] {
        for slot in [false, true] {
            let part = std::sync::Arc::new(warm_quad(colors, false, false));
            let (mesh, mn, mx, _center) = benilla_assets::merged_static_mesh_faded(
                &[(part, Transform::IDENTITY)],
                &[Vec4::new(0.0, 0.0, 0.0, 1.0)],
                slot.then_some(&[0u32][..]),
            );
            let aabb = Some(bevy::camera::primitives::Aabb::from_min_max(mn, mx));
            let mesh = meshes.add(mesh);
            for mat in &mats {
                spawn_model_rig(commands, cam, None, &mesh, &aabb, false, mat);
                count += 1;
            }
        }
    }

    // The skybox rows: `skybox::sky_mesh` inserts POSITION + NORMAL + UV_0 + UV_1 + COLOR for
    // static sky batches, plus `ATTRIBUTE_WOW_JOINT_INDEX` / `ATTRIBUTE_WOW_JOINT_WEIGHT`
    // (`WOW_RIG_SKIN`) for bone-animated skies, on the world camera only.
    {
        let sky_mesh = meshes.add(benilla_world::skybox::warm_mesh());
        let sky_skinned_mesh = meshes.add(benilla_world::skybox::warm_skinned_mesh());
        let sky_aabb = Some(bevy::camera::primitives::Aabb::from_min_max(
            Vec3::ZERO,
            Vec3::new(1.0, 1.0, 0.0),
        ));
        for mat in &sky_mats {
            spawn_model_rig(commands, cam, None, &sky_mesh, &sky_aabb, false, mat);
            spawn_model_rig(
                commands,
                cam,
                None,
                &sky_skinned_mesh,
                &sky_aabb,
                false,
                mat,
            );
            count += 2;
        }
    }

    // The sky and water lanes: every material in these stores gets a rig with its production
    // layout. `layouts` is [static plain, skinned plain, static colours, skinned colours].
    let (plain_mesh, plain_aabb, _) = layouts[0].clone();
    let (colours_mesh, colours_aabb, _) = layouts[2].clone();
    let posuv = meshes.add(warm_pos_uv_mesh());
    let liquid_mesh = meshes.add(warm_liquid_mesh(false));
    let liquid_color_mesh = meshes.add(warm_liquid_mesh(true));
    // Celestial discs and glares (`sun::setup` quads: position, normal, UV).
    for mat in lane_handles(&mut lanes.celestial) {
        spawn_lane_rig(
            commands,
            cam,
            None,
            &plain_mesh,
            plain_aabb.as_ref(),
            mat,
            &mut count,
        );
    }
    // Stars: `Stars.m2` patches carry position and UV; the assetless fallback adds normals.
    for mat in lane_handles(&mut lanes.stars) {
        spawn_lane_rig(commands, cam, None, &posuv, None, mat.clone(), &mut count);
        spawn_lane_rig(
            commands,
            cam,
            None,
            &plain_mesh,
            plain_aabb.as_ref(),
            mat,
            &mut count,
        );
    }
    // The cloud dome (position, normal, UV, colour) and the gradient dome (without colour).
    for mat in lane_handles(&mut lanes.clouds) {
        spawn_lane_rig(
            commands,
            cam,
            None,
            &colours_mesh,
            colours_aabb.as_ref(),
            mat,
            &mut count,
        );
    }
    for mat in lane_handles(&mut lanes.sky) {
        spawn_lane_rig(
            commands,
            cam,
            None,
            &plain_mesh,
            plain_aabb.as_ref(),
            mat,
            &mut count,
        );
    }
    // Liquid: every material on both grid layouts. An interior WMO pool bakes `MOMT.diffColor`
    // into `ATTRIBUTE_COLOR`, read behind `#ifdef VERTEX_COLORS` in `liquid.wgsl`: a separate
    // pipeline.
    for mat in lane_handles(&mut lanes.liquid) {
        spawn_lane_rig(
            commands,
            cam,
            None,
            &liquid_mesh,
            None,
            mat.clone(),
            &mut count,
        );
        spawn_lane_rig(
            commands,
            cam,
            None,
            &liquid_color_mesh,
            None,
            mat,
            &mut count,
        );
    }
    // The plain-`StandardMaterial` lanes. The fallback cube, drawn while a model streams, goes on
    // the world camera and the booths but not the tile camera, as `ui_models` has no cube. The
    // nameplate and raid-mark materials are representatives with their builders' key fields.
    if let Some(cubes) = lanes.cubes.as_ref() {
        let (cube_mesh, cube_mats) = cubes.warm_parts();
        for mat in cube_mats {
            spawn_lane_rig(
                commands,
                cam,
                None,
                &cube_mesh,
                None,
                mat.clone(),
                &mut count,
            );
            for (booth_cam, layers, _) in booths {
                spawn_lane_rig(
                    commands,
                    *booth_cam,
                    Some(layers.clone()),
                    &cube_mesh,
                    None,
                    mat.clone(),
                    &mut count,
                );
            }
            for (twin, layers) in twins {
                spawn_lane_rig(
                    commands,
                    *twin,
                    Some(layers.clone()),
                    &cube_mesh,
                    None,
                    mat.clone(),
                    &mut count,
                );
            }
        }
    }
    let plate = lanes.standard.add(StandardMaterial {
        unlit: true,
        alpha_mode: AlphaMode::Blend,
        cull_mode: None,
        depth_bias: benilla_world::sky_order::Rung::NAMEPLATE,
        ..default()
    });
    spawn_lane_rig(
        commands,
        cam,
        None,
        &plain_mesh,
        plain_aabb.as_ref(),
        plate,
        &mut count,
    );
    let mark = lanes.standard.add(StandardMaterial {
        unlit: true,
        alpha_mode: AlphaMode::Blend,
        cull_mode: None,
        ..default()
    });
    spawn_lane_rig(
        commands,
        cam,
        None,
        &plain_mesh,
        plain_aabb.as_ref(),
        mark,
        &mut count,
    );

    // The minimap interior composite's tile quad: a `Material2d` pipeline is keyed on the mesh
    // layout too, and its `Rectangle` differs from the HUD batch mesh. The composite's camera is
    // inactive outside a WMO interior, but its view key equals the player-UI camera's, so this
    // draws through that one.
    //
    // A real stand-in texture: an unresolved `#[texture]` handle returns `RetryNextUpdate`, and a
    // rig that never prepares warms nothing.
    let tile_tex = lanes.images.add(Image::default());
    commands.spawn((
        Mesh2d(meshes.add(crate::ui_pass::tile_quad_mesh())),
        MeshMaterial2d(
            lanes
                .ui_quads
                .add(crate::ui_pass::UiQuadMaterial::interior_tile(
                    tile_tex,
                    crate::minimap::INTERIOR_TILE_ALPHA_REF,
                )),
        ),
        // Visible, unlike the paced model rigs: one pipeline, drawn at a negligible scale.
        Transform::from_xyz(0.0, 0.0, 0.0).with_scale(Vec3::splat(0.001)),
        crate::ui_pass::ui_render_layers(),
        WarmRig,
    ));
    count += 1;

    count
}

/// The far twins of every transparent material in `src`, by `classify_water_side`'s own
/// predicate and builder.
fn far_twins_of(
    materials: &mut Assets<WowModelMaterial>,
    src: &[Handle<WowModelMaterial>],
) -> Vec<Handle<WowModelMaterial>> {
    benilla_world::model_render::lazy::realize_all(materials);
    let twins: Vec<WowModelMaterial> = src
        .iter()
        .filter_map(|h| materials.get(h))
        .filter(|m| matches!(m.base.alpha_mode, AlphaMode::Blend))
        .map(far_twin_of)
        .collect();
    twins.into_iter().map(|m| materials.add(m)).collect()
}

/// The far-wall twins of every material in `src` that takes one, by `far_wall`'s own predicate and
/// builder.
fn wall_twins_of(
    materials: &mut Assets<WowModelMaterial>,
    src: &[Handle<WowModelMaterial>],
) -> Vec<Handle<WowModelMaterial>> {
    benilla_world::model_render::lazy::realize_all(materials);
    let twins: Vec<WowModelMaterial> = src
        .iter()
        .filter_map(|h| materials.get(h))
        .filter(|m| benilla_world::far_wall::takes_twin(m))
        .map(benilla_world::far_wall::twin_of)
        .collect();
    twins.into_iter().map(|m| materials.add(m)).collect()
}

/// Strong handles to every material in a lane's store.
fn lane_handles<M: Material>(assets: &mut Assets<M>) -> Vec<Handle<M>> {
    let ids: Vec<AssetId<M>> = assets.iter().map(|(id, _)| id).collect();
    ids.into_iter()
        .filter_map(|id| assets.get_strong_handle(id))
        .collect()
}

/// One model-lane rig, 1 cm in front of `cam`; `layers` puts it on a booth camera's layer.
fn spawn_model_rig(
    commands: &mut Commands,
    cam: Entity,
    layers: Option<bevy::camera::visibility::RenderLayers>,
    mesh: &Handle<Mesh>,
    aabb: &Option<bevy::camera::primitives::Aabb>,
    skinned: bool,
    mat: &Handle<WowModelMaterial>,
) {
    let tag = if skinned {
        MeshTag(benilla_world::mesh_tag::rig_bits(0) | benilla_world::mesh_tag::alpha_bits(1.0))
    } else {
        MeshTag(benilla_world::mesh_tag::alpha_bits(1.0))
    };
    let mut e = commands.spawn((
        Mesh3d(mesh.clone()),
        MeshMaterial3d(mat.clone()),
        Transform::from_xyz(0.0, 0.0, -0.5).with_scale(Vec3::splat(0.01)),
        tag,
        WarmRig,
        // Hidden at spawn, so it queues no pipeline until `super::reveal_slice` reveals it.
        Visibility::Hidden,
        ChildOf(cam),
    ));
    if let Some(aabb) = aabb {
        e.insert(*aabb);
    }
    if let Some(layers) = layers {
        e.insert(layers);
    }
}

/// One sky, water or standard-lane rig: the same rig without a `MeshTag`, as in production.
fn spawn_lane_rig<M: Material>(
    commands: &mut Commands,
    cam: Entity,
    layers: Option<bevy::camera::visibility::RenderLayers>,
    mesh: &Handle<Mesh>,
    aabb: Option<&bevy::camera::primitives::Aabb>,
    mat: Handle<M>,
    count: &mut usize,
) {
    let mut e = commands.spawn((
        Mesh3d(mesh.clone()),
        MeshMaterial3d(mat),
        Transform::from_xyz(0.0, 0.0, -0.5).with_scale(Vec3::splat(0.01)),
        WarmRig,
        // Hidden at spawn, revealed a slice at a time.
        Visibility::Hidden,
        ChildOf(cam),
    ));
    if let Some(aabb) = aabb {
        e.insert(*aabb);
    }
    if let Some(layers) = layers {
        e.insert(layers);
    }
    *count += 1;
}

/// A tiny triangle with POSITION + UV_0 only, the `Stars.m2` layout. Main-world-resident, so
/// `calculate_bounds` covers it.
fn warm_pos_uv_mesh() -> Mesh {
    let mut m = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    m.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0]],
    );
    m.insert_attribute(
        Mesh::ATTRIBUTE_UV_0,
        vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]],
    );
    m.insert_indices(Indices::U32(vec![0, 1, 2]));
    m
}

/// A tiny quad in the liquid grid's layout: POSITION + NORMAL + UV_0 + UV_1, plus
/// `ATTRIBUTE_COLOR` when `body_color` is set, as `liquid_bevy_mesh` does for an interior WMO pool.
fn warm_liquid_mesh(body_color: bool) -> Mesh {
    let mut m = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    let uvs = vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
    m.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ],
    );
    m.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 1.0, 0.0]; 4]);
    m.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs.clone());
    m.insert_attribute(Mesh::ATTRIBUTE_UV_1, uvs);
    if body_color {
        // As `liquid_bevy_mesh` inserts it: one RGBA per vertex, alpha 1.
        m.insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![[1.0, 1.0, 1.0, 1.0]; 4]);
    }
    m.insert_indices(Indices::U32(vec![0, 1, 2, 0, 2, 3]));
    m
}

/// A unit quad in each attribute combination the model lane ships. Every `RenderSubmesh` field is
/// spelled out so a new field breaks this build.
fn warm_quad(colors: bool, skinned: bool, uv2: bool) -> RenderSubmesh {
    let n = 4usize;
    RenderSubmesh {
        positions: vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ],
        normals: vec![[0.0, 0.0, 1.0]; n],
        uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
        indices: vec![0, 1, 2, 0, 2, 3],
        texture: None,
        skin_slot: None,
        geoset_id: 0,
        char_slot: None,
        blend: ModelBlend::Opaque,
        wrap_x: true,
        wrap_y: true,
        two_sided: false,
        joints: if skinned { vec![[0; 4]; n] } else { Vec::new() },
        weights: if skinned {
            vec![[1.0, 0.0, 0.0, 0.0]; n]
        } else {
            Vec::new()
        },
        vertex_colors: if colors {
            vec![[1.0, 1.0, 1.0, 1.0]; n]
        } else {
            Vec::new()
        },
        interior: false,
        emissive: false,
        icon_slot: false,
        uv_rot_seq: None,
        uv_scale_seq: None,
        sidn: None,
        window: false,
        wmo_unified: None,
        wmo_sphere: None,
        additive: false,
        no_depth_write: false,
        no_depth_test: false,
        fog_policy: FogPolicy::Scene,
        env_map: false,
        billboard: None,
        welded_billboard: false,
        alpha_anim: None,
        uv_anim: None,
        uv_seq: None,
        rgb_anim: None,
        rgb_seq: None,
        wmo_batch: None,
        section: None,
        sort: None,
        // The layout is the axis: a combiner's second UV set.
        combiner: None,
        uvs2: if uv2 {
            vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]
        } else {
            Vec::new()
        },
        layer_blend: Vec::new(),
        hit_test: false,
        hit_skip: false,
        always_transparent: false,
        shadow: benilla_formats::ShadowRule::default(),
    }
}

#[cfg(test)]
mod tests {
    /// Every hand-rolled `Specialized*Pipeline` impl's type must be named in the pipe_warm
    /// module, comments included.
    #[test]
    fn every_custom_pipeline_lane_has_a_warm_contributor() {
        // Lanes whose one pipeline compiles covered by construction:
        // - UiGammaPipeline (`ui_gamma`): one variant keyed on the swapchain format, specialised
        //   on the first frame, pre-world, and the format never changes.
        // - UiPassPipeline (`ui_pass_render`): the same, one variant keyed on the UI view's
        //   format, specialised on the first frame the stock UI draws (the glue screens).
        // `FfxCombinePipeline` compiles covered the same way (first frame, pre-world, a bake's
        // fixed format; a world view's pair every frame in `prepare_textures`); this mention of
        // its name is what passes it here.
        let exempt = ["UiGammaPipeline", "UiPassPipeline"];
        let own_src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let warm_src = std::fs::read_to_string(own_src.join("pipe_warm/mod.rs")).unwrap()
            + &std::fs::read_to_string(own_src.join("pipe_warm/menagerie.rs")).unwrap();
        let mut missing = Vec::new();
        let files: Vec<_> = workspace_src_roots()
            .iter()
            .flat_map(|r| walk_rs(r))
            .collect();
        for (path, text) in files {
            for needle in [
                "impl SpecializedRenderPipeline for ",
                "impl SpecializedMeshPipeline for ",
                "impl SpecializedComputePipeline for ",
            ] {
                for (i, _) in text.match_indices(needle) {
                    let rest = &text[i + needle.len()..];
                    let ty: String = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if !exempt.contains(&ty.as_str()) && !warm_src.contains(&ty) {
                        missing.push(format!("{ty} (impl in {})", path.display()));
                    }
                }
            }
        }
        assert!(
            missing.is_empty(),
            "custom pipeline lanes with no pipe_warm contributor: {missing:?} — a lane the \
             menagerie can't see compiles its pipelines live on first draw, a render-thread \
             stall"
        );
    }

    /// The scan roots: every crate's `src` in the workspace, since most lanes live in
    /// `benilla-world`.
    fn workspace_src_roots() -> Vec<std::path::PathBuf> {
        // `crates/benilla-app` -> `crates`, then every crate's `src` under it.
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("CARGO_MANIFEST_DIR always has a parent")
            .to_path_buf();
        let mut roots: Vec<std::path::PathBuf> = std::fs::read_dir(&crates)
            .expect("the crates/ directory is always readable from a test")
            .filter_map(|e| {
                let p = e.ok()?.path().join("src");
                p.is_dir().then_some(p)
            })
            .collect();
        roots.sort();
        assert!(
            roots.len() > 1,
            "the lane scans must walk the whole workspace — a single root is the bug this \
             function exists to prevent (only {roots:?} found under {})",
            crates.display(),
        );
        roots
    }

    /// Every `.rs` file under `src`, read.
    fn walk_rs(src_root: &std::path::Path) -> Vec<(std::path::PathBuf, String)> {
        let mut out = Vec::new();
        let mut stack = vec![src_root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|e| e != "rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                out.push((path, text));
            }
        }
        out
    }

    /// Every registered 3-D, 2-D and UI material lane must be named in the pipe_warm module or
    /// exempt with a reason; `watch_pipelines` catches per-variant drift inside a lane.
    #[test]
    fn every_material_lane_has_a_warm_contributor() {
        // Lanes that never need the menagerie:
        // - TerrainMaterial / WdlMaterial: always drawn under the entry cover. Terrain has one
        //   variant, the far-wall twin, and a cell in sight draws its base first, then its twin.
        // - AddUiMaterial: glue screens only, and every pre-world frame counts as covered.
        let families: [(&str, &[&str]); 3] = [
            ("MaterialPlugin::<", &["TerrainMaterial", "WdlMaterial"]),
            ("Material2dPlugin::<", &[]),
            ("UiMaterialPlugin::<", &["AddUiMaterial"]),
        ];
        let own_src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        // Anywhere in the pipe_warm module folder.
        let warm_src = std::fs::read_to_string(own_src.join("pipe_warm/mod.rs")).unwrap()
            + &std::fs::read_to_string(own_src.join("pipe_warm/menagerie.rs")).unwrap();
        let mut missing = Vec::new();
        let files: Vec<_> = workspace_src_roots()
            .iter()
            .flat_map(|r| walk_rs(r))
            .collect();
        for (path, text) in files {
            for (needle, exempt) in families {
                for (i, _) in text.match_indices(needle) {
                    // A preceding ident char means a longer family's name, such as
                    // `UiMaterialPlugin`, which has its own row.
                    if i > 0 && (text.as_bytes()[i - 1].is_ascii_alphanumeric()) {
                        continue;
                    }
                    let rest = &text[i + needle.len()..];
                    let Some(end) = rest.find('>') else { continue };
                    // A registration may wrap (`UiMaterialPlugin::<\n    AddUiMaterial,\n>`):
                    // strip the path, any trailing turbofish comma, and surrounding whitespace.
                    let ty = rest[..end]
                        .rsplit("::")
                        .next()
                        .unwrap()
                        .trim()
                        .trim_end_matches(',');
                    if exempt.contains(&ty) || warm_src.contains(ty) {
                        continue;
                    }
                    missing.push(format!("{ty} (registered in {})", path.display()));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "material lanes with no pipe_warm contributor: {missing:?} — every registered \
             lane's pipelines compile behind the loading cover, or its first sight is a live \
             render-thread stall"
        );
    }

    /// The warm model cross holds every pipeline key the M2 producers ask for: `steady`,
    /// `steady_twins`, `entity_variants`, `off_world_variants`, `build_tile`'s relit cell-clipped
    /// twins and the depth-prime lanes.
    #[test]
    fn the_model_cross_covers_fade_twins_and_the_rig_lanes() {
        use super::{
            model_cross_material, model_variants, rig_lane_variants, zfill_combos, ModelBlend,
        };
        use benilla_assets::materials::{WowModelKey, WowModelMaterial};
        use benilla_assets::ModelSubmesh;
        use benilla_world::lighting::SharedLightBuffer;
        use benilla_world::model_render::lazy;
        use benilla_world::model_render::{
            zfill_material, EntityUvLane, M2BatchMaterials, MaterialCache, ModelMaterials, ShadeSel,
        };
        use benilla_world::{doodad_anim::UvAnimMaterials, mat_anim_table::MatAnimTable};
        use bevy::ecs::system::RunSystemOnce;
        use bevy::prelude::{AlphaMode, Assets, Handle, ResMut};
        use bevy::render::render_resource::Buffer;
        use std::collections::HashSet;

        type Key = (WowModelKey, u8);
        fn key_of(m: &WowModelMaterial) -> Key {
            let alpha = match m.base.alpha_mode {
                AlphaMode::Opaque => 0u8,
                AlphaMode::Mask(_) => 1,
                _ => 2,
            };
            (WowModelKey::from(m), alpha)
        }
        fn key_variant(m: &WowModelMaterial, rig: bool, cell: bool) -> Key {
            let mut m = m.clone();
            if rig {
                m.extension.sun_scale.x = ShadeSel::Rig.selector();
            }
            if cell {
                m.extension.anim_slots.w = 1.0;
            }
            key_of(&m)
        }
        fn fixture(
            blend: ModelBlend,
            two_sided: bool,
            emissive: bool,
            additive: bool,
            no_depth_write: bool,
            no_depth_test: bool,
        ) -> ModelSubmesh {
            let mut geometry = super::warm_quad(false, false, false);
            geometry.blend = blend;
            geometry.two_sided = two_sided;
            geometry.emissive = emissive;
            geometry.additive = additive;
            geometry.no_depth_write = no_depth_write;
            geometry.no_depth_test = no_depth_test;
            ModelSubmesh {
                geometry: std::sync::Arc::new(geometry),
                texture: None,
                texture2: None,
                skin_slot: None,
                geoset_id: 0,
                char_slot: None,
                blend,
                two_sided,
                interior: false,
                emissive,
                icon_slot: false,
                sidn: None,
                window: false,
                additive,
                env_map: false,
                no_depth_write,
                no_depth_test,
                fog_policy: benilla_formats::FogPolicy::Scene,
                billboard: None,
                alpha_anim: None,
                uv_anim: None,
                uv_seq: None,
                uv_rot_seq: None,
                uv_scale_seq: None,
                rgb_anim: None,
                rgb_seq: None,
                wmo_batch: None,
                ground_quad: None,
            }
        }

        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let light: Buffer = device
            .create_buffer(&wgpu::BufferDescriptor {
                label: Some("menagerie-cross-test"),
                size: 64,
                usage: wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
            .into();
        let mut materials = Assets::<WowModelMaterial>::default();
        let mut cache = MaterialCache::default();

        // The keys the menagerie's warm set builds.
        let variants = model_variants();
        assert_eq!(
            rig_lane_variants(),
            variants,
            "every world key has its off-world rig-lane twin"
        );
        assert_eq!(
            zfill_combos(),
            vec![(false, false), (false, true), (true, false), (true, true)],
            "the depth-prime twins cover both cutout states on both sidednesses"
        );
        let mut warm: HashSet<Key> = HashSet::new();
        for v in &variants {
            let lit = model_cross_material(v, &mut cache, &mut materials, &light, ShadeSel::Lit);
            let rig = model_cross_material(v, &mut cache, &mut materials, &light, ShadeSel::Rig);
            lazy::with_material(&materials, lit.id(), |m| {
                warm.insert(key_of(m));
            });
            lazy::with_material(&materials, rig.id(), |m| {
                warm.insert(key_of(m));
                warm.insert(key_variant(m, true, true));
            });
        }
        for (two_sided, cutout) in zfill_combos() {
            let z = zfill_material(&mut cache, &mut materials, None, two_sided, cutout, &light);
            lazy::with_material(&materials, z.id(), |m| {
                warm.insert(key_of(m));
                warm.insert(key_variant(m, true, false));
                warm.insert(key_variant(m, true, true));
            });
        }

        // Every reachable batch axis, through the real producers.
        let mut fixtures: Vec<(String, ModelSubmesh)> = Vec::new();
        for two_sided in [false, true] {
            for emissive in [false, true] {
                for blend in [
                    ModelBlend::Opaque,
                    ModelBlend::AlphaTest,
                    ModelBlend::Blend,
                    ModelBlend::Mod,
                    ModelBlend::Mod2x,
                ] {
                    if emissive && matches!(blend, ModelBlend::Mod | ModelBlend::Mod2x) {
                        continue;
                    }
                    for no_depth_write in [false, true] {
                        for no_depth_test in [false, true] {
                            for additive in [false, true] {
                                if additive && blend != ModelBlend::Blend {
                                    continue;
                                }
                                let label = format!(
                                    "{blend:?} ts={two_sided} em={emissive} add={additive} \
                                     ndw={no_depth_write} ndt={no_depth_test}"
                                );
                                fixtures.push((
                                    label,
                                    fixture(
                                        blend,
                                        two_sided,
                                        emissive,
                                        additive,
                                        no_depth_write,
                                        no_depth_test,
                                    ),
                                ));
                            }
                        }
                    }
                }
            }
        }
        let requested: Vec<(String, Handle<WowModelMaterial>)> = {
            let mut world = bevy::ecs::world::World::new();
            world.insert_resource(materials);
            world.insert_resource(ModelMaterials::default());
            world.insert_resource(SharedLightBuffer(light.clone()));
            world.insert_resource(UvAnimMaterials::default());
            world.insert_resource(MatAnimTable::default());
            let light_for_sys = light.clone();
            let handles = world
                .run_system_once(
                    move |mut mats: M2BatchMaterials,
                          mut uv: ResMut<UvAnimMaterials>,
                          mut table: ResMut<MatAnimTable>| {
                        let mut out = Vec::new();
                        for (label, sub) in &fixtures {
                            let mut lane = EntityUvLane {
                                reg: &mut uv,
                                table: &mut table,
                                instance: None,
                            };
                            let steady = mats
                                .steady(sub, None, 1)
                                .expect("the shared light buffer is resident");
                            out.push((format!("{label}: steady"), steady));
                            let (blend, zfill) = mats
                                .steady_twins(sub, None, 1)
                                .expect("the shared light buffer is resident");
                            out.push((format!("{label}: steady_twins blend"), blend));
                            if let Some(z) = zfill {
                                out.push((format!("{label}: steady_twins zfill"), z));
                            }
                            for rig in [false, true] {
                                let batch =
                                    mats.off_world_variants(sub, None, 1, &light_for_sys, rig);
                                out.push((
                                    format!("{label}: off_world rig={rig} steady"),
                                    batch.steady,
                                ));
                                out.push((
                                    format!("{label}: off_world rig={rig} blend"),
                                    batch.blend,
                                ));
                                if let Some(z) = batch.zfill {
                                    out.push((format!("{label}: off_world rig={rig} zfill"), z));
                                }
                            }
                            let v = mats
                                .entity_variants(sub, None, 1, &mut lane)
                                .expect("the shared light buffer is resident");
                            out.push((format!("{label}: entity steady"), v.steady));
                            out.push((format!("{label}: entity interior"), v.interior));
                            out.push((format!("{label}: entity interior_bake"), v.interior_bake));
                            out.push((
                                format!("{label}: entity interior_bake_blend"),
                                v.interior_bake_blend,
                            ));
                            out.push((format!("{label}: entity fade_blend"), v.fade_blend));
                            if let Some(z) = v.zfill {
                                out.push((format!("{label}: entity zfill"), z));
                            }
                        }
                        out
                    },
                )
                .expect("the producer system runs");
            materials = world
                .remove_resource::<Assets<WowModelMaterial>>()
                .expect("the material store returns");
            handles
        };

        let mut missing: Vec<String> = Vec::new();
        for (label, handle) in &requested {
            let keys = lazy::with_material(&materials, handle.id(), |m| {
                let mut keys = vec![key_of(m)];
                // `build_tile` relights its world twins to the rig lane and clips each to its pane
                // cell (`anim_slots.w`) before the material clones.
                if label.ends_with(": steady")
                    || label.ends_with(": steady_twins blend")
                    || label.ends_with(": steady_twins zfill")
                {
                    keys.push(key_variant(m, true, false));
                    keys.push(key_variant(m, true, true));
                }
                keys
            });
            let Some(keys) = keys else {
                missing.push(format!("{label}: material unreadable"));
                continue;
            };
            for key in keys {
                if !warm.contains(&key) {
                    missing.push(format!("{label}: not in the warm set"));
                }
            }
        }
        lazy::realize_all(&mut materials);
        assert!(
            missing.is_empty(),
            "producer keys the warm set does not compile: {missing:?}"
        );
    }

    /// The off-world rig lane's cell-scissor clones warm on both UV layouts.
    #[test]
    fn rig_cell_layouts_cover_both_uv_sets() {
        use super::rig_cell_layouts;
        use bevy::prelude::Handle;
        let plain = [(Handle::default(), None, false)];
        let uv2 = [(Handle::default(), None, true)];
        assert_eq!(
            rig_cell_layouts(&plain, &uv2).count(),
            2,
            "one layout from each set"
        );
    }
}
