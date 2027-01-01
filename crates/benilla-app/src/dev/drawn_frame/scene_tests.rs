//! A staged scene over the full client in the world, each kind of drawn node made, moved, attached,
//! let go, parked and shown again: the frame-end check ([`super::frame_check`]) fails the frame a
//! node is drawn off its parent chain's product, and the test asks that each one moved.

use benilla_assets::{GlobalBone, GlobalSeqChannel, ModelJoint, ModelSkeleton};
use benilla_world::rig_anim::{AnimParked, GlobalSeqDrive, RigFrame, RigPose, SceneMover};
use bevy::prelude::*;

use crate::game_world::transport::{DeckPassenger, Transport, TransportAnchor};
use crate::ui_host::portrait::StageRig;
use crate::ui_host::script::characterization_tests::Rig;
use crate::units::entities::mount::{reseat_rig, MountBody};
use benilla_session::net::{Guid, GuidIndex};

const OBJECT_TYPE_PLAYER: (u16, u32) = (2, 0x19);
const LIFT: u64 = 0xF120_0000_0000_0077;

fn at(x: f32, y: f32, z: f32) -> Transform {
    Transform::from_xyz(x, y, z)
}

/// Two bones, the second a yard out on the first.
fn skeleton() -> ModelSkeleton {
    let joint = |parent, at| ModelJoint {
        parent,
        local_translation: at,
        billboard: None,
        parent_arm: None,
    };
    ModelSkeleton {
        joints: vec![joint(-1, Vec3::Y), joint(0, Vec3::X)],
        ..default()
    }
}

/// A posed model on `holder`, its bones under `frame`, and what hangs on its second bone. Its park
/// marker is the test's, as a stage's is its own gate's.
fn model(world: &mut World, holder: Entity, frame: Entity) -> Entity {
    let mut pose = RigPose::new(frame, &skeleton());
    let bone = pose.anchor_for(&mut world.commands(), holder, 1).unwrap();
    world.flush();
    world.entity_mut(holder).insert((pose, StageRig));
    if frame != holder {
        world.entity_mut(frame).insert(RigFrame(holder));
    }
    world.spawn((at(0.0, 0.0, 0.5), ChildOf(bone))).id()
}

fn place(world: &World, e: Entity) -> Vec3 {
    world.get::<GlobalTransform>(e).unwrap().translation()
}

fn turn(world: &mut World, holder: Entity, by: f32) {
    let mut pose = world.get_mut::<RigPose>(holder).unwrap();
    pose.locals[0].rotation = Quat::from_rotation_z(by);
    pose.pose_dirty = true;
}

fn shift(world: &mut World, e: Entity, by: Vec3) {
    world.get_mut::<Transform>(e).unwrap().translation += by;
}

/// Seats `rider`'s bones on `frame`, by the mount's own step.
fn seat(world: &mut World, rider: Entity, frame: Entity) {
    let mut pose = world.entity_mut(rider).take::<RigPose>().unwrap();
    reseat_rig(&mut world.commands(), &mut pose, frame, false);
    world.flush();
    world.entity_mut(rider).insert(pose);
}

/// The nodes whose place was marked moved at the draw.
#[derive(Resource, Default)]
struct Marked(Vec<Entity>);

/// What a render-step writer turns next: a model pane's tree.
#[derive(Resource)]
struct Pane(Entity);

/// A frame script's turn of a model pane, in the paint after the scene.
fn turn_pane(world: &mut World) {
    let root = world.resource::<Pane>().0;
    world.get_mut::<Transform>(root).unwrap().rotate_y(0.1);
    crate::ui_host::model_frame::pose_scene_in(world, &[root], &[]);
}

#[test]
fn every_drawn_node_stands_at_its_chain_the_frame_it_moves() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let w = rig.app.world_mut();

    // A doodad: a still posed model with a flame on its bone.
    let doodad = w.spawn((at(3.0, 0.0, 0.0), Visibility::default())).id();
    let flame = model(w, doodad, doodad);
    // A unit, a weapon in its hand, and a glow on the weapon's bone.
    let unit = w
        .spawn((SceneMover, at(10.0, 0.0, 0.0), Visibility::default()))
        .id();
    let hand = model(w, unit, unit);
    let weapon = w
        .spawn((at(0.1, 0.0, 0.0), Visibility::default(), ChildOf(hand)))
        .id();
    let glow = model(w, weapon, weapon);
    // Its mount: a second model under the unit, a seat on the saddle bone.
    let mount = w
        .spawn((
            MountBody { host: unit },
            SceneMover,
            at(0.0, 0.0, 0.0),
            Visibility::default(),
            ChildOf(unit),
        ))
        .id();
    let saddle = model(w, mount, mount);
    let seat_on = w
        .spawn((
            at(0.0, 0.4, 0.0),
            Visibility::default(),
            RigFrame(unit),
            ChildOf(saddle),
        ))
        .id();
    // A lift on its path, and a passenger on its deck.
    let lift = w
        .spawn((
            Guid(LIFT),
            Transport::rising(),
            TransportAnchor {
                progress_ms: 0,
                at: std::time::Instant::now(),
            },
            SceneMover,
            Transform::default(),
            Visibility::default(),
        ))
        .id();
    w.resource_mut::<GuidIndex>().0.insert(LIFT, lift);
    let rail = w
        .spawn((at(0.0, 1.0, 0.0), Visibility::default(), ChildOf(lift)))
        .id();
    let passenger = w
        .spawn((
            DeckPassenger {
                transport_guid: LIFT,
                local_pos: [1.0, 0.0, 0.0],
                local_rotation: Quat::IDENTITY,
            },
            SceneMover,
            Transform::default(),
            Visibility::default(),
        ))
        .id();
    let lamp = model(w, passenger, passenger);
    // A portrait's stage, still, and a glue scene's, whose bones turn on the world's clock.
    let stage = |w: &mut World| {
        let root = w.spawn((at(0.0, -500.0, 0.0), Visibility::default())).id();
        let hung = crate::ui_host::portrait::stand_stage(w, root, &skeleton());
        (root, hung)
    };
    let (_, bust) = stage(w);
    let (scene, fire) = stage(w);
    let turning = GlobalBone {
        bone: 0,
        translation: None,
        rotation: None,
        scale: Some(GlobalSeqChannel {
            period: 100.0,
            keys: vec![(0.0, Vec3::ONE), (100.0, Vec3::splat(100.0))],
        }),
    };
    let drive = GlobalSeqDrive::new_rig(&[turning], 2).unwrap();
    w.entity_mut(scene).insert(drive);
    // A model pane a frame script turns in the paint.
    let (pane, doll) = stage(w);
    w.insert_resource(Pane(pane));
    w.init_resource::<Marked>();
    rig.app
        .add_systems(
            PostUpdate,
            turn_pane.in_set(crate::game_loop::PostPaint::Render),
        )
        .add_systems(
            Last,
            |moved: Query<Entity, Changed<GlobalTransform>>, mut out: ResMut<Marked>| {
                out.0 = moved.iter().collect();
            },
        );
    // Spawned this frame.
    rig.run(1);

    // Still, but for the lift, the glue scene and the pane.
    let turning = [lift, rail, passenger, lamp, fire, doll];
    let before = turning.map(|e| place(rig.app.world(), e));
    std::thread::sleep(std::time::Duration::from_millis(30));
    rig.run(2);
    let w = rig.app.world_mut();
    for (e, was) in turning.into_iter().zip(before) {
        assert_ne!(place(w, e), was, "{e} moves by its own step");
    }
    let marked = &w.resource::<Marked>().0;
    for still in [doodad, flame, unit, hand, weapon, glow, mount, saddle, bust] {
        assert!(!marked.contains(&still), "{still} did not move");
    }

    // A walk: the unit, and all it carries.
    let carried = [hand, weapon, glow, mount, saddle, seat_on];
    let before = carried.map(|e| place(w, e));
    shift(w, unit, Vec3::X * 2.0);
    rig.run(1);
    let w = rig.app.world_mut();
    for (e, was) in carried.into_iter().zip(before) {
        let by = place(w, e) - was;
        assert!((by - Vec3::X * 2.0).length() < 1e-3, "{e} came by {by}");
    }

    // Seated, as every bone in the chain turns under a moved root.
    seat(w, unit, seat_on);
    shift(w, unit, Vec3::Z);
    for (i, holder) in [mount, unit, weapon].into_iter().enumerate() {
        turn(w, holder, 0.3 + i as f32 * 0.2);
    }
    rig.run(1);
    let w = rig.app.world_mut();
    let ridden = place(w, glow);

    // The mount rescaled under a still rider.
    w.get_mut::<Transform>(mount).unwrap().scale = Vec3::splat(2.0);
    rig.run(1);
    let w = rig.app.world_mut();
    assert_ne!(place(w, glow), ridden, "the rider's glow rides the scale");

    // Off the mount, and a torch lit in the same frame on the doodad's bone.
    seat(w, unit, unit);
    let torch = w
        .spawn((at(0.0, 0.2, 0.0), Visibility::default(), ChildOf(flame)))
        .id();
    turn(w, doodad, 0.6);
    rig.run(1);
    let w = rig.app.world_mut();
    assert!((place(w, torch) - place(w, flame)).length() > 0.1);

    // The weapon off the hand to the mount's saddlebag, and back in it as the hand moves.
    w.entity_mut(weapon).insert(ChildOf(saddle));
    rig.run(1);
    let w = rig.app.world_mut();
    let stowed = place(w, glow);
    shift(w, unit, Vec3::Y);
    turn(w, unit, 0.9);
    w.entity_mut(weapon)
        .insert((at(0.2, 0.0, 0.0), ChildOf(hand)));
    rig.run(1);
    let w = rig.app.world_mut();
    assert_ne!(place(w, glow), stowed, "in the hand");

    // Off screen while it walks, and back.
    w.entity_mut(unit).insert(AnimParked);
    shift(w, unit, Vec3::X);
    rig.run(1);
    let w = rig.app.world_mut();
    let was = place(w, glow);
    w.entity_mut(unit).remove::<AnimParked>();
    shift(w, unit, Vec3::X);
    turn(w, unit, -0.8);
    rig.run(1);
    assert_ne!(place(rig.app.world(), glow), was, "posed as it is shown");
}
