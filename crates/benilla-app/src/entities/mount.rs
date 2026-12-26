//! Mounts: `UNIT_FIELD_MOUNTDISPLAYID` drawn as a second creature visual, a child entity with its
//! own `NetEntity` built by the ordinary attach path. The rider's rig roots under the mount's
//! attachment-0 seat and holds Mount (91), while the mount child walks on the host's movement
//! ([`crate::creature_anim`]).
//!
//! The change handler tears the old seat down, then builds the new, and neither half touches the
//! rider's model. Mounting sets the mount model (into unit `+0xdc`) and re-parents the body onto
//! its attachment 0, recomposed each frame from that live bone; dismounting detaches the body,
//! destroys the mount model and stands the body, instantly. Here the rig's consumer anchors move
//! between the unit's frame and the seat, re-pointing [`RigPose::joints_root`], so nothing that
//! rides the rider is rebuilt.

use benilla_protocol::EntityKind;
use bevy::prelude::*;

use crate::net::{NetEntity, ObjectStore};
use benilla_world::rig_anim::RigPose;

/// A mount `SMSG_DISMOUNT` dropped ahead of its field: the dismount sound plays at the drop, and
/// not again when the field follows.
#[derive(bevy::ecs::message::Message, Clone, Copy, Debug)]
pub(crate) struct MountDropped {
    pub(crate) entity: Entity,
    pub(crate) display: u32,
}

/// Registers the `SMSG_DISMOUNT` handler.
pub(super) fn register(app: &mut App) {
    use crate::net::NetHandlerApp;
    app.net_handler(benilla_protocol::SessionEventKind::Dismount, on_dismount);
}

/// `SMSG_DISMOUNT` (`0x741a40`): the unit's own mount copy (`[unit+0x9c0]`) goes to 0 now, so
/// [`reseat_mounts`] tears the mount down this frame, ahead of the descriptor. A unit with no
/// mount is left alone (`0x741a76`), and a mount carrying passengers stays, held, the unit reading
/// unmounted (`0x741a7f`).
fn on_dismount(
    In(ev): In<benilla_protocol::SessionEvent>,
    index: Res<crate::net::GuidIndex>,
    riders: Query<&crate::vehicle::Passenger>,
    mut stores: Query<&mut ObjectStore>,
    mut dropped: MessageWriter<MountDropped>,
) {
    let benilla_protocol::SessionEvent::Dismount { guid } = ev else {
        return;
    };
    let Some(&entity) = index.0.get(&guid) else {
        return;
    };
    let Ok(mut store) = stores.get_mut(entity) else {
        return;
    };
    let carries = riders.iter().any(|p| p.vehicle == guid);
    if let Some(mount) = drop_or_hold(&mut store, carries) {
        debug!("net: dismount {guid:#x} ahead of its field (mount {mount})");
        dropped.write(MountDropped {
            entity,
            display: mount,
        });
    }
}

/// The dismount body `SMSG_DISMOUNT` (`0x741a76`-`0x741ae9`) and the local dismount
/// (`0x741357`-`0x7413bd`) share: a mount carrying passengers is held, else the copy drops; the
/// dropped display, if one dropped.
fn drop_or_hold(store: &mut Mut<ObjectStore>, carries: bool) -> Option<u32> {
    if carries {
        let mount = store.0.unit_mount_copy();
        store.0.hold_mount(mount);
        return None;
    }
    let mount = store.0.unit_mount_display_id();
    if !store.bypass_change_detection().0.drop_mount() {
        return None;
    }
    store.set_changed();
    Some(mount)
}

/// The local dismount (`0x7412e0`): for our player off a taxi (`0x741314`), `CMSG_CANCEL_MOUNT_AURA`
/// (`0x74134f`), then the copy dropped or held in the same call.
pub(crate) fn local_dismount(world: &mut World) {
    let mut me = world.query_filtered::<(Entity, &ObjectStore), With<crate::net::SelfPlayer>>();
    let Ok((entity, store)) = me.single(world) else {
        return;
    };
    if store.0.unit_flags() & crate::player::UNIT_FLAG_TAXI_FLIGHT != 0 {
        return;
    }
    if let Some(net) = world.get_resource::<crate::net::NetCommands>() {
        debug!("dismounts (CMSG_CANCEL_MOUNT_AURA)");
        let _ = net.0.send(crate::net::ClientCommand::CancelMountAura);
    }
    drop_own_mount(world, entity);
}

/// The local dismount's tail past its send (`0x741357`): our copy dropped or held, as
/// `SMSG_DISMOUNT` does.
fn drop_own_mount(world: &mut World, entity: Entity) {
    let guid = world
        .get_resource::<crate::net::SelfGuid>()
        .and_then(|g| g.0);
    let carries = guid.is_some_and(|guid| {
        world
            .query::<&crate::vehicle::Passenger>()
            .iter(world)
            .any(|p| p.vehicle == guid)
    });
    let Some(mut store) = world.get_mut::<ObjectStore>(entity) else {
        return;
    };
    if let Some(display) = drop_or_hold(&mut store, carries) {
        if let Some(mut dropped) = world.get_resource_mut::<Messages<MountDropped>>() {
            dropped.write(MountDropped { entity, display });
        }
    }
}

/// The local dismount's tail as a deferred step, for a sender holding no `World`; it runs with the
/// sender's commands, ahead of the frame's next reader.
pub(crate) fn queue_drop_own_mount(ecs: &mut Commands) {
    ecs.queue(|world: &mut World| {
        let mut me = world.query_filtered::<Entity, With<crate::net::SelfPlayer>>();
        if let Ok(entity) = me.single(world) {
            drop_own_mount(world, entity);
        }
    });
}

/// The animation a mounted rider holds (the unit's mount animation at `unit+0xb7c`):
/// `Mount` (91) from the constructor (`0x73f660`), a mount aura's state kit `AnimID` while that
/// aura lives (`0x724820`), and 91 again for our own player when it leaves (`0x71e930`).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
#[component(storage = "SparseSet")]
pub(crate) struct MountAnim(pub(crate) u16);

impl Default for MountAnim {
    fn default() -> Self {
        Self(crate::creature_anim::select::MOUNT)
    }
}

/// The mount child, the client's `unit+0xdc` second model.
#[derive(Component)]
pub(crate) struct MountBody {
    /// The mounted unit, whose movement the animation driver reads to walk the mount.
    pub(crate) host: Entity,
}

/// On the unit: its live mount child (the client's `[unit+0xdc]` handle).
#[derive(Component)]
pub(crate) struct MountChild(pub(crate) Entity);

/// On the unit: the mount display its rig is seated on (`0` standing), [`reseat_mounts`]' diff
/// key; it lags the field while a mount model loads.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(super) struct AppliedMount(pub(super) u32);

/// Spawn a unit's mount child, built as an ordinary creature. `scale` is the
/// `CreatureDisplayInfo.creatureModelScale` column alone (`0x73d5d0`), as the rider's model scale
/// and `SCALE_X` compose through the hierarchy into the mounted true scale (`0x71c0fb`). `fade_skip` drops the streaming fade, so a cast mount is there at once: our
/// choice, as whether the reference fades a new mount in is untraced.
pub(super) fn spawn_mount_child(
    commands: &mut Commands,
    host: Entity,
    display: u32,
    scale: f32,
    fade_skip: bool,
    // The rider's arrival, so the mount rides the rider's appear ramp.
    arrival: Option<super::Arrival>,
) -> Entity {
    let child = commands
        .spawn((
            NetEntity {
                kind: EntityKind::Unit,
                display_id: Some(display),
                scale,
            },
            MountBody { host },
            Transform::default(),
            Visibility::default(),
        ))
        .id();
    if let Some(arrival) = arrival {
        commands.entity(child).insert(arrival);
    }
    if fade_skip {
        commands.entity(child).insert(super::equipment::Reattached);
    }
    commands.entity(host).add_child(child);
    commands.entity(host).insert(MountChild(child));
    child
}

/// The seat anchor, the rider's model frame while mounted: under the mount's attachment-0 joint,
/// counter-scaled so the rider keeps its size, and a [`benilla_world::rig_anim::RigFrame`] so a
/// re-seat cascades into the rider's palette.
fn spawn_seat_anchor(
    commands: &mut Commands,
    joint: Entity,
    offset: Vec3,
    mount_scale: f32,
    rider: Entity,
) -> Entity {
    let anchor = commands
        .spawn((
            Transform::from_translation(offset)
                .with_scale(Vec3::splat(1.0 / mount_scale.max(0.001))),
            Visibility::default(),
            benilla_world::rig_anim::RigFrame(rider),
        ))
        .id();
    commands.entity(joint).add_child(anchor);
    anchor
}

/// Where the seat leg leaves the rider: [`Seat::Wait`] while the mount model builds,
/// [`Seat::Frame`] to root there, or [`Seat::UnitMatrix`] when the mount authors no attachment 0
/// and the reference leaves the body at the unit matrix.
pub(super) enum Seat {
    Wait,
    Frame(Entity),
    UnitMatrix,
}

/// The mount children's build state: attached yet, its anchors, and the display it was built
/// with, which the field can move off while the model loads.
pub(super) type MountChildren<'w, 's> = Query<
    'w,
    's,
    (
        Has<super::VisualAttached>,
        Option<&'static super::BoneAttach>,
        &'static NetEntity,
    ),
    With<MountBody>,
>;

/// The seat leg of the first build and the transition: spawn the mount child when missing, drop
/// one built for a display the field has left, and resolve the seat once its rig is up.
pub(super) fn seat_or_spawn_mount(
    commands: &mut Commands,
    children: &MountChildren,
    poses: &mut Query<&mut RigPose>,
    creatures: Option<&super::Creatures>,
    unit: Entity,
    child: Option<Entity>,
    mount_display: u32,
    fade_skip: bool,
    arrival: Option<super::Arrival>,
) -> Seat {
    // The mount display's `creatureModelScale` alone, without its `modelScale` (`0x73d5d0`).
    let mount_scale = creatures
        .and_then(|c| c.catalog.display_scale(mount_display))
        .unwrap_or(1.0);
    let Some(child) = child else {
        spawn_mount_child(
            commands,
            unit,
            mount_display,
            mount_scale,
            fade_skip,
            arrival,
        );
        return Seat::Wait;
    };
    // Built for a display the field has left, or gone: drop it and start over next pass.
    let built = children.get(child).map(|(_, _, n)| n.display_id).ok();
    if built != Some(Some(mount_display)) {
        if let Ok(mut ec) = commands.get_entity(child) {
            ec.despawn();
        }
        commands.entity(unit).remove::<MountChild>();
        return Seat::Wait;
    }
    let Ok((true, Some(bones), _)) = children.get(child) else {
        return Seat::Wait; // the mount child is still building
    };
    // The mount's attachment-0 joint, made on demand in the mount's own `RigPose.anchors`, where
    // the world pass's patch walk finds the seat and cascades the rider.
    let Some((joint, offset)) = bones.points.get(&0).and_then(|&(bone, offset)| {
        poses
            .get_mut(child)
            .ok()
            .and_then(|mut p| p.anchor_for(commands, child, bone))
            .map(|j| (j, offset))
    }) else {
        warn!(
            "MOUNTDISPLAYIDNOMOUNTATTACHMENT: display {mount_display} authors no attachment 0 — \
             rider stays at the unit matrix"
        );
        return Seat::UnitMatrix;
    };
    Seat::Frame(spawn_seat_anchor(
        commands,
        joint,
        offset,
        mount_scale,
        unit,
    ))
}

/// The rider's ground frame: its own entity, or a fresh conform node under it for a model the
/// reference can tilt to the terrain (its header or a sequence's flags). Mounted, the composite
/// tilts through the mount's node instead.
pub(crate) fn ground_frame(
    commands: &mut Commands,
    unit: Entity,
    net: &NetEntity,
    creatures: Option<&super::Creatures>,
) -> Entity {
    let Some(spec) = net
        .display_id
        .and_then(|d| creatures?.models.get(&d))
        .and_then(|dm| dm.conform_spec())
    else {
        return unit;
    };
    super::conform::spawn_node(
        commands,
        unit,
        super::conform::ConformNode {
            unit,
            model: unit,
            spec,
            corpse_box: None,
        },
    )
}

/// Move a rig's consumer anchors onto `frame` and make it the model frame, as the reference's model
/// attach and detach do; the anchors carry every held item, effect and overhead rider. `pose_dirty`
/// re-seats them and the palette in the same frame's compose.
pub(crate) fn reseat_rig(commands: &mut Commands, rig: &mut RigPose, frame: Entity, conform: bool) {
    if rig.joints_root == frame {
        return;
    }
    let anchors: Vec<Entity> = rig.anchors.iter().map(|&(_, a)| a).collect();
    if !anchors.is_empty() {
        commands.entity(frame).add_children(&anchors);
    }
    let old = std::mem::replace(&mut rig.joints_root, frame);
    rig.pose_dirty = true;
    // A conform node the rig just left is empty, so it goes; a seat anchor dies with its mount.
    if conform {
        if let Ok(mut ec) = commands.get_entity(old) {
            ec.despawn();
        }
    }
}

/// Re-seat a unit's rig when its mount field changes, as the client's change handler does: tear the
/// old seat down, then build the new, with the rider's own visual untouched. The legs run in
/// separate frames, so a remount stands the rider on its feet while the new mount model loads.
#[allow(clippy::type_complexity)]
pub(super) fn reseat_mounts(
    mut commands: Commands,
    units: Query<
        (
            Entity,
            &NetEntity,
            &ObjectStore,
            Option<&AppliedMount>,
            Option<&MountChild>,
            Option<&super::Arrival>,
        ),
        // A torn-down unit is freed, not re-seated.
        (
            With<super::VisualAttached>,
            Without<benilla_world::model_fade::DespawnFade>,
        ),
    >,
    // One pose query for both sides, the rider's rig and the mount's, borrowed in sequence below.
    mut poses: Query<&mut RigPose>,
    children: MountChildren,
    conforms: Query<(), With<super::conform::ConformNode>>,
    creatures: Option<Res<super::Creatures>>,
    riders: Query<&crate::vehicle::Passenger>,
) {
    for (entity, net, store, applied, child, arrival) in &units {
        if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            continue;
        }
        let live = store.0.unit_mount_display_id();
        let applied = applied.map_or(0, |a| a.0);
        // Settled: seated on what the field says, and holding no mount model when it says none.
        // A mount-up whose field zeroes before the model loads leaves an unseated child (`applied`
        // never left 0), which would otherwise stand under the dismounted rider for good.
        if live == applied && (live != 0 || child.is_none()) {
            continue;
        }
        // A mount carrying passengers outlasts its field (`0x74046f`).
        let guid = store.0.object_guid();
        if live == 0 && riders.iter().any(|p| Some(p.vehicle) == guid) {
            continue;
        }
        // A model-less unit (the cube) has no rig to seat: stamp the field so it never churns, and
        // sweep any child, which the settled test would otherwise re-fire on every frame.
        let Ok(seated_root) = poses.get(entity).map(|r| r.joints_root) else {
            if let Some(&MountChild(child)) = child {
                if let Ok(mut ec) = commands.get_entity(child) {
                    ec.despawn();
                }
                commands.entity(entity).remove::<MountChild>();
            }
            commands.entity(entity).insert(AppliedMount(live));
            continue;
        };
        let child = child.map(|&MountChild(c)| c);
        // ── Leg 1 · dismount: detach the body onto its own frame, destroy the mount model. Taken
        // when seated on a mount the field left or when the field says none; a unit waiting on its
        // first mount model must not take it, or it would tear down its own order.
        if applied != 0 || live == 0 {
            // The mount's model goes (`0x73d9c6`); another one's order came with its field.
            if live == 0 {
                commands.queue(move |world: &mut World| {
                    crate::vehicle::model_swapped(world, entity, true)
                });
            }
            // Only a body on a seat detaches: a rig on its own entity or its conform node stays,
            // or a second conform node would be orphaned beside the first.
            if seated_root != entity && !conforms.contains(seated_root) {
                let ground = ground_frame(&mut commands, entity, net, creatures.as_deref());
                if let Ok(mut rig) = poses.get_mut(entity) {
                    reseat_rig(&mut commands, &mut rig, ground, false);
                }
            }
            if let Some(child) = child {
                if let Ok(mut ec) = commands.get_entity(child) {
                    ec.despawn();
                }
            }
            commands
                .entity(entity)
                .remove::<MountChild>()
                .insert(AppliedMount(0));
            continue;
        }
        // ── Leg 2 · mount: build the mount model and attach the body to its seat.
        match seat_or_spawn_mount(
            &mut commands,
            &children,
            &mut poses,
            creatures.as_deref(),
            entity,
            child,
            live,
            true,
            arrival.copied(),
        ) {
            Seat::Wait => {}
            Seat::Frame(anchor) => {
                if let Ok(mut rig) = poses.get_mut(entity) {
                    let leaving_conform = conforms.contains(seated_root);
                    reseat_rig(&mut commands, &mut rig, anchor, leaving_conform);
                }
                commands.entity(entity).insert(AppliedMount(live));
            }
            Seat::UnitMatrix => {
                commands.entity(entity).insert(AppliedMount(live));
            }
        }
    }
}

#[cfg(test)]
mod tests;
