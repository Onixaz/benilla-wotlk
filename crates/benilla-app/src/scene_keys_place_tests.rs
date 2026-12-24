//! Where the scene's culls, its keys and its animate each take a model from, over the pre-animate
//! and the animate in their real order: the culls this frame's place, the keys the last animate's.

use super::attached_tests::{clip_app, posed_model};
use super::*;
use benilla_world::model_fade::ParentModel;
use benilla_world::rig_anim::SceneMover;
use benilla_world::scene_list::{AttachedSlot, SceneAnimLinked};
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;

const AHEAD: Vec3 = Vec3::new(0.0, 0.0, -40.0);

/// The scene's culls, keys, tracks and animate, with a camera at the origin facing -Z.
fn scene() -> App {
    let mut app = clip_app();
    app.init_asset::<SkinnedMeshInverseBindposes>()
        .init_resource::<benilla_world::wmo_portal::ExteriorWindows>()
        .init_resource::<benilla_world::wmo_portal::CameraInteriorClaim>();
    benilla_world::rig_anim::plugin(&mut app);
    app.world_mut().spawn((
        WorldCamera,
        Camera::default(),
        Projection::Perspective(bevy::camera::PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        }),
        bevy::camera::primitives::Frustum::default(),
        Transform::default(),
    ));
    look(&mut app, -Vec3::Z);
    app
}

/// Turns the camera as its own step does: its place and its frustum.
fn look(app: &mut App, dir: Vec3) {
    let place = GlobalTransform::from(Transform::default().looking_to(dir, Vec3::Y));
    let world = app.world_mut();
    let mut cams = world.query_filtered::<(
        &Projection,
        &mut GlobalTransform,
        &mut bevy::camera::primitives::Frustum,
    ), With<WorldCamera>>();
    let (lens, mut at, mut frustum) = cams.single_mut(world).unwrap();
    *at = place;
    *frustum = lens.compute_frustum(&place);
}

/// A unit's own model at `at`, posed by a looping clip that carries its bone along +X.
fn unit(app: &mut App, at: Vec3) -> Entity {
    let e = posed_model(app, Entity::PLACEHOLDER);
    app.world_mut()
        .entity_mut(e)
        .remove::<(ParentModel, AttachedSlot)>()
        .insert((
            crate::creature_anim::AnimDriver::playing_gait(0),
            SceneBounds {
                bbox: [Vec3::splat(-0.5), Vec3::splat(0.5)],
                radius: 0.5,
            },
            MapLinkOrder(0),
            SceneMover,
            Transform::from_translation(at),
        ));
    e
}

fn go_to(app: &mut App, e: Entity, at: Vec3) {
    app.world_mut().get_mut::<Transform>(e).unwrap().translation = at;
}

/// A mount hangs under its rider, whose place alone the pre-animate sets (`0x71fed0`): the culls
/// judge it where the rider stands this frame, the frame it leaps into view or out of it.
#[test]
fn a_ridden_mount_is_culled_where_its_rider_moved_this_frame() {
    let mut app = scene();
    let rider = app
        .world_mut()
        .spawn((
            SceneMover,
            Visibility::default(),
            Transform::from_translation(-AHEAD),
        ))
        .id();
    let mount = unit(&mut app, Vec3::ZERO);
    app.world_mut().entity_mut(mount).insert(ChildOf(rider));
    app.update();
    for (at, seen) in [(-AHEAD, false), (AHEAD, true), (-AHEAD, false)] {
        go_to(&mut app, rider, at);
        app.update();
        let linked = app.world().get::<SceneAnimLinked>(mount).unwrap().0;
        let kept = app.world().get::<SceneKept>(mount).unwrap().0;
        assert_eq!((linked, kept), (seen, seen), "the frame it comes to {at}");
    }
}

/// A walking unit's key falls where the last animate had its bone: the key walk (`0x81c9c0` at
/// `0x79ac08`) finds the model stamped by it (`0x830dd2`), the scene's stamp moving only at
/// `0x821a2d`, whatever place the pre-animate set since.
#[test]
fn a_walking_units_key_falls_where_the_last_animate_had_its_bone() {
    let offset = Vec3::Y;
    let mut app = scene();
    let walker = unit(&mut app, AHEAD);
    {
        let mut anims = app.world_mut().get_mut::<ModelAnimations>(walker).unwrap();
        anims.clips[0].events = vec![benilla_assets::ClipEvent {
            time: 0.35,
            ident: *b"$TST",
            data: 0,
            bone: 0,
            offset,
            point: Vec3::ZERO,
        }]
        .into();
    }
    let drawn = |app: &App| {
        let at = app.world().get::<GlobalTransform>(walker).unwrap();
        let rig = app.world().get::<RigPose>(walker).unwrap();
        rig.posed_point(at, 0, offset).unwrap()
    };
    let mut fired = Vec::new();
    app.update();
    for step in 1..8 {
        let last = drawn(&app);
        go_to(&mut app, walker, AHEAD + Vec3::X * (step * 2) as f32);
        app.update();
        let mut keys = app.world_mut().resource_mut::<Messages<AnimSoundEvent>>();
        let keys: Vec<_> = keys.drain().map(|k| k.pos.unwrap()).collect();
        for at in keys {
            assert!((at - last).length() < 1e-3, "at {at}, not {last}");
            assert!((at - drawn(&app)).length() > 1.0, "it walked on since");
            fired.push(at);
        }
    }
    assert_eq!(fired.len(), 1);
}
