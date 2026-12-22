//! Parking hidden world submeshes: a model part hidden for [`PARK_AFTER_FRAMES`] puts its `Mesh3d`
//! down, leaving every Bevy per-`Mesh3d` sweep, and picks it up once its root is shown again.
//! This runs in `Update` on last frame's verdict, so a re-shown part draws a frame after its
//! election but its `Mesh3d` is back before specialization and the views' fill: inserted
//! after the fill on a visible entity, it trips Bevy's `specialize_material_meshes`
//! tick unwrap. Parts on a render layer of their own (a portrait booth's, whose bake window is
//! four frames) never park.

use std::any::TypeId;

use bevy::camera::visibility::VisibilityClass;
use bevy::ecs::world::EntityWorldMut;
use bevy::prelude::*;

use super::ModelPart;

/// Consecutive hidden frames before a part parks, half a second at 60 Hz, so a glance costs
/// nothing. Performance deviation: 12340 keeps a culled model's batches in place, as its culls and
/// draws walk only what they list.
const PARK_AFTER_FRAMES: u16 = 30;

/// The mesh a parked part put down, restored verbatim on unpark.
/// A table column on purpose: the parked parts (most of a city's, ~18k at Dalaran) sit in tables
/// of their own, so a per-part pass that has no business with them filters them out per table, not
/// per row. The 30-frame hysteresis keeps the table moves rare.
#[derive(Component)]
pub struct ParkedMesh(pub Handle<Mesh>);

/// The run on which this part last went hidden (its own or an ancestor's verdict).
#[derive(Component)]
pub struct HiddenSince(pub u32);

/// Parks the long-hidden and unparks the shown. Only flips are read (a city holds ~25k parts): a
/// part whose own [`Visibility`] moved, or that hangs under a node whose did, is judged up its
/// live chain; a hide stamps its run and queues the deadline, which parks the part if it is still
/// hidden under that stamp. A part despawned before these commands apply has nothing to park, so
/// they skip it.
#[allow(clippy::type_complexity)]
pub(super) fn park_hidden_parts(
    mut commands: Commands,
    mut run: Local<u32>,
    mut due: Local<std::collections::VecDeque<(Entity, u32)>>,
    mut flipped: Local<Vec<Entity>>,
    moved: Query<
        Entity,
        (
            With<ModelPart>,
            Or<(Changed<Visibility>, Added<ModelPart>, Changed<ChildOf>)>,
        ),
    >,
    nodes: Query<(Entity, &Children), (Without<ModelPart>, Changed<Visibility>)>,
    children: Query<&Children>,
    shown: crate::scene_draw::Shown,
    mut parts: Query<
        (
            Option<&mut HiddenSince>,
            Option<&ParkedMesh>,
            Option<&Mesh3d>,
        ),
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
        let Ok((since, parked, _)) = parts.get_mut(entity) else {
            continue; // a joint or an effect, no part
        };
        if shown.get(entity) {
            if let Some(parked) = parked {
                commands
                    .entity(entity)
                    .try_insert(Mesh3d(parked.0.clone()))
                    .try_remove::<ParkedMesh>()
                    // Bevy's `Mesh3d` add hook pushes a `VisibilityClass` entry on every re-add
                    // and a view lists an entity once per entry, so each cycle would
                    // draw the part once more; dedup after the hook has run.
                    .queue_silenced(dedup_visibility_class);
            }
            // Its count starts again at the next hide.
            if since.is_some() {
                commands.entity(entity).try_remove::<HiddenSince>();
            }
            continue;
        }
        // Hidden already: another node of its chain moved.
        if since.is_some() {
            continue;
        }
        commands.entity(entity).try_insert(HiddenSince(now));
        due.push_back((entity, now + u32::from(PARK_AFTER_FRAMES) - 1));
    }
    while let Some(&(entity, at)) = due.front() {
        if at > now {
            break;
        }
        due.pop_front();
        let Ok((Some(since), _, mesh)) = parts.get(entity) else {
            continue; // despawned, or shown since
        };
        if since.0 + u32::from(PARK_AFTER_FRAMES) - 1 != at || shown.get(entity) {
            continue; // re-hidden under a later stamp, or shown since
        }
        if let Some(mesh) = mesh {
            commands
                .entity(entity)
                .try_insert(ParkedMesh(mesh.0.clone()))
                .try_remove::<Mesh3d>();
        }
    }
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

    /// Only flips are written: a part hidden for good is stamped once, however long it stays.
    #[test]
    fn a_still_hidden_part_is_written_once() {
        let (mut w, e) = world();
        let mut p = Parker::new(&mut w);
        p.run(&mut w, 1);
        let stamped = w.entity(e).get_ref::<HiddenSince>().unwrap().last_changed();
        p.run(&mut w, PARK_AFTER_FRAMES as usize * 2);
        assert!(w.entity(e).contains::<ParkedMesh>(), "parked");
        assert_eq!(
            w.entity(e).get_ref::<HiddenSince>().unwrap().last_changed(),
            stamped,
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
