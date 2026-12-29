//! Parking hidden world submeshes: a model part hidden, or on a body the scene cull left out, for
//! [`PARK_AFTER_FRAMES`] puts its `Mesh3d` down, leaving every Bevy per-`Mesh3d` sweep, and picks it
//! up on the frame it is drawn again. This runs after the scene's culls and before the model walk:
//! a part of a body the cull keeps again has its mesh ahead of the walk, one its own [`Visibility`]
//! hid is owed to the walk ([`ShownParts::owe`]), and any parked part the walk leaves to the draws
//! takes its mesh up behind it ([`super::take_up_shown`]). The `Mesh3d` is back before specialization and
//! the views' fill: inserted after the fill on a visible entity, it trips Bevy's
//! `specialize_material_meshes` tick unwrap. A placed doodad's own cull parks nothing, as it moves
//! with every turn of the camera, but its keeping a parked one picks the mesh up. Parts on a render
//! layer of their own (a portrait booth's, whose bake window is four frames) never park.

use std::any::TypeId;

use bevy::camera::visibility::VisibilityClass;
use bevy::ecs::world::EntityWorldMut;
use bevy::prelude::*;

use super::ModelPart;
use crate::scene_draw::ShownParts;
use crate::scene_list::{SceneCast, SceneKept};

/// Consecutive hidden frames before a part parks, half a second at 60 Hz, so a glance costs
/// nothing. Performance deviation: 12340 keeps a culled model's batches in place, as its culls and
/// draws walk only what they list (`0x821c7f`).
const PARK_AFTER_FRAMES: u16 = 30;

/// The mesh a parked part put down, restored verbatim on unpark.
/// A table column on purpose: the parked parts (most of a city's, ~18k at Dalaran) sit in tables
/// of their own, so a per-part pass that has no business with them filters them out per table, not
/// per row. The 30-frame hysteresis keeps the table moves rare.
#[derive(Component)]
pub struct ParkedMesh(pub Handle<Mesh>);

/// Parks the long-hidden and unparks the shown. Only flips are read (a city holds ~25k parts): a
/// part whose own [`Visibility`] moved, or that hangs under a node whose did or whose cull's
/// verdict did, is judged up its live chain; a hide stamps its run and queues the deadline, which
/// parks the part if it is still hidden under that stamp. The stamps are kept here and not on the
/// parts, whose glances then move nothing between tables. A parked one its own hide keeps down is
/// owed to the walk, which passed over what changed on it while its body was away. A part despawned
/// before these commands apply has nothing to park, so they skip it.
#[allow(clippy::type_complexity)]
pub(super) fn park_hidden_parts(
    mut commands: Commands,
    mut run: Local<u32>,
    mut due: Local<std::collections::VecDeque<(Entity, u32)>>,
    mut flipped: Local<Vec<Entity>>,
    // The run each unparked hidden part went hidden on (its own or an ancestor's verdict).
    mut hidden: Local<bevy::ecs::entity::EntityHashMap<u32>>,
    moved: Query<
        Entity,
        (
            With<ModelPart>,
            Or<(Changed<Visibility>, Added<ModelPart>, Changed<ChildOf>)>,
            Without<crate::scene_list::FrameSceneMember>,
        ),
    >,
    nodes: Query<
        (Entity, &Children),
        (
            Without<ModelPart>,
            Or<(Changed<Visibility>, Changed<SceneKept>, Changed<SceneCast>)>,
        ),
    >,
    children: Query<&Children>,
    scene: crate::scene_draw::SceneShown,
    mut shown: ResMut<ShownParts>,
    // A parked batch whose own cull moved: a placed doodad's.
    judged: Query<(Entity, &SceneKept), (With<ParkedMesh>, With<ModelPart>, Changed<SceneKept>)>,
    parts: Query<
        (Has<ParkedMesh>, Option<&Mesh3d>),
        (
            With<ModelPart>,
            Without<bevy::camera::visibility::RenderLayers>,
        ),
    >,
) {
    *run += 1;
    let now = *run;
    flipped.clear();
    flipped.extend(&moved);
    for (node, _) in &nodes {
        flipped.extend(children.iter_descendants(node));
    }
    flipped.sort_unstable();
    flipped.dedup();
    for &entity in flipped.iter() {
        let Ok((parked, _)) = parts.get(entity) else {
            continue; // a joint or an effect, no part
        };
        if scene.batch_posed(entity) {
            // Its count starts again at the next hide.
            hidden.remove(&entity);
            if parked {
                commands.entity(entity).queue_silenced(take_up_mesh);
            }
            continue;
        }
        if parked {
            shown.owe(entity);
            continue;
        }
        // Hidden already: another node of its chain moved.
        if hidden.contains_key(&entity) {
            continue;
        }
        hidden.insert(entity, now);
        due.push_back((entity, now + u32::from(PARK_AFTER_FRAMES) - 1));
    }
    // A parked doodad the cull keeps is in range: it draws this frame, off the walk that follows.
    // Its count starts anew, should the walk find another reason to hide it.
    for (entity, kept) in &judged {
        if !kept.0 || scene.batch_posed(entity) {
            continue; // left out, or taken up above
        }
        if let Ok((true, _)) = parts.get(entity) {
            commands.entity(entity).queue_silenced(take_up_mesh);
            hidden.insert(entity, now);
            due.push_back((entity, now + u32::from(PARK_AFTER_FRAMES) - 1));
        }
    }
    while let Some(&(entity, at)) = due.front() {
        if at > now {
            break;
        }
        due.pop_front();
        if hidden
            .get(&entity)
            .is_none_or(|since| since + u32::from(PARK_AFTER_FRAMES) - 1 != at)
        {
            continue; // shown since, or re-hidden under a later stamp
        }
        hidden.remove(&entity);
        let Ok((_, mesh)) = parts.get(entity) else {
            continue; // despawned
        };
        if scene.batch_posed(entity) {
            continue;
        }
        if let Some(mesh) = mesh {
            commands
                .entity(entity)
                .try_insert(ParkedMesh(mesh.0.clone()))
                .try_remove::<Mesh3d>();
        }
    }
}

/// Gives a parked part its mesh back, and its count starts again at the next hide.
pub(super) fn take_up_mesh(mut part: EntityWorldMut) {
    let Some(parked) = part.take::<ParkedMesh>() else {
        return;
    };
    part.insert(Mesh3d(parked.0));
    // Bevy's `Mesh3d` add hook pushes a `VisibilityClass` entry on every re-add and a view lists an
    // entity once per entry, so each cycle would draw the part once more.
    dedup_visibility_class(part);
}

/// Leaves one entry per class in an entity's [`VisibilityClass`].
fn dedup_visibility_class(mut e: EntityWorldMut) {
    if let Some(mut class) = e.get_mut::<VisibilityClass>() {
        let mut seen: Vec<TypeId> = Vec::with_capacity(class.len());
        class.retain(|t| {
            if seen.contains(t) {
                false
            } else {
                seen.push(*t);
                true
            }
        });
    }
}

/// `WOW_NO_MESH_PARK=1` turns parking off.
pub(super) fn enabled() -> bool {
    std::env::var_os("WOW_NO_MESH_PARK").is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn world() -> (World, Entity) {
        let mut w = World::new();
        let e = w
            .spawn((
                ModelPart {
                    kind: super::super::ModelKind::Doodad,
                    blend: benilla_formats::ModelBlend::Opaque,
                },
                Mesh3d(Handle::default()),
                Visibility::Hidden,
            ))
            .id();
        (w, e)
    }

    /// One system across a test's runs: its counter and deadline queue are `Local`s.
    struct Parker(Box<dyn System<In = (), Out = ()>>);

    impl Parker {
        fn new(w: &mut World) -> Self {
            let mut sys: Box<dyn System<In = (), Out = ()>> =
                Box::new(IntoSystem::into_system(park_hidden_parts));
            w.init_resource::<ShownParts>();
            sys.initialize(w);
            Self(sys)
        }

        fn run(&mut self, w: &mut World, n: usize) {
            for _ in 0..n {
                self.0.run((), w).unwrap();
                self.0.apply_deferred(w);
            }
        }

        /// One run whose commands apply after `e` is despawned, as when a step between this
        /// system and the next sync point removes the model.
        fn run_then_despawn(&mut self, w: &mut World, e: Entity) {
            self.0.run_without_applying_deferred((), w).unwrap();
            w.despawn(e);
            self.0.apply_deferred(w);
        }
    }

    /// The stamp, the park and the unpark each skip a part despawned before they apply.
    #[test]
    fn a_part_despawned_before_its_commands_apply_is_skipped() {
        let (mut w, e) = world();
        Parker::new(&mut w).run_then_despawn(&mut w, e);

        let (mut w, e) = world();
        let mut p = Parker::new(&mut w);
        p.run(&mut w, PARK_AFTER_FRAMES as usize - 1);
        p.run_then_despawn(&mut w, e);

        let (mut w, e) = world();
        let mut p = Parker::new(&mut w);
        p.run(&mut w, PARK_AFTER_FRAMES as usize);
        assert!(w.entity(e).contains::<ParkedMesh>(), "parked");
        w.entity_mut(e).insert(Visibility::Inherited);
        p.run_then_despawn(&mut w, e);
    }

    #[test]
    fn a_part_parks_after_the_hysteresis_and_unparks_when_shown() {
        let (mut w, e) = world();
        let mut p = Parker::new(&mut w);
        p.run(&mut w, PARK_AFTER_FRAMES as usize - 1);
        assert!(w.entity(e).contains::<Mesh3d>(), "not yet");
        p.run(&mut w, 1);
        assert!(!w.entity(e).contains::<Mesh3d>(), "parked");
        assert!(w.entity(e).contains::<ParkedMesh>());
        w.entity_mut(e).insert(Visibility::Inherited);
        p.run(&mut w, 1);
        assert!(
            w.entity(e).contains::<Mesh3d>(),
            "unparked on the shown frame"
        );
        assert!(!w.entity(e).contains::<ParkedMesh>());
    }

    /// A model frame's hidden part is its scene's to park, never the world's: the world's parker
    /// takes its mesh from a hidden world part and leaves the frame's.
    #[test]
    fn the_worlds_parker_leaves_a_frame_scenes_part() {
        let (mut w, world) = world();
        let frame = w
            .spawn((
                ModelPart {
                    kind: super::super::ModelKind::Doodad,
                    blend: benilla_formats::ModelBlend::Opaque,
                },
                Mesh3d(Handle::default()),
                Visibility::Hidden,
                crate::scene_list::FrameSceneMember,
            ))
            .id();
        let mut p = Parker::new(&mut w);
        p.run(&mut w, PARK_AFTER_FRAMES as usize);
        assert!(
            w.entity(world).contains::<ParkedMesh>(),
            "the world's parks"
        );
        assert!(
            w.entity(frame).contains::<Mesh3d>(),
            "the frame's keeps its mesh"
        );
        assert!(!w.entity(frame).contains::<ParkedMesh>());
    }

    /// Only flips are written: a part hidden for good is parked once, however long it stays.
    #[test]
    fn a_still_hidden_part_is_written_once() {
        let (mut w, e) = world();
        let mut p = Parker::new(&mut w);
        p.run(&mut w, PARK_AFTER_FRAMES as usize);
        let parked = w.entity(e).get_ref::<ParkedMesh>().unwrap().last_changed();
        p.run(&mut w, PARK_AFTER_FRAMES as usize * 2);
        assert_eq!(
            w.entity(e).get_ref::<ParkedMesh>().unwrap().last_changed(),
            parked,
            "a still hidden part was rewritten"
        );
    }

    /// The world registers the `Mesh3d` hook and required component as Bevy's plugin does.
    #[test]
    fn an_unparked_part_keeps_one_visibility_class_entry() {
        let mut w = World::new();
        w.register_required_components::<Mesh3d, VisibilityClass>();
        w.register_component_hooks::<Mesh3d>()
            .on_add(bevy::camera::visibility::add_visibility_class::<Mesh3d>);
        let e = w
            .spawn((
                ModelPart {
                    kind: super::super::ModelKind::Doodad,
                    blend: benilla_formats::ModelBlend::Blend,
                },
                Mesh3d(Handle::default()),
                Visibility::Hidden,
            ))
            .id();
        assert_eq!(w.entity(e).get::<VisibilityClass>().unwrap().len(), 1);
        let mut p = Parker::new(&mut w);
        p.run(&mut w, PARK_AFTER_FRAMES as usize);
        assert!(!w.entity(e).contains::<Mesh3d>(), "parked");
        w.entity_mut(e).insert(Visibility::Inherited);
        p.run(&mut w, 1);
        assert!(w.entity(e).contains::<Mesh3d>(), "unparked");
        assert_eq!(
            w.entity(e).get::<VisibilityClass>().unwrap().len(),
            1,
            "the re-added Mesh3d's hook pushed a second class entry — the part draws twice"
        );
    }

    /// A body the scene cull leaves out (`0x793205`) parks its batches after the same hysteresis,
    /// and the cull keeping it again gives them back on that run.
    #[test]
    fn a_culled_bodys_batches_park_and_come_back_with_its_cull() {
        use crate::scene_list::SceneKept;
        let (mut w, e) = world();
        let root = w.spawn((Visibility::Inherited, SceneKept(false))).id();
        w.entity_mut(e)
            .insert((Visibility::Inherited, ChildOf(root)));
        let mut p = Parker::new(&mut w);
        p.run(&mut w, PARK_AFTER_FRAMES as usize - 1);
        assert!(w.entity(e).contains::<Mesh3d>(), "not yet");
        p.run(&mut w, 1);
        assert!(!w.entity(e).contains::<Mesh3d>(), "parked");
        w.entity_mut(root).insert(SceneKept(true));
        p.run(&mut w, 1);
        assert!(w.entity(e).contains::<Mesh3d>(), "kept: back that run");
    }

    /// A placed doodad's cull (`0x799980`) leaves its batches in place: its own verdict is on them,
    /// and they park by the draw's hides alone.
    #[test]
    fn a_placed_doodads_cull_alone_parks_nothing() {
        use crate::scene_list::SceneKept;
        let (mut w, e) = world();
        w.entity_mut(e)
            .insert((Visibility::Inherited, SceneKept(false)));
        let mut p = Parker::new(&mut w);
        p.run(&mut w, PARK_AFTER_FRAMES as usize + 5);
        assert!(w.entity(e).contains::<Mesh3d>());
    }

    /// A parked doodad its cull keeps again (`0x799980`) has its mesh that run, ahead of the walk
    /// that shows it; one left out stays parked, and one the walk goes on hiding parks again.
    #[test]
    fn a_parked_doodad_the_cull_keeps_has_its_mesh_that_run() {
        use crate::scene_list::SceneKept;
        let (mut w, e) = world();
        w.entity_mut(e).insert(SceneKept(false));
        let mut p = Parker::new(&mut w);
        p.run(&mut w, PARK_AFTER_FRAMES as usize);
        assert!(!w.entity(e).contains::<Mesh3d>(), "parked");
        w.entity_mut(e).insert(SceneKept(false));
        p.run(&mut w, 1);
        assert!(!w.entity(e).contains::<Mesh3d>(), "left out: parked still");
        w.entity_mut(e).insert(SceneKept(true));
        p.run(&mut w, 1);
        assert!(w.entity(e).contains::<Mesh3d>(), "kept: back that run");
        p.run(&mut w, PARK_AFTER_FRAMES as usize);
        assert!(!w.entity(e).contains::<Mesh3d>(), "hidden still: parked");
    }

    #[test]
    fn a_glance_never_parks() {
        let (mut w, e) = world();
        let mut p = Parker::new(&mut w);
        p.run(&mut w, 10);
        w.entity_mut(e).insert(Visibility::Inherited);
        p.run(&mut w, 1);
        w.entity_mut(e).insert(Visibility::Hidden);
        p.run(&mut w, 10);
        assert!(w.entity(e).contains::<Mesh3d>(), "the count restarted");
    }
}
