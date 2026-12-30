//! [`WorldPlugins`]: the world engine as one plugin group, instruments left to the program. The
//! order is the client's own, so the client and `benilla-worldview` stay diffable.

use avian3d::prelude::*;
use bevy::app::PluginGroupBuilder;
use bevy::prelude::*;

use benilla_assets::materials::{TerrainMaterial, WowModelMaterial};

/// The engine in one group; nothing in it may reach for a server, a player or a UI.
pub struct WorldPlugins;

impl PluginGroup for WorldPlugins {
    fn build(self) -> PluginGroupBuilder {
        PluginGroupBuilder::start::<Self>()
            // The engine's WGSL first: every material below specializes against it, and an
            // unregistered shader fails silently.
            .add(crate::shaders::plugin)
            .add(MaterialPlugin::<TerrainMaterial>::default())
            .add(MaterialPlugin::<WowModelMaterial>::default())
            // Physics (avian3d): colliders, their BVH and the shape-casts of controller and picker.
            .add_group(PhysicsPlugins::default())
            // No contact pipeline: nothing reads a contact (the player is a shape-cast controller,
            // units carry no colliders), and trimesh pairs against terrain tiles cost whole ticks.
            // The collider BVH the shape-casts ride is `ColliderTreePlugin`'s, kept.
            .disable::<BvhBroadPhasePlugin>()
            // No dynamics either: the world has no dynamic bodies, joints or force consumers, only
            // static colliders and kinematic transports that write `Position` directly, and no
            // `TransformInterpolation` user. Re-enable when a dynamic body enters the world.
            .disable::<ForcePlugin>()
            .disable::<MassPropertyPlugin>()
            .disable::<NarrowPhasePlugin<Collider>>()
            .disable::<JointPlugin>()
            .disable::<PhysicsInterpolationPlugin>()
            // `SolverSchedulePlugin` stays: it owns the step sets every kept system orders on.
            .disable::<SolverBodyPlugin>()
            .disable::<IntegratorPlugin>()
            .disable::<SolverPlugin>()
            .disable::<CcdPlugin>()
            .disable::<IslandPlugin>()
            .disable::<IslandSleepingPlugin>()
            .disable::<avian3d::dynamics::solver::joint_graph::JointGraphPlugin<FixedJoint>>()
            .disable::<avian3d::dynamics::solver::joint_graph::JointGraphPlugin<RevoluteJoint>>()
            .disable::<avian3d::dynamics::solver::joint_graph::JointGraphPlugin<PrismaticJoint>>()
            .disable::<avian3d::dynamics::solver::joint_graph::JointGraphPlugin<DistanceJoint>>()
            .disable::<avian3d::dynamics::solver::joint_graph::JointGraphPlugin<SphericalJoint>>()
            .add(WorldFoundation)
            // The per-frame transition order (Input → Stream → Present) by which the loading
            // screen covers a teleport the frame it happens.
            .add(crate::schedule::SchedulePlugin)
            // Mouseover picking and object identity.
            .add(crate::interact::InteractPlugin)
            // M2 billboard cards (glow halos, chains), faced to the camera each frame.
            .add(crate::billboard::BillboardPlugin)
            // Fading world-static cards wait as records until the camera nears them.
            .add(crate::card_store::plugin)
            // The ground-fx decal lane, which orders itself on the billboard place set.
            .add(crate::ground_fx::plugin)
            .add(crate::frame_pace::plugin)
            // The skin palette: every rig's joint matrices, skinned in `wow_model.wgsl` in place of
            // Bevy's `SkinnedMesh`.
            .add(crate::rig_palette::plugin)
            // The rig machinery the palette reads: pose evaluation, composition and the global
            // sequences; the game decides which clip plays.
            .add(crate::rig_anim::plugin)
            // The per-instance body tint (a state kit's CharProc-1 colour), on the palette's slot.
            .add(crate::instance_tint::plugin)
            // The mat-anim table: each frame's UV and tint samples, so no material is mutated.
            .add(crate::mat_anim_table::plugin)
            // The M2 render lane: render alpha, water far-side twins and depth-prime twins.
            .add(crate::model_fade::plugin)
            .add(crate::model_render::plugin)
            .add(crate::zfill::plugin)
            // The straddle split, beside the two lanes it composes with.
            .add(crate::straddle::plugin)
            // The far-clip wall's opaque twins, swapped in at extract.
            .add(crate::far_wall::plugin)
            // Within-map art residency: the dedup caches expire by distance.
            .add(crate::art_scope::ArtScopePlugin)
            // Opens the patch chain (`AssetSet::Open`), which every other startup runs after.
            .add(crate::assets::AssetPlugin)
            // Map.dbc and the current map, keyed off by the streamers, loading screen and lighting.
            .add(crate::world_map::WorldMapPlugin)
            .add(crate::lighting::LightingPlugin)
            // The exterior shadow maps (`extShadowQuality` 1 to 5) on one directional light.
            .add(crate::ext_shadow::plugin)
            // Sky dome: the Light.dbc gradient backdrop (camera-centred), driven by the lighting.
            .add(crate::sky::SkyPlugin)
            // The WMO skybox, after `SkyPlugin`, whose dome it stands down.
            .add(crate::skybox::SkyboxPlugin)
            // Clouds: the reference's procedural field, glare occlusion and the visible layer.
            .add(crate::clouds::CloudsPlugin)
            // Weather (`SMSG_WEATHER`): the storm light blend and precipitation.
            .add(crate::weather::WeatherPlugin)
            // The sun disc and glow halo (the sky render).
            .add(crate::sun::SunPlugin)
            // The interior classifier: M2 entities in a WMO room lit off its baked floor colour.
            .add(crate::interior::InteriorPlugin)
            .add(crate::entity_shade::EntityShadePlugin)
            // The view distances and the map's far clip.
            .add(crate::view::ViewPlugin)
            // The world camera's lens and pose, set before the viewer authorities below read them.
            .add(crate::camera_step::plugin)
            // The WMO portal PVS: groups reachable from the camera's, applied by `model_render`.
            .add(crate::wmo_portal::WmoPortalPlugin)
            // From inside a building, the exterior draws only through the flood's portal windows.
            // What each view draws, filled from the culls' answers in place of Bevy's passes.
            .add(crate::scene_draw::plugin)
            .add(crate::portal_paint::plugin)
            // Doodad animation: placed M2s loop their first and global sequences while drawn.
            .add(crate::doodad_anim::DoodadAnimPlugin)
            // Ground clutter: the catalog and per-chunk build; the active streamer scatters.
            .add(crate::clutter::ClutterPlugin)
            // Distant low-detail terrain (WDL): the fogged horizon hills beyond the streamed tiles.
            .add(crate::wdl::WdlPlugin)
            // Liquid: animated lake/river/ocean water surfaces (MCLQ), spawned with their tile.
            .add(crate::liquid::LiquidPlugin)
            .add(crate::particles::ParticlePlugin)
            // Water foam decals (the water ripple): wake, ring and step-in splash.
            .add(crate::water_fx::WaterFxPlugin)
            .add(crate::ffx_glow::FfxGlowPlugin)
            .add(crate::ribbons::RibbonPlugin)
            // Stuck-modifier reconciliation: macOS system shortcuts (⇧⌘5) swallow modifier
            // releases without a focus loss, wedging every bare-key binding.
            .add(crate::modkeys::ModKeysPlugin)
            // Off macOS: a named key the keyboard layout moved (`caps:escape`) acts as that key.
            .add(crate::layout_keys::LayoutKeysPlugin)
            // Terrain streaming (`AdtTile` through the `AssetServer`): tiles with their doodads,
            // WMOs, liquid and clutter.
            .add(crate::terrain_stream::TerrainPlugin)
    }
}

/// Any of Bevy's own lights.
type BevyLight = Or<(With<DirectionalLight>, With<PointLight>, With<SpotLight>)>;

/// Whether any Bevy light exists, the gate on the casters' fill.
fn bevy_light_exists(lights: Query<(), BevyLight>) -> bool {
    !lights.is_empty()
}

/// The engine's bare settings, after `PhysicsPlugins`: [`SubstepCount`] overwrites its default.
struct WorldFoundation;

impl Plugin for WorldFoundation {
    fn build(&self, app: &mut App) {
        // Clock-only animation: `boot::tuned_default_plugins` disables `AnimationPlugin` so
        // `animate_targets`, `thread_animation_graphs` and `trigger_untargeted_animation_events`
        // never run (`rig_anim::pose::evaluate_rig_poses` poses every M2 rig directly).
        if app.world().contains_resource::<AssetServer>() {
            app.init_asset::<bevy::animation::AnimationClip>()
                .init_asset::<bevy::animation::graph::AnimationGraph>()
                .init_asset_loader::<bevy::animation::graph::AnimationGraphAssetLoader>();
        } else {
            app.init_asset::<bevy::animation::AnimationClip>()
                .init_asset::<bevy::animation::graph::AnimationGraph>();
        }
        app.init_resource::<bevy::animation::graph::ThreadedAnimationGraphs>()
            .add_systems(
                PostUpdate,
                (
                    bevy::animation::transition::advance_transitions,
                    bevy::animation::advance_animations,
                    bevy::animation::transition::expire_completed_transitions,
                )
                    .chain()
                    .in_set(bevy::app::AnimationSystems)
                    .before(bevy::transform::TransformSystems::Propagate),
            );
        // The casters' fill serves the shadow maps, and the world spawns no Bevy light (its
        // lights are `WorldPointLight`s on the reference's model). With none, there is nothing
        // to fill, so it waits for a light.
        app.configure_sets(
            PostUpdate,
            bevy::light::SimulationLightSystems::CheckLightVisibility.run_if(bevy_light_exists),
        );
        // One solver substep, not avian's 6: with no dynamic bodies, kinematic motion is exact at
        // any count. Revisit when a dynamic body enters the world.
        app.insert_resource(SubstepCount(1))
            // WoW's 19.29 yd/s² gravity for avian's 9.81; a feel knob, not a fidelity target.
            .insert_resource(Gravity(Vec3::NEG_Y * 19.291_105))
            // The view distance (`farclip`), one source for the far wall and the per-object cull.
            .init_resource::<crate::view::ViewDistance>()
            .init_resource::<crate::terrain_stream::TerrainOptions>()
            // `gxMultisample`, committed to the world camera at each `RestartGx`.
            .init_resource::<crate::view::MsaaSetting>()
            .init_resource::<crate::view::MsaaFormats>()
            // The texture policy (`textureFilteringMode`, `baseMip`), published at the CVar load
            // and re-applied to the uploaded world textures on each change.
            .init_resource::<benilla_assets::TexFilterSetting>()
            .add_plugins(benilla_assets::TexPolicyPlugin)
            // Its clamp to what this GPU accepts, in `finish()`, between the adapter and `Startup`.
            .add_plugins(crate::view::MsaaSupportPlugin)
            // The viewer's body, empty in a program with no avatar.
            .init_resource::<crate::view::Viewer>()
            // The dev state, whose defaults are the player's; the debug panel only edits it.
            .init_resource::<crate::dev_state::DebugState>()
            // The collider-set stamp cached collision answers are dated by; a removal is stamped in
            // `First`, before any consumer.
            .init_resource::<crate::collision::ColliderEpoch>()
            .init_resource::<crate::collision::MoverTraceExclusions>()
            .add_systems(First, crate::collision::track_collider_removals);
        // No pre-step transform propagation: a body's place is the one its own step or the scene's
        // animate wrote; an opening door's hull reaches physics a frame late. No write-back: no
        // body here is simulated, so a `Transform` has the one writer that moves it.
        //
        // avian's transform-to-position sync walks every collider each step; ours walks the moved
        // ones (`collision::sync_moved_positions`).
        app.insert_resource(avian3d::physics_transform::PhysicsTransformConfig {
            propagate_before_physics: false,
            transform_to_position: false,
            position_to_transform: false,
            ..Default::default()
        });
        crate::collision::add_moved_position_sync(app, FixedPostUpdate);
        crate::collision::use_change_aware_child_sync(app);
        crate::collision::use_change_aware_aabb_refit(app);
        // No dynamics, so no collider mass: the update re-walks each attached trimesh's triangles.
        crate::collision::drop_collider_mass_update(app, FixedPostUpdate);
        // `WOW_PHYS_HZ=<hz>`: the fixed loop's rate, a measurement lever and never a setting (at
        // 8 Hz streamed colliders reach the spatial trees up to 125 ms late).
        if let Some(hz) = std::env::var("WOW_PHYS_HZ")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
        {
            app.insert_resource(bevy::time::Time::<bevy::time::Fixed>::from_hz(hz));
        }
        // The retained static-world pass; `WOW_STATIC_GX=0` opts out, registering nothing.
        app.add_plugins(crate::static_gx::StaticGxPlugin);
        // `WOW_UPLOAD_BUDGET=<MB>`: cap the per-frame GPU upload of meshes and images (bevy's
        // `RenderAssetBytesPerFrame`, unlimited by default), a measurement lever.
        if let Some(mb) = std::env::var("WOW_UPLOAD_BUDGET")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
        {
            app.insert_resource(bevy::render::render_asset::RenderAssetBytesPerFrame::new(
                mb * 1024 * 1024,
            ));
        }
        // Direct draws on every camera: Bevy's indirect lane is a per-draw encode loop on Metal
        // (no MULTI_DRAW_INDIRECT) plus GPU preprocessing; `WOW_INDIRECT=1` restores it. A
        // required component, as `NoIndirectDrawing` must ride a camera's spawn: the work-item
        // buffers latch the first time a view is seen, and a later insert panics in wgpu.
        if std::env::var_os("WOW_INDIRECT").is_none() {
            app.register_required_components::<bevy::camera::Camera, bevy::render::view::NoIndirectDrawing>();
        }
    }

    fn finish(&self, app: &mut App) {
        crate::scene_draw::drop_prepass_and_oit(app);
        crate::scene_draw::drop_bevy_passes(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::pbr::{
        prepare_prepass_view_bind_group, prepare_previous_view_uniforms,
        queue_prepass_material_meshes, specialize_prepass_material_meshes,
    };
    use bevy::render::{Render, RenderApp};

    /// The shadow maps draw with the prepass's commands, which bind what
    /// `prepare_prepass_view_bind_group` builds: with it removed, the first creature that casts a
    /// shadow (`extShadowQuality` 1 to 5) panics the renderer. The rest of the prepass goes.
    #[test]
    fn the_shadow_maps_keep_their_view_bind_group() {
        let mut render_app = SubApp::new();
        render_app.add_systems(
            Render,
            (
                prepare_prepass_view_bind_group,
                prepare_previous_view_uniforms,
                specialize_prepass_material_meshes,
                queue_prepass_material_meshes,
            ),
        );
        let mut app = App::new();
        app.insert_sub_app(RenderApp, render_app);

        WorldFoundation.finish(&mut app);

        app.sub_app_mut(RenderApp)
            .edit_schedule(Render, |schedule| {
                let graph = schedule.graph_mut();
                let kept = graph.remove_unbuilt_systems_in_set(prepare_prepass_view_bind_group);
                assert_eq!(kept, 1, "the shadow maps' bind group is no longer prepared");
                let prepass = graph.remove_unbuilt_systems_in_set(prepare_previous_view_uniforms)
                    + graph.remove_unbuilt_systems_in_set(specialize_prepass_material_meshes)
                    + graph.remove_unbuilt_systems_in_set(queue_prepass_material_meshes);
                assert_eq!(prepass, 0, "the unused prepass still runs");
            });
    }
}
