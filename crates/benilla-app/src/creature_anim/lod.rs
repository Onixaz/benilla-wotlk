//! The animation-LOD gate: a rig off the frustum, or in a room the portal PVS does not reach, parks
//! its pose evaluation ([`AnimParked`]) while its clocks run on; every [`RigPose`] is covered,
//! GameObject rigs included. A rig within 33.3 yd of the camera never parks, as the reference sets
//! its model animating (`0x793450`). A parked rig wakes to the pose its absolute clock dictates (samples
//! the world clock). The park does not decide the keys: the reference fires a model's keys while
//! its scene sets it animating, by the culls' sphere tests or within 33.3 yd of the camera
//! (`0x793450`), so a unit's follow [`super::events`]' scene test and a GameObject's
//! [`crate::scene_keys`]. Unlike the doodad gate
//! ([`benilla_world::doodad_anim`]) this never stops the [`AnimationPlayer`], whose clock the
//! driver and the event scan still use.
//!
//! The room leg parks a rig whose WMO room ([`UnitWmoRoom`]) and every room one portal hop away
//! are outside the PVS: a body pokes out of its room only through a portal. The PVS is built in
//! `Update`, before this gate, so a reveal wakes the same frame; every lookup seam fails open.

use bevy::camera::primitives::{Frustum, Sphere as CullSphere};
use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;

use benilla_assets::WmoModel;

use crate::entities::mount::MountBody;
use crate::net::Embodied;
use crate::target::SelectionRadius;
use benilla_world::view::WorldCamera;
use benilla_world::wmo_portal::{room_pvs_visible, UnitWmoRoom, WmoPortalInstance};

use benilla_world::model_fade::ParentModel;
use benilla_world::rig_anim::{AnimParked, RigPose};
use benilla_world::scene_list::{self, DetachedModel, Placed, SceneAnimLinked, SceneBounds};

use crate::portrait::StageRig;

/// Time out of view before a rig parks, so a camera swing does not churn; waking is instant.
const PARK_AFTER_SECS: f32 = 0.5;

/// The frustum sphere, `SelectionRadius × root scale × RADIUS_SCALE + RADIUS_PAD`, keeps any rig
/// with a pixel on screen inside, past swings, attachments and the one-frame-old frustum; a
/// model-less unit takes [`FALLBACK_RADIUS`]. Too large only keeps more rigs live.
const RADIUS_SCALE: f32 = 2.0;
const RADIUS_PAD: f32 = 4.0;
const FALLBACK_RADIUS: f32 = 6.0;

/// Park or wake each rig by its padded frustum sphere and its room, before [`bevy::app::AnimationSystems`] so
/// a wake samples the same frame. The body we drive and its mount never park: the camera rides its
/// attachment 17 and it animates faded out in first person. `WOW_NO_ANIM_LOD=1` never parks and
/// `WOW_NO_ROOM_LOD=1` drops the room leg.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn gate_rig_animation(
    time: Res<Time>,
    cam: Query<(&Frustum, Option<&GlobalTransform>), With<WorldCamera>>,
    rigs: Query<
        (
            Entity,
            &GlobalTransform,
            Option<&SelectionRadius>,
            Has<AnimParked>,
            Has<Embodied>,
            Option<&MountBody>,
            Option<&UnitWmoRoom>,
            Option<&SceneBounds>,
            Option<&SceneAnimLinked>,
        ),
        // Every rig, driver or not: a GameObject rig's looping player is its whole animation.
        // Doodads and booth stages are left out: their own gates own their `AnimParked`, and two
        // writers to one marker would fight (a booth stage is outside every world frustum).
        (
            With<RigPose>,
            Without<benilla_world::doodad_anim::DoodadAnimHost>,
            Without<StageRig>,
            // Attached children are the scene gate's: its park follows the parent's animate
            // membership and attachment record byte, so two writers never fight.
            Or<(Without<ParentModel>, With<DetachedModel>)>,
        ),
    >,
    self_hosts: Query<Has<Embodied>>,
    instances: Query<&WmoPortalInstance>,
    wmos: Res<Assets<WmoModel>>,
    mut out_since: Local<EntityHashMap<f32>>,
    mut disabled: Local<Option<bool>>,
    mut park_all: Local<Option<bool>>,
    mut no_room: Local<Option<bool>>,
    mut commands: Commands,
) {
    let disabled = *disabled.get_or_insert_with(|| std::env::var_os("WOW_NO_ANIM_LOD").is_some());
    // `WOW_ANIM_PARK_ALL` parks every rig, visible ones too: the pose lane's cost floor, as
    // `WOW_NO_ANIM_LOD` is its ceiling. A measuring lever only.
    let park_all = *park_all.get_or_insert_with(|| std::env::var_os("WOW_ANIM_PARK_ALL").is_some());
    let no_room = *no_room.get_or_insert_with(|| std::env::var_os("WOW_NO_ROOM_LOD").is_some());
    // The `[rig-gate]` counters (`WOW_RIG_COST`): `room_out` counts the rigs the frustum keeps and
    // the PVS rejects, even under `WOW_NO_ROOM_LOD`.
    let cost_on = benilla_world::rig_palette::rig_cost_enabled();
    let (mut n_rigs, mut n_parked, mut room_out) = (0u32, 0u32, 0u32);
    let Ok((frustum, eye)) = cam.single() else {
        return;
    };
    let eye = eye.map(GlobalTransform::translation);
    let now = time.elapsed_secs();
    for (entity, tf, radius, parked, is_self, mount, room, bounds, link) in &rigs {
        // A model within 33.3 yd of the camera is set animating whatever the culls say
        // (`0x793450`, `0x793510`), so its rig never parks.
        let near =
            eye.is_some_and(|eye| scene_list::within_reach(eye, Placed::of(bounds, tf).centre));
        let exempt = disabled
            || near
            || is_self
            || mount.is_some_and(|m| self_hosts.get(m.host).unwrap_or(false));
        // The cull's per-model animate verdict (`0x823f10` from `0x793060`, `0x793270`,
        // `0x793450`) is the LOD choice: a model no cull sets animating is parked.
        let visible = exempt
            || !park_all
                && match link {
                    Some(link) => link.0,
                    None => {
                        let scale = tf.to_scale_rotation_translation().0.max_element();
                        let r = radius
                            .map_or(FALLBACK_RADIUS, |r| r.0 * scale * RADIUS_SCALE + RADIUS_PAD);
                        let sphere_in = frustum.intersects_sphere(
                            &CullSphere {
                                center: tf.translation().into(),
                                radius: r,
                            },
                            false,
                        );
                        // The room leg: only a rig the frustum leg kept can be room-parked.
                        let room_in = !sphere_in || (no_room && !cost_on) || {
                            let ok = room_pvs_visible(room, &instances, &wmos);
                            if !ok {
                                room_out += 1;
                            }
                            ok || no_room
                        };
                        sphere_in && room_in
                    }
                };
        if cost_on {
            n_rigs += 1;
            n_parked += u32::from(parked);
        }
        if visible {
            out_since.remove(&entity);
            if parked {
                commands.entity(entity).remove::<AnimParked>();
            }
        } else if !parked {
            let since = *out_since.entry(entity).or_insert(now);
            if now - since >= PARK_AFTER_SECS {
                out_since.remove(&entity);
                commands.entity(entity).insert(AnimParked);
            }
        }
    }
    if cost_on {
        eprintln!("[rig-gate] rigs={n_rigs} parked={n_parked} room_out={room_out}");
    }
    // Drop entries for rigs that despawned (or lost their model) before parking.
    out_since.retain(|e, _| rigs.contains(*e));
}

/// Register [`gate_rig_animation`] before the frame's pose evaluation.
pub(super) fn plugin(app: &mut App) {
    // The cull's per-model verdict (`0x823f10` at `0x793551`) chooses the animation LOD, ahead of
    // the units' pre-animate (`0x71fa90` at `0x73dadc`) and the time advance.
    app.add_systems(
        PostUpdate,
        gate_rig_animation
            .in_set(benilla_world::schedule::WorldWork::Scene)
            .after(crate::scene_keys::cull_scene_anim_list)
            .before(crate::creature_anim::UnitPreAnimate)
            .before(bevy::app::AnimationSystems),
    );
}

#[cfg(test)]
mod tests {
    use bevy::animation::animation_curves::{AnimatableCurve, AnimatableKeyframeCurve};
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::{animated_field, AnimationClip};

    use benilla_assets::{
        bone_target_id, AnimClip, ModelAnimations, PoseBone, PoseClip, PoseSource, PoseTrack,
        WmoGroupNav, WmoPortalRef,
    };
    use benilla_world::wmo_portal::WmoRoom;

    use super::super::{events::fire_anim_events, AnimDriver, AnimSoundEvent};
    use super::*;

    /// The test clip's loop length in seconds, short so real frames wrap it several times.
    const DUR: f32 = 0.4;

    /// A one-joint rig looping bone 0 from the origin to `+X` over [`DUR`], with a `$TST` key
    /// mid-loop. Returns `(root, joint)`.
    fn spawn_rig(app: &mut App, at: Vec3) -> (Entity, Entity) {
        let mut pose = PoseSource {
            bone_masks: vec![0],
            ..Default::default()
        };
        let mut pose_clip = PoseClip::default();
        pose_clip.push(PoseBone {
            bone: 0,
            translation: PoseTrack::new(&[(0.0, Vec3::ZERO), (DUR, Vec3::X)]),
            rotation: PoseTrack::default(),
            scale: PoseTrack::default(),
        });
        pose.clips.push(pose_clip);
        let mut clip = AnimationClip::default();
        clip.add_curve_to_target(
            bone_target_id(0),
            AnimatableCurve::new(
                animated_field!(Transform::translation),
                AnimatableKeyframeCurve::new([(0.0, Vec3::ZERO), (DUR, Vec3::X)])
                    .expect("two keyframes build"),
            ),
        );
        let clip_handle = app
            .world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(clip);
        let (graph, node) = AnimationGraph::from_clip(clip_handle);
        pose.set_node(node, 0, 0);
        let graph_handle = app
            .world_mut()
            .resource_mut::<Assets<AnimationGraph>>()
            .add(graph);

        let mut player = AnimationPlayer::default();
        player.play(node).repeat();
        let anims = ModelAnimations {
            graph: graph_handle.clone(),
            clips: vec![AnimClip {
                anim_id: 0,
                seq_index: 0,
                node,
                looping: true,
                duration: DUR,
                move_speed: 0.0,
                blend_time: 0.0,
                bounds_center: Vec3::ZERO,
                bounds_radius: 0.0,
                bounds_min: Vec3::ZERO,
                bounds_max: Vec3::ZERO,
                events: vec![benilla_assets::ClipEvent {
                    time: DUR * 0.5,
                    ident: *b"$TST",
                    data: 0,
                    bone: 0,
                    offset: Vec3::ZERO,
                    point: Vec3::ZERO,
                }]
                .into(),
                arm_nodes: None,
                upper_node: None,
                frequency: 0,
                replay: (0, 0),
                poses_bones: true,
            }],
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: std::sync::Arc::new(pose),
        };
        // The gait slot points at the clip, so the event scanner finds its timeline.
        let driver = AnimDriver {
            gait: Some(0),
            ..Default::default()
        };
        let root = app
            .world_mut()
            .spawn((
                Transform::from_translation(at),
                GlobalTransform::from_translation(at),
                player,
                AnimationGraphHandle(graph_handle),
                anims,
                driver,
            ))
            .id();
        // The evaluator's pose buffer; no joint entities.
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
        app.world_mut()
            .entity_mut(root)
            .insert(benilla_world::rig_anim::RigPose::new(root, &skeleton));
        (root, root)
    }

    /// A camera at the origin looking down −Z (view = identity): rigs at −Z are in frame, rigs
    /// at +Z are behind it.
    fn spawn_camera(app: &mut App) {
        let clip_from_world = Mat4::perspective_rh(1.2, 1.0, 0.1, 1000.0);
        app.world_mut()
            .spawn((WorldCamera, Frustum::from_clip_from_world(&clip_from_world)));
    }

    /// [`spawn_camera`] placed in the world, so the key scan runs the scene's culls.
    fn spawn_placed_camera(app: &mut App) {
        let clip_from_world = Mat4::perspective_rh(1.2, 1.0, 0.1, 1000.0);
        app.world_mut().spawn((
            WorldCamera,
            GlobalTransform::IDENTITY,
            Frustum::from_clip_from_world(&clip_from_world),
            bevy::camera::Projection::Perspective(bevy::camera::PerspectiveProjection {
                fov: 1.2,
                aspect_ratio: 1.0,
                near: 0.1,
                far: 1000.0,
                ..default()
            }),
        ));
    }

    /// The gate and the pose evaluation, with no key scan.
    fn bare_app() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::animation::AnimationPlugin,
        ));
        app.init_asset::<WmoModel>();
        app.init_resource::<benilla_world::view::ViewDistance>();
        app.add_message::<AnimSoundEvent>();
        // The live order: the gate, the pose evaluation, then the event scan.
        app.add_systems(
            PostUpdate,
            gate_rig_animation.before(bevy::app::AnimationSystems),
        );
        benilla_world::rig_anim::plugin(&mut app);
        app
    }

    fn app() -> App {
        let mut app = bare_app();
        app.add_systems(
            PostUpdate,
            fire_anim_events.after(bevy::app::AnimationSystems),
        );
        app
    }

    /// [`app`] with the scene walk's key scan (`crate::scene_keys`) in place of the harness's.
    fn scene_app() -> App {
        let mut app = bare_app();
        app.init_resource::<crate::scene_keys::AnimateList>();
        app.init_resource::<benilla_world::occlusion::OcclusionQueries>();
        app.init_resource::<benilla_world::wmo_portal::SortPortalView>();
        app.add_systems(
            PostUpdate,
            crate::scene_keys::cull_scene_anim_list
                .before(bevy::app::AnimationSystems)
                .before(crate::scene_keys::fire_scene_anim_keys),
        );
        app.add_systems(
            PostUpdate,
            crate::scene_keys::fire_scene_anim_keys.after(bevy::app::AnimationSystems),
        );
        app
    }

    /// Step about `secs` of wall-clock time across `steps` updates.
    fn advance(app: &mut App, secs: f32, steps: u32) {
        for _ in 0..steps {
            std::thread::sleep(std::time::Duration::from_secs_f32(secs / steps as f32));
            app.update();
        }
    }

    fn seek(app: &App, rig: Entity) -> f32 {
        let player = app.world().entity(rig).get::<AnimationPlayer>().unwrap();
        let (_, active) = player.playing_animations().next().expect("clip armed");
        active.seek_time()
    }

    fn bone(app: &App, rig: Entity) -> Vec3 {
        app.world()
            .entity(rig)
            .get::<benilla_world::rig_anim::RigPose>()
            .unwrap()
            .locals[0]
            .translation
    }

    /// An off-frustum rig parks with its bone frozen, its clock running and its keys silent, as
    /// pass 2 never ticks an unflagged model; woken, it matches a never-parked twin.
    #[test]
    fn parked_rig_keeps_its_clock_falls_silent_and_wakes_to_the_absolute_pose() {
        let mut app = app();
        spawn_camera(&mut app);
        // `behind` starts off-frustum (+Z, behind the camera); `twin` stays in frame at −Z.
        let (behind, behind_joint) = spawn_rig(&mut app, Vec3::Z * 50.0);
        let (twin, twin_joint) = spawn_rig(&mut app, -Vec3::Z * 20.0);
        app.update();

        // Past the hysteresis window: parked.
        advance(&mut app, PARK_AFTER_SECS + 0.2, 4);
        assert!(
            app.world().entity(behind).contains::<AnimParked>(),
            "off-frustum past the hysteresis window ⇒ parked"
        );
        assert!(
            !app.world().entity(twin).contains::<AnimParked>(),
            "the in-frame twin stays live"
        );
        // While parked the bone holds, the clock runs and the event track is not scanned.
        let frozen = bone(&app, behind_joint);
        let seek_at_park = seek(&app, behind);
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        let (mut fired_parked, mut fired_twin) = (0usize, 0usize);
        for _ in 0..6 {
            // More than one loop in total, so the key is crossed whatever the phase.
            std::thread::sleep(std::time::Duration::from_secs_f32(DUR * 0.3));
            app.update();
            let messages = app.world().resource::<Messages<AnimSoundEvent>>();
            for ev in cursor.read(messages).filter(|ev| &ev.ident == b"$TST") {
                fired_parked += usize::from(ev.entity == behind);
                fired_twin += usize::from(ev.entity == twin);
            }
        }
        assert_eq!(
            fired_parked, 0,
            "an unflagged parked rig's event keyframes are not scanned"
        );
        assert!(fired_twin > 0, "the live twin keeps firing — the control");
        assert_eq!(
            frozen,
            bone(&app, behind_joint),
            "a parked bone's Transform never changes"
        );
        assert_ne!(
            seek_at_park,
            seek(&app, behind),
            "the parked rig's seek clock keeps advancing"
        );

        // Wake in front of the camera: the same frame, seek and bone equal the twin's (both
        // players were armed the same frame and tick the same deltas).
        app.world_mut()
            .entity_mut(behind)
            .insert(GlobalTransform::from_translation(-Vec3::Z * 20.0));
        app.update();
        assert!(
            !app.world().entity(behind).contains::<AnimParked>(),
            "in-frustum ⇒ instant wake"
        );
        assert_eq!(
            seek(&app, behind),
            seek(&app, twin),
            "the seek clocks never diverged"
        );
        assert_eq!(
            bone(&app, behind_joint),
            bone(&app, twin_joint),
            "the woken pose equals the never-parked twin's — the absolute-clock snap"
        );
    }

    /// Behind the camera, a unit within 33.3 yd stays live and keeps firing its keys, as the
    /// sorted-models pass sets it animating (`0x793510`, `0x793551`); one farther off parks and
    /// falls silent.
    #[test]
    fn a_unit_within_a_third_of_a_hundred_yards_behind_the_camera_keeps_firing() {
        let mut app = app();
        spawn_placed_camera(&mut app);
        let (near, _) = spawn_rig(&mut app, Vec3::Z * 20.0);
        let (far, _) = spawn_rig(&mut app, Vec3::Z * 50.0);
        app.update();
        advance(&mut app, PARK_AFTER_SECS + 0.2, 4);
        assert!(
            !app.world().entity(near).contains::<AnimParked>(),
            "20 yd behind ⇒ live"
        );
        assert!(
            app.world().entity(far).contains::<AnimParked>(),
            "50 yd behind ⇒ parked"
        );
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        let (mut fired_near, mut fired_far) = (0usize, 0usize);
        for _ in 0..6 {
            std::thread::sleep(std::time::Duration::from_secs_f32(DUR * 0.3));
            app.update();
            let messages = app.world().resource::<Messages<AnimSoundEvent>>();
            for ev in cursor.read(messages).filter(|ev| &ev.ident == b"$TST") {
                fired_near += usize::from(ev.entity == near);
                fired_far += usize::from(ev.entity == far);
            }
        }
        assert!(fired_near > 0, "20 yd behind: set animating, its keys fire");
        assert_eq!(fired_far, 0, "50 yd behind: nothing sets it");
    }

    /// A creature whose template carries `MORE_AUDIBLE` (`0x20`) fires no key while nothing sets it
    /// animating: only the culls and the sorted-models pass set a map object's model animating
    /// (`0x823f10`'s callers), and the flag's one reader picks a sound group (`0x746b30`).
    #[test]
    fn a_more_audible_unit_outside_the_animate_list_fires_nothing() {
        let mut app = scene_app();
        spawn_placed_camera(&mut app);
        let (behind, _) = spawn_rig(&mut app, Vec3::Z * 50.0);
        const ENTRY: u32 = 69;
        app.world_mut()
            .entity_mut(behind)
            .insert(crate::net::ObjectStore(
                benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_OBJECT_ENTRY,
                    ENTRY,
                )]),
            ));
        let mut names = crate::names::NameCache::default();
        names.insert_creature(
            ENTRY,
            Some(crate::names::CreatureRecord {
                name: "Growler".into(),
                creature_type: 1,
                type_flags: crate::names::type_flags::MORE_AUDIBLE,
                ..Default::default()
            }),
        );
        app.insert_resource(names);
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        let mut fired = 0usize;
        for _ in 0..6 {
            std::thread::sleep(std::time::Duration::from_secs_f32(DUR * 0.3));
            app.update();
            let messages = app.world().resource::<Messages<AnimSoundEvent>>();
            fired += cursor
                .read(messages)
                .filter(|ev| ev.entity == behind && &ev.ident == b"$TST")
                .count();
        }
        assert_eq!(
            fired, 0,
            "50 yd behind the camera, flagged: nothing sets it"
        );
    }

    /// The room walk's views for the doorway test, written by a system that stands for the frame's
    /// room walk: `views[frame]` is the one view carried into group 0 on that update.
    #[derive(Resource)]
    struct DoorwayViews {
        frame: usize,
        views: Vec<Frustum>,
    }

    fn walk_rooms(mut doorway: ResMut<DoorwayViews>, mut rooms: Query<&mut WmoPortalInstance>) {
        let at = doorway.frame.min(doorway.views.len() - 1);
        let view = doorway.views[at];
        for mut room in &mut rooms {
            room.views = vec![(0, view)];
        }
        doorway.frame += 1;
    }

    /// A unit in a room is set animating on the frame the room walk's view first holds it (the
    /// room walk's cull `0x793270` at `0x79a30b`, ahead of the time advance at `0x79ac08`), so its
    /// key fires on the next frame it crosses one; a walk ahead of the frame's room walk would
    /// arm it a frame late and miss that key.
    #[test]
    fn a_unit_is_set_animating_on_the_frame_a_doorways_view_first_holds_it() {
        let mut app = scene_app();
        spawn_placed_camera(&mut app);
        // 50 yd ahead: past the sorted-models pass's 33.3 yd, so only the room walk sets it.
        let (unit, _) = spawn_rig(&mut app, -Vec3::Z * 50.0);
        let handle = app
            .world_mut()
            .resource_mut::<Assets<WmoModel>>()
            .add(WmoModel {
                wmo_id: 1,
                // An interior group (no `0x8`): the room walk sets what it holds.
                group_nav: vec![nav(0, 0)],
                ..Default::default()
            });
        let room = app
            .world_mut()
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true],
                interior_fog: vec![false],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            })
            .id();
        app.world_mut()
            .entity_mut(unit)
            .insert(UnitWmoRoom::claimed(WmoRoom {
                instance: room,
                group: 0,
            }));
        // The doorway's view turned away from the unit, then the camera's own.
        let lens = Mat4::perspective_rh(1.2, 1.0, 0.1, 1000.0);
        let away =
            Frustum::from_clip_from_world(&(lens * Mat4::look_to_rh(Vec3::ZERO, Vec3::X, Vec3::Y)));
        let holds = Frustum::from_clip_from_world(&lens);
        app.insert_resource(DoorwayViews {
            frame: 0,
            views: vec![away, holds],
        });
        app.add_systems(
            PostUpdate,
            walk_rooms.before(crate::scene_keys::cull_scene_anim_list),
        );
        // The clip held still, its seek set by hand: the key sits at half the loop.
        let node = app
            .world()
            .entity(unit)
            .get::<ModelAnimations>()
            .unwrap()
            .clips[0]
            .node;
        let seek = |app: &mut App, t: f32| {
            let mut player = app.world_mut().get_mut::<AnimationPlayer>(unit).unwrap();
            player.animation_mut(node).unwrap().pause().seek_to(t);
        };
        let mut cursor = app
            .world()
            .resource::<Messages<AnimSoundEvent>>()
            .get_cursor_current();
        let mut fired = Vec::new();
        // Frame 0 the view is away; frame 1 it first holds the unit; frame 2 crosses the key.
        for (frame, t) in [DUR * 0.1, DUR * 0.25, DUR * 0.75].into_iter().enumerate() {
            seek(&mut app, t);
            app.update();
            let messages = app.world().resource::<Messages<AnimSoundEvent>>();
            if cursor
                .read(messages)
                .any(|ev| ev.entity == unit && &ev.ident == b"$TST")
            {
                fired.push(frame);
            }
        }
        assert_eq!(
            fired,
            [2],
            "armed on the doorway's frame, its key fires the next"
        );
    }

    /// A staged rig (a booth doll, outside every world frustum) is never this gate's to park: the
    /// booth camera gate owns its `AnimParked`.
    #[test]
    fn a_stage_rig_is_never_world_parked() {
        let mut app = app();
        spawn_camera(&mut app);
        let (stage, _) = spawn_rig(&mut app, Vec3::Z * 50.0); // behind the camera, like any stage
        app.world_mut()
            .entity_mut(stage)
            .insert(crate::portrait::StageRig);
        app.update();
        advance(&mut app, PARK_AFTER_SECS + 0.2, 4);
        assert!(
            !app.world().entity(stage).contains::<AnimParked>(),
            "an off-frustum stage rig stays live — its park is the booth gate's, not the world's"
        );
    }

    /// A [`WmoGroupNav`] with only its portal-ref slice set.
    fn nav(ref_start: u16, ref_count: u16) -> WmoGroupNav {
        WmoGroupNav {
            flags: 0,
            bbox_min: [0.0; 3],
            bbox_max: [0.0; 3],
            ref_start,
            ref_count,
            area_table_id: 0,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        }
    }

    fn pref(group: u16) -> WmoPortalRef {
        WmoPortalRef {
            portal: 0,
            group,
            side: 1,
        }
    }

    /// An in-frustum rig whose room and its one hop are dark parks; the room's bit wakes it.
    #[test]
    fn a_room_dark_rig_parks_and_wakes_when_the_pvs_reaches_it() {
        let mut app = app();
        spawn_camera(&mut app);
        // In front of the camera: only the room leg can park it.
        let (rig, joint) = spawn_rig(&mut app, -Vec3::Z * 20.0);
        let model = WmoModel {
            wmo_id: 1,
            portal_refs: vec![pref(1), pref(0)],
            group_nav: vec![nav(0, 1), nav(1, 1)],
            ..Default::default()
        };
        let handle = app
            .world_mut()
            .resource_mut::<Assets<WmoModel>>()
            .add(model);
        let inst = app
            .world_mut()
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![false, false],
                interior_fog: vec![false, false],
                liquid_visited: vec![false, false],
                views: Vec::new(),
                flooded: vec![None, None],
            })
            .id();
        app.world_mut()
            .entity_mut(rig)
            .insert(UnitWmoRoom::claimed(WmoRoom {
                instance: inst,
                group: 0,
            }));
        advance(&mut app, PARK_AFTER_SECS + 0.2, 4);
        assert!(
            app.world().entity(rig).contains::<AnimParked>(),
            "in-frustum but room-dark past the hysteresis window ⇒ parked"
        );
        let frozen = bone(&app, joint);
        // The flood reaches the room: wake and sample.
        app.world_mut()
            .entity_mut(inst)
            .get_mut::<WmoPortalInstance>()
            .unwrap()
            .visible[0] = true;
        advance(&mut app, DUR * 0.3, 2);
        assert!(
            !app.world().entity(rig).contains::<AnimParked>(),
            "PVS reach ⇒ instant wake"
        );
        assert_ne!(
            frozen,
            bone(&app, joint),
            "the woken rig's bones sample again"
        );
    }

    /// A driverless rig (a GameObject's) parks too: the gate keys on `RigPose`, not `AnimDriver`.
    #[test]
    fn a_driverless_go_rig_parks_too() {
        let mut app = app();
        spawn_camera(&mut app);
        let (behind, joint) = spawn_rig(&mut app, Vec3::Z * 50.0);
        app.world_mut().entity_mut(behind).remove::<AnimDriver>();
        advance(&mut app, PARK_AFTER_SECS + 0.2, 4);
        assert!(
            app.world().entity(behind).contains::<AnimParked>(),
            "no driver, still parked — the gate keys on RigPose"
        );
        let frozen = bone(&app, joint);
        advance(&mut app, DUR * 0.35, 2);
        assert_eq!(frozen, bone(&app, joint), "the parked GO rig's bones hold");
    }

    #[test]
    fn the_self_avatar_is_exempt() {
        let mut app = app();
        spawn_camera(&mut app);
        let (behind, behind_joint) = spawn_rig(&mut app, Vec3::Z * 50.0);
        app.world_mut().entity_mut(behind).insert(Embodied);
        advance(&mut app, PARK_AFTER_SECS + 0.2, 4);
        assert!(
            !app.world().entity(behind).contains::<AnimParked>(),
            "the active mover never parks, wherever the camera points"
        );
        // Its bones keep animating: the exemption is live evaluation, not just the marker.
        let before = bone(&app, behind_joint);
        advance(&mut app, DUR * 0.35, 2);
        assert_ne!(before, bone(&app, behind_joint), "its joints stay live");
    }

    /// The LOD gate reads the cull's per-model verdict (`SceneAnimLinked`, set by `0x823f10`): a
    /// rig inside the frustum behind an occluder volume is left out by `0x793126` and stopped
    /// beyond 33.3 yd (`0x793551`), so the gate parks it; with an empty volume list the cull sets
    /// it and the gate keeps it live.
    #[test]
    fn the_lod_gate_follows_the_culls_occlusion_verdict() {
        fn scene_with_wall(with_wall: bool) -> (App, Entity) {
            let mut app = scene_app();
            spawn_placed_camera(&mut app);
            app.init_resource::<benilla_world::occlusion::WorldCulling>();
            app.init_resource::<benilla_world::schedule::WorldLive>();
            app.insert_resource(benilla_world::world_map::CurrentMap(0));
            app.world_mut()
                .resource_mut::<benilla_world::schedule::WorldLive>()
                .0 = true;
            app.insert_resource(benilla_world::view::ViewDistance {
                farclip: 1000.0,
                setting: 1000.0,
                nearclip: 0.1,
                horizon_scale: 3.0,
            });
            app.world_mut()
                .resource_mut::<benilla_world::occlusion::OcclusionQueries>()
                .set_tables(&[], &[]);
            if with_wall {
                let verts: &'static [[f32; 3]] = Box::leak(
                    [
                        [20.0, -200.0, -300.0],
                        [20.0, 432.0, -300.0],
                        [20.0, 432.0, 300.0],
                        [20.0, -200.0, 300.0],
                    ]
                    .to_vec()
                    .into_boxed_slice(),
                );
                let vols: &'static [benilla_world::occlusion::VolumeDef] = Box::leak(
                    vec![benilla_world::occlusion::VolumeDef {
                        map_id: 0,
                        flags: 0,
                        verts,
                    }]
                    .into_boxed_slice(),
                );
                app.world_mut()
                    .resource_mut::<benilla_world::occlusion::OcclusionQueries>()
                    .set_tables(vols, &[]);
            }
            app.add_systems(
                PostUpdate,
                crate::occlusion::build_occlusion_queries
                    .after(benilla_world::schedule::SceneModels)
                    .before(crate::scene_keys::cull_scene_anim_list),
            );
            app.add_systems(
                PostUpdate,
                gate_rig_animation
                    .in_set(benilla_world::schedule::WorldWork::Scene)
                    .after(crate::scene_keys::cull_scene_anim_list)
                    .before(bevy::app::AnimationSystems),
            );
            // 45 yd ahead of the camera: inside the frustum, beyond the 33.3 yd reach.
            let (rig, _) = spawn_rig(&mut app, -Vec3::Z * 45.0);
            (app, rig)
        }
        let (mut app, rig) = scene_with_wall(false);
        advance(&mut app, PARK_AFTER_SECS + 0.4, 6);
        assert!(
            !app.world().entity(rig).contains::<AnimParked>(),
            "empty volume list: the cull sets the rig and the gate keeps it live"
        );
        let (mut app, rig) = scene_with_wall(true);
        advance(&mut app, PARK_AFTER_SECS + 0.4, 6);
        let link = app.world().entity(rig).get::<SceneAnimLinked>().copied();
        assert_eq!(
            link,
            Some(SceneAnimLinked(false)),
            "the cull leaves the occluded rig out of the animate list"
        );
        assert!(
            app.world().entity(rig).contains::<AnimParked>(),
            "the LOD gate parks the rig the cull left out"
        );
    }
}
