//! The depth-prime twin: the reference's `M2UseZFill` ("z-fill transparent objects", default on).
//! For a translucent instance (`0 < A < 1`: stealth, the appear and despawn ramps, the self-avatar
//! feather) its collector clones each z-writing mesh command into a twin drawn first (comparator
//! key `cmd+0x08` descending in the instance's tie), colour masked off, blend off, z-write on, so
//! overlapping parts blend as one layer, not `0.3` over `0.3`. [`sync_zfill_twins`] keeps such a
//! twin child, sharing mesh, transform and tag, on each fadeable part while its `MeshTag` alpha is
//! translucent.
//!
//! Deviation: the reference twins every translucent command, authored-blend glass included; here
//! twins exist only during an instance alpha episode, and on a unit's, an item's or an effect's solid
//! batch whose own alpha is partial, so the authored-blend looks at rest are untouched.
//!
//! Deviation: Bevy sorts per entity, so twins lead by a fixed −8 yd sort bias
//! ([`crate::model_render::ZFILL_SORT_BIAS`]) instead of by the instance's sort-key tie;
//! transparent content within that window behind a fading body is depth-clipped where the body
//! covers it, for the episode.

use bevy::camera::visibility::RenderLayers;
use bevy::mesh::MeshTag;
use bevy::prelude::*;

use crate::model_fade::{AlphaTwin, FadeMaterials};

/// On a fadeable part: its live twin, present exactly while the part draws translucent.
#[derive(Component)]
// Sparse: it comes and goes with each fade, and a column would move the part between tables.
#[component(storage = "SparseSet")]
pub(crate) struct ZfillTwin(Entity);

/// On a twin: the part it primes, and the marker that keeps twins out of part queries.
#[derive(Component)]
pub(crate) struct ZfillTwinOf(Entity);

/// One fadeable part as [`sync_zfill_twins`] sees it: twin material, live tag, mesh, and its twin
/// if it has one.
type ZfillParts<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        Option<&'static FadeMaterials>,
        Option<&'static AlphaTwin>,
        &'static MeshTag,
        &'static Mesh3d,
        Option<&'static ZfillTwin>,
        // A booth part's own render layer, which its twin must copy to prime the booth's view.
        Option<&'static RenderLayers>,
        // The batch's own alpha, which its material can hold in place of the tag.
        Option<&'static crate::doodad_anim::MatAnim>,
    ),
    (
        Without<ZfillTwinOf>,
        Or<(With<FadeMaterials>, With<AlphaTwin>)>,
        Or<(
            Changed<MeshTag>,
            Changed<crate::doodad_anim::MatAnim>,
            Changed<Mesh3d>,
            Added<FadeMaterials>,
            Added<AlphaTwin>,
            With<ZfillTwin>,
        )>,
    ),
>;

#[allow(clippy::type_complexity)] // the part and twin queries, disjoint by marker
pub(crate) fn sync_zfill_twins(
    mut commands: Commands,
    parts: ZfillParts,
    mut twins: Query<
        (Entity, &ZfillTwinOf, &mut MeshTag, &mut Mesh3d),
        (Without<FadeMaterials>, Without<AlphaTwin>),
    >,
    parked: Query<
        (),
        (
            Or<(With<FadeMaterials>, With<AlphaTwin>)>,
            With<crate::model_render::park::ParkedMesh>,
        ),
    >,
) {
    for (part, fm, own, tag, mesh, twin, layers, anim) in &parts {
        let zfill = fm.map_or_else(|| own.and_then(|o| o.zfill.as_ref()), |f| f.zfill.as_ref());
        let Some(mat) = zfill else {
            continue; // no-z-write, Mod or Mod2x batch: the reference's own twin gate
        };
        let active = crate::mesh_tag::translucent(tag.0)
            || anim.is_some_and(|a| crate::model_render::is_partial_alpha(a.current));
        match twin {
            None if active => {
                let mut twin = commands.spawn((
                    Mesh3d(mesh.0.clone()),
                    MeshMaterial3d(mat.clone()),
                    MeshTag(tag.0),
                    Transform::IDENTITY,
                    ZfillTwinOf(part),
                    ChildOf(part),
                ));
                if let Some(layers) = layers {
                    twin.insert(layers.clone());
                }
                let t = twin.id();
                commands.entity(part).insert(ZfillTwin(t));
                trace("arm", part, tag.0);
            }
            Some(t) if !active => {
                commands.entity(t.0).despawn();
                commands.entity(part).remove::<ZfillTwin>();
                trace("release", part, tag.0);
            }
            _ => {}
        }
    }
    for (twin, of, mut tag, mut mesh) in &mut twins {
        // Mirroring the part's tag and mesh keeps the rig slot right across a redress or reslot.
        let Ok((_, _, _, ptag, pmesh, ..)) = parts.get(of.0) else {
            // A parked part has put its mesh down and draws nothing, so its twin goes with it, or
            // a body parked mid-fade keeps one per part; the unpark re-arms it if the fade runs on.
            if parked.contains(of.0) {
                commands.entity(twin).despawn();
                commands.entity(of.0).remove::<ZfillTwin>();
                trace("park", of.0, tag.0);
            }
            continue; // else the part is going away; the child despawns with it
        };
        if tag.0 != ptag.0 {
            tag.0 = ptag.0;
        }
        if mesh.0 != pmesh.0 {
            mesh.0 = pmesh.0.clone();
        }
    }
}

/// Trace tag `zfl` (`WOW_MOVE_TRACE=<path>`): one line per twin arm or release.
fn trace(what: &str, part: Entity, tag: u32) {
    if !benilla_assets::trace::enabled() {
        return;
    }
    benilla_assets::trace::line("zfl", &format!("{what} part={part} tag={tag:#010x}"));
}

/// The depth-prime lane's registration.
pub fn plugin(app: &mut App) {
    // PostUpdate, after every Update-side tag writer, so a twin arms on its episode's first frame.
    // The render's depth prime (`0x4f8ea0`).
    app.add_systems(
        PostUpdate,
        sync_zfill_twins
            // Ahead of Bevy's bounds and mesh-change marks, which take the twin's mesh this frame.
            .before(bevy::camera::visibility::VisibilitySystems::CalculateBounds)
            .before(bevy::mesh::mark_3d_meshes_as_changed_if_their_assets_changed)
            .in_set(crate::schedule::WorldWork::Render),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_render::park::ParkedMesh;

    /// A part parked mid-fade (a body that faded in out of view) drops its twin, and unparking it
    /// while still translucent arms a fresh one.
    #[test]
    fn a_parked_part_keeps_no_twin_and_rearms_on_unpark() {
        let mut app = App::new();
        app.add_systems(Update, sync_zfill_twins);
        let part = app
            .world_mut()
            .spawn((
                FadeMaterials {
                    cutout: Handle::default(),
                    blend: Handle::default(),
                    bake_blend: None,
                    zfill: Some(Handle::default()),
                    always_transparent: false,
                    instance_alpha: 1.0,
                },
                MeshTag(crate::mesh_tag::with_alpha(0, 0.5)),
                Mesh3d(Handle::default()),
            ))
            .id();
        let twins = |app: &mut App| {
            app.world_mut()
                .query::<&ZfillTwinOf>()
                .iter(app.world())
                .count()
        };
        app.update();
        assert_eq!(twins(&mut app), 1, "mid-fade: armed");

        let mesh = app.world_mut().entity_mut(part).take::<Mesh3d>().unwrap();
        app.world_mut().entity_mut(part).insert(ParkedMesh(mesh.0));
        app.update();
        assert_eq!(twins(&mut app), 0, "parked: the twin goes with the mesh");
        assert!(app.world().entity(part).get::<ZfillTwin>().is_none());

        let parked = app
            .world_mut()
            .entity_mut(part)
            .take::<ParkedMesh>()
            .unwrap();
        app.world_mut().entity_mut(part).insert(Mesh3d(parked.0));
        app.update();
        assert_eq!(twins(&mut app), 1, "unparked mid-fade: re-armed");
    }

    #[test]
    fn the_twin_arms_exactly_on_the_translucent_band() {
        use crate::mesh_tag;
        assert!(!mesh_tag::translucent(0), "untagged ⇒ opaque, no twin");
        assert!(
            !mesh_tag::translucent(mesh_tag::with_alpha(0, 1.0)),
            "opaque ramp end: released"
        );
        for alpha in [0.02, 0.3, 0.5, 0.9] {
            assert!(
                mesh_tag::translucent(mesh_tag::with_alpha(0, alpha)),
                "mid-ramp {alpha} must arm the twin"
            );
        }
        // `alpha_bits` floors a non-positive alpha at 1, still armed: in the reference only A ≤ 0
        // culls the batch, and that never reaches a tag.
        assert!(mesh_tag::translucent(mesh_tag::with_alpha(0, 0.0)));
        // The standalone flag bits are not payload: a highlighted-but-untagged instance is opaque.
        assert!(!mesh_tag::translucent(mesh_tag::HIGHLIGHT_BIT));
        // A highlighted mid-ramp instance still arms.
        assert!(mesh_tag::translucent(
            mesh_tag::with_alpha(0, 0.3) | mesh_tag::HIGHLIGHT_BIT
        ));
    }

    #[test]
    fn change_filtered_parts_arm_and_retire_on_tag_transitions() {
        let mut app = App::new();
        app.add_systems(Update, sync_zfill_twins);
        let part = app
            .world_mut()
            .spawn((
                FadeMaterials {
                    cutout: Handle::default(),
                    blend: Handle::default(),
                    bake_blend: None,
                    zfill: Some(Handle::default()),
                    always_transparent: false,
                    instance_alpha: 1.0,
                },
                MeshTag(0),
                Mesh3d(Handle::default()),
            ))
            .id();
        let twins = |app: &mut App| {
            app.world_mut()
                .query::<&ZfillTwinOf>()
                .iter(app.world())
                .count()
        };
        app.update();
        app.update();
        assert_eq!(twins(&mut app), 0, "steady opaque part carries no twin");

        // Transition opaque -> translucent arms a twin even after steady frames.
        app.world_mut()
            .entity_mut(part)
            .get_mut::<MeshTag>()
            .unwrap()
            .0 = crate::mesh_tag::with_alpha(0, 0.5);
        app.update();
        assert_eq!(twins(&mut app), 1, "translucent tag change arms twin");

        // Steady translucent keeps the twin in sync.
        app.update();
        assert_eq!(twins(&mut app), 1, "steady translucent keeps twin");

        // Transition back to opaque retires the twin.
        app.world_mut()
            .entity_mut(part)
            .get_mut::<MeshTag>()
            .unwrap()
            .0 = 0;
        app.update();
        assert_eq!(twins(&mut app), 0, "return to opaque retires twin");
    }
}
