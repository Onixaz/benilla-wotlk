//! benilla-world: the world renderer, with no game attached. It puts things into a world and
//! answers questions about it, and knows nothing of a session, the wire, an avatar or a UI. The
//! dependency edge holds that line: this crate does not depend on `benilla-app`, and
//! `benilla-worldview` links only this crate. Above it are `benilla-app` and the two binaries;
//! below it, `benilla-assets` and `benilla-formats`.

/// Re-exported so a shim binary needs no `bevy` dependency of its own.
pub use bevy::app::AppExit;

/// Test fixtures shared with dependent crates: ordinary public code, since `#[cfg(test)]` code is
/// not compiled for a downstream crate.
pub mod testing {
    use benilla_formats::{
        EmitParams, EmitTiming, LifeTrack, OverLife, ParamsNow, ParticleBlend, ParticleEmitterDef,
        ParticleShape,
    };

    /// The sampled parameters of [`particle_def`], constant so a sim test is deterministic.
    pub fn particle_params_now() -> ParamsNow {
        ParamsNow {
            emission_speed: 1.0,
            speed_variation: 0.0,
            vertical_range: 0.5,
            horizontal_range: std::f32::consts::PI,
            gravity: 0.0,
            lifespan: 1.0,
            area_length: 2.0,
            area_width: 4.0,
            z_source: 0.0,
        }
    }

    /// A minimal emitter def for kernel tests; only the fields the emit kernel reads matter.
    pub fn particle_def(shape: ParticleShape) -> ParticleEmitterDef {
        ParticleEmitterDef {
            color_index: 0,
            priority_plane: 0,
            // Head quads (file flag 0x20000).
            flags: 0x20000,
            position: [1.0, 2.0, 3.0],
            bone: 0,
            shape,
            blend: ParticleBlend::Add,
            lit: false,
            texture: None,
            tile_rows: 1,
            tile_cols: 1,
            timing: EmitTiming::constant(10.0),
            params: EmitParams::constant(particle_params_now()),
            lifespan_vary: 0.0,
            rate_vary: 0.0,
            scale_vary: [0.0; 2],
            drag: 0.0,
            tail_time: 0.0,
            spline: None,
            geometry_model: None,
            recursion_model: None,
            angular_velocity_min: [0.0; 3],
            angular_velocity_max: [0.0; 3],
            inherit_scale: 0.0,
            follow_speed1: 0.0,
            follow_scale1: 0.0,
            follow_speed2: 0.0,
            follow_scale2: 0.0,
            twinkle_speed: 0.0,
            twinkle_percent: 1.0,
            twinkle_min: 1.0,
            twinkle_max: 1.0,
            base_spin: 0.0,
            base_spin_vary: 0.0,
            spin: 0.0,
            spin_vary: 0.0,
            over_life: OverLife {
                color: LifeTrack::constant([255.0; 3]),
                alpha: LifeTrack::constant(1.0),
                scale: LifeTrack::constant([1.0; 2]),
                head_cell: LifeTrack::default(),
                tail_cell: LifeTrack::default(),
            },
        }
    }

    /// The plain planar def most emitter tests want.
    pub fn plain_particle_def() -> ParticleEmitterDef {
        particle_def(ParticleShape::Plane)
    }

    /// A steady white trail: 20 edges a second that live one second, 0.1 yd to each side.
    pub fn plain_ribbon_def() -> benilla_formats::RibbonEmitterDef {
        use benilla_formats::RibbonTrack;
        benilla_formats::RibbonEmitterDef {
            bone: 0,
            priority_plane: 0,
            position: [0.0; 3],
            texture: None,
            blend: benilla_formats::ParticleBlend::Add,
            blend_mode: None,
            fogged: true,
            color: RibbonTrack::constant([1.0; 3]),
            alpha: RibbonTrack::constant(1.0),
            height_above: RibbonTrack::constant(0.1),
            height_below: RibbonTrack::constant(0.1),
            edges_per_second: 20.0,
            edge_lifetime: 1.0,
            gravity: 0.0,
            tile_rows: 1,
            tile_cols: 1,
            tex_slot: RibbonTrack::constant(0.0),
            visible: None,
        }
    }

    /// A bind-pose [`crate::rig_anim::RigPose`] with one root-parented joint per entry, for tests
    /// that resolve anchors (they spawn on demand through `RigPose::anchor_for`).
    pub fn test_rig_pose(
        root: bevy::ecs::entity::Entity,
        joints: &[bevy::math::Vec3],
    ) -> crate::rig_anim::RigPose {
        let skeleton = benilla_assets::ModelSkeleton {
            joints: joints
                .iter()
                .map(|&t| benilla_assets::ModelJoint {
                    parent: -1,
                    local_translation: t,
                    billboard: None,
                    parent_arm: None,
                })
                .collect(),
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        };
        crate::rig_anim::RigPose::new(root, &skeleton)
    }
}

pub mod art_scope;
pub mod assets;
pub mod bgwin;
pub mod billboard;
pub mod boot;
pub mod build_id;
pub mod camera_step;
pub mod card_store;
pub mod clouds;
pub mod clutter;
pub mod collision;
pub mod decal;
pub mod dev_state;
pub mod doodad_anim;
pub mod entity_shade;
pub mod ext_shadow;
pub mod exterior_cull;
pub mod fanout;
pub mod far_wall;
pub mod ffx_glow;
pub mod final_pass;
mod frame_marks;
pub mod frame_pace;
pub mod ground_fx;
pub mod held_state;
pub mod inline_view;
pub mod instance_tint;
#[cfg(feature = "dev")]
pub mod instruments;
pub mod interact;
pub mod interior;
pub mod layout_keys;
pub mod lighting;
pub mod liquid;
pub mod log_ring;

/// macOS `Cmd+Q`, re-pointed at the window close so the shutdown systems run.
pub mod mac_quit;
pub mod mat_anim_table;
pub mod mesh_tag;
pub mod model_fade;
pub mod model_forms;
pub mod model_render;
pub mod modkeys;
pub mod occlusion;
pub mod particles;
mod portal_paint;
pub mod ribbons;
pub mod ride_frame;
pub mod rig_anim;
pub mod rig_palette;
pub mod rig_rider;
pub mod scene_doodads;
pub mod scene_draw;
pub mod scene_list;
pub mod schedule;
mod shaders;
pub mod sky;
pub mod sky_order;
pub mod skybox;
pub mod static_gx;
pub mod static_merge;
pub mod straddle;
pub mod sun;
pub mod surface;
pub mod terrain_stream;
pub mod thread_qos;
pub mod view;
pub mod vis_chain;
pub mod water_fx;
pub mod wdl;
pub mod weather;
pub mod wmo_portal;
pub mod world_census;
pub mod world_map;
pub mod world_plugins;
pub mod world_point;
pub mod world_unit;
pub mod worldview;
pub mod zfill;
