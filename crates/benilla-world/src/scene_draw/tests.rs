//! The fills over the culls' answers, kind by kind.

use super::*;
use bevy::camera::primitives::{Aabb, CascadesFrusta};
use bevy::camera::visibility::{
    add_visibility_class, CascadesVisibleEntities, RenderLayers, VisibilityClass, VisibleEntities,
};
use bevy::light::NotShadowCaster;

use crate::model_render::{ModelKind, ModelPart};
use crate::scene_list::SceneKept;
use crate::view::WorldCamera;
use crate::wmo_portal::{CameraInteriorClaim, WmoGroupVis};

use crate::scene_list::tests::{built_queries, camera_at, terrain_chunk};
use crate::terrain_stream::{FacetMap, FacetModels};
use crate::wmo_portal::WmoPortalInstance;
use benilla_assets::coords::wow_to_bevy;
use benilla_assets::WmoModel;

struct NoModels;
impl FacetModels for NoModels {
    fn m2(&self, _: &str) -> Option<std::sync::Arc<benilla_movement::doodad::Model>> {
        None
    }
    fn wmo(&self, _: &str) -> Option<&WmoModel> {
        None
    }
}

/// In the view of [`scene`]'s camera, behind it, and to its side.
const AHEAD: [f32; 3] = [110.0, 90.0, 1.0];
const BEHIND: [f32; 3] = [0.0, 90.0, 1.0];

/// The fills over one world camera at WoW `[50, 90, 1]` facing +X, one chunk of terrain in its
/// view walked by the frame's own chunk cull.
fn scene() -> (App, Entity) {
    let mut app = App::new();
    app.add_plugins(TaskPoolPlugin::default());
    plugin(&mut app);
    app.init_resource::<Assets<WmoModel>>()
        .init_resource::<CameraInteriorClaim>()
        // As Bevy's visibility plugin registers the meshes.
        .register_required_components::<Mesh3d, Visibility>()
        .register_required_components::<Mesh3d, VisibilityClass>()
        .world_mut()
        .register_component_hooks::<Mesh3d>()
        .on_add(add_visibility_class::<Mesh3d>);
    let mut map = FacetMap::new(false, |_, _| true);
    map.insert_tile(31, 31, &[terrain_chunk(12, 12)], &[], &[], None, &NoModels);
    let (global, frustum, _) = camera_at([50.0, 90.0, 1.0]);
    app.insert_resource(built_queries(&global, 1000.0, &map));
    app.insert_resource(map);
    let camera = app
        .world_mut()
        .spawn((Camera::default(), WorldCamera, Projection::default()))
        .insert((global, frustum))
        .id();
    (app, camera)
}

fn cube() -> (Mesh3d, Aabb) {
    (Mesh3d::default(), Aabb::from_min_max(-Vec3::ONE, Vec3::ONE))
}

fn at(wow: [f32; 3]) -> GlobalTransform {
    GlobalTransform::from_translation(wow_to_bevy(wow))
}

fn part(kind: ModelKind) -> ModelPart {
    ModelPart {
        kind,
        blend: benilla_formats::ModelBlend::Opaque,
    }
}

fn listed(app: &App, view: Entity, entity: Entity) -> bool {
    app.world()
        .get::<VisibleEntities>(view)
        .expect("a view")
        .get(std::any::TypeId::of::<Mesh3d>())
        .contains(&entity)
}

fn flagged(app: &App, entity: Entity) -> bool {
    app.world()
        .get::<ViewVisibility>(entity)
        .expect("a drawable")
        .get()
}

/// Every kind the scene draws reaches the world view's list and its draw flag when the culls
/// keep it, and none does when they do not: a map chunk by the render-chunk list
/// (`0x799e80`-`0x799ee2`), a doodad's, a unit's and a GameObject's batch by its model's
/// verdict, a building's by its group's (`0x79a160`), and liquid, horizon and sky by their own
/// culls' hide and their box.
#[test]
fn every_kind_the_culls_keep_reaches_the_visible_list_and_no_other_does() {
    let (mut app, camera) = scene();
    let chunk = {
        let queries = app.world().resource::<OcclusionQueries>();
        assert!(queries.walked(), "the chunk cull ran");
        queries.render_chunks()[0]
    };
    let group = |lo: [f32; 3], hi: [f32; 3]| benilla_assets::WmoGroupNav {
        flags: 0x8,
        bbox_min: lo,
        bbox_max: hi,
        ref_start: 0,
        ref_count: 0,
        area_table_id: 0,
        fog_indices: [0; 4],
        group_liquid: benilla_formats::NO_GROUP_LIQUID,
    };
    let world = app.world_mut();
    let handle = world.resource_mut::<Assets<WmoModel>>().add(WmoModel {
        group_nav: vec![
            group([105.0, 85.0, 0.0], [115.0, 95.0, 5.0]),
            group([-10.0, 85.0, 0.0], [0.0, 95.0, 5.0]),
        ],
        ..Default::default()
    });
    let building = world
        .spawn(WmoPortalInstance {
            handle,
            world_from_local: bevy::math::Affine3A::IDENTITY,
            name_set: 0,
            visible: vec![true; 2],
            interior_fog: vec![false; 2],
            liquid_visited: vec![false; 2],
            views: Vec::new(),
            flooded: vec![None; 2],
        })
        .id();
    let in_group = |g: u16| WmoGroupVis {
        instance: building,
        groups: [g].into(),
    };
    let mut kept = Vec::new();
    let mut cut = Vec::new();
    let listed_cell = TerrainCell::of_chunk(chunk.chunk_x, chunk.chunk_y);
    let other_cell = TerrainCell {
        cell_x: listed_cell.cell_x + 1,
        ..listed_cell
    };
    // The box is no cell's cull: the unlisted cell's is in view, the listed one's is not.
    kept.push((
        "terrain",
        world.spawn((cube(), at(BEHIND), listed_cell)).id(),
    ));
    cut.push(("terrain", world.spawn((cube(), at(AHEAD), other_cell)).id()));
    let doodad = part(ModelKind::Doodad);
    kept.push(("doodad", world.spawn((cube(), at(AHEAD), doodad)).id()));
    cut.push((
        "doodad",
        world
            .spawn((cube(), at(AHEAD), doodad, SceneKept(false)))
            .id(),
    ));
    for (name, kind) in [
        ("unit", ModelKind::Creature),
        ("object", ModelKind::GameObject),
    ] {
        for keep in [true, false] {
            let root = world.spawn((Visibility::Inherited, SceneKept(keep))).id();
            let batch = world
                .spawn((cube(), at(AHEAD), part(kind), ChildOf(root)))
                .id();
            if keep { &mut kept } else { &mut cut }.push((name, batch));
        }
    }
    // A building's batch goes by its group, wherever its own box is.
    let wmo = part(ModelKind::Wmo);
    kept.push((
        "building",
        world.spawn((cube(), at(BEHIND), wmo, in_group(0))).id(),
    ));
    cut.push((
        "building",
        world.spawn((cube(), at(AHEAD), wmo, in_group(1))).id(),
    ));
    // Liquid, horizon, sky, spell effects, plates: a mesh of no other kind.
    kept.push(("other", world.spawn((cube(), at(AHEAD))).id()));
    cut.push(("other", world.spawn((cube(), at(BEHIND))).id()));
    cut.push((
        "hidden",
        world.spawn((cube(), at(AHEAD), Visibility::Hidden)).id(),
    ));
    app.update();
    for (name, entity) in &kept {
        assert!(listed(&app, camera, *entity), "a kept {name} is listed");
        assert!(flagged(&app, *entity), "a kept {name} is flagged drawn");
    }
    for (name, entity) in &cut {
        assert!(!listed(&app, camera, *entity), "a cut {name} is not listed");
        assert!(!flagged(&app, *entity), "a cut {name} is not flagged");
    }

    // The next frame's culls leave the doodad out: its flag falls with its list entry.
    let doodad = kept[1].1;
    app.world_mut().entity_mut(doodad).insert(SceneKept(false));
    app.update();
    assert!(!listed(&app, camera, doodad), "a doodad cut next frame");
    assert!(!flagged(&app, doodad), "its flag falls with it");
}

/// A sealed room clears the sort table (`0x79aa67`), its render-chunk list with it: no terrain
/// draws, though its box is in view. Before any scene render the box decides.
#[test]
fn a_sealed_room_draws_no_terrain() {
    let (mut app, camera) = scene();
    app.world_mut().resource_mut::<OcclusionQueries>().clear();
    let cell = TerrainCell {
        cell_x: 1,
        cell_y: 1,
    };
    let cell = app.world_mut().spawn((cube(), at(AHEAD), cell)).id();
    app.update();
    assert!(listed(&app, camera, cell), "no list yet: its box decides");
    app.insert_resource(SortPortalView {
        inside: true,
        view_depth: -1.0,
        ..default()
    });
    app.update();
    assert!(!listed(&app, camera, cell) && !flagged(&app, cell));
}

/// The listed cell's entity is found as cells come and go: a tile streamed in again takes the
/// place, and the old one's removal leaves it.
#[test]
fn a_cell_streamed_in_again_is_the_one_drawn() {
    let (mut app, camera) = scene();
    let chunk = app.world().resource::<OcclusionQueries>().render_chunks()[0];
    let cell = TerrainCell::of_chunk(chunk.chunk_x, chunk.chunk_y);
    let old = app.world_mut().spawn((cube(), at(AHEAD), cell)).id();
    let new = app.world_mut().spawn((cube(), at(AHEAD), cell)).id();
    app.world_mut().despawn(old);
    app.update();
    assert!(listed(&app, camera, new));
}

/// A layer view lists every shown subject of its own layer wherever it stands, and nothing of
/// the world's or another layer's, and the world view lists no layer's subject: a model frame
/// draws its whole scene (`0x823cb0`).
#[test]
fn a_layer_view_lists_its_own_subjects_alone() {
    let (mut app, camera) = scene();
    let world = app.world_mut();
    let layer = RenderLayers::layer(5);
    let booth = world
        .spawn((Camera::default(), layer.clone(), Transform::default()))
        .id();
    let dark = world
        .spawn((
            Camera {
                is_active: false,
                ..default()
            },
            layer.clone(),
        ))
        .id();
    let creature = part(ModelKind::Creature);
    let subject = world
        .spawn((cube(), at(BEHIND), creature, layer.clone()))
        .id();
    let hidden = world
        .spawn((cube(), at(AHEAD), layer, Visibility::Hidden))
        .id();
    let other = world
        .spawn((cube(), at(AHEAD), RenderLayers::layer(6)))
        .id();
    let scenery = world.spawn((cube(), at(AHEAD))).id();
    app.update();
    assert!(listed(&app, booth, subject) && flagged(&app, subject));
    assert!(!listed(&app, booth, hidden) && !flagged(&app, hidden));
    assert!(!listed(&app, booth, other) && !flagged(&app, other));
    assert!(!listed(&app, booth, scenery) && listed(&app, camera, scenery));
    assert!(!listed(&app, camera, subject));
    assert!(
        !listed(&app, dark, subject),
        "a view switched off fills no list"
    );
}

/// No candidate is gathered while no light casts on the world: a light that does not cast, or
/// one on a model frame's own layer, asks for none.
#[test]
fn casters_are_gathered_only_for_a_light_that_casts_on_the_world() {
    let (mut app, _) = scene();
    let unit = part(ModelKind::Creature);
    app.world_mut().spawn((cube(), at(AHEAD), unit));
    let light = app.world_mut().spawn(DirectionalLight::default()).id();
    let candidates = |app: &mut App| {
        app.update();
        app.world().resource::<casters::Casters>().from_world.len()
    };
    assert_eq!(candidates(&mut app), 0, "it lights alone");
    let casting = DirectionalLight {
        shadows_enabled: true,
        ..default()
    };
    app.world_mut()
        .entity_mut(light)
        .insert((casting, RenderLayers::layer(5)));
    assert_eq!(candidates(&mut app), 0, "a frame's own");
    app.world_mut().entity_mut(light).remove::<RenderLayers>();
    let muted = (cube(), at(AHEAD), unit, NotShadowCaster);
    app.world_mut().spawn(muted);
    app.world_mut().spawn((cube(), at(AHEAD), unit));
    assert_eq!(candidates(&mut app), 2, "both units, not the muted one");
}

/// A cascade's casters are the scene's shown batches that meet its frustum, whether the culls
/// kept them for the view or not: a unit off screen still throws its shadow into it.
#[test]
fn a_cascade_lists_a_shown_caster_the_view_left_out() {
    let (mut app, camera) = scene();
    let (_, frustum, _) = camera_at([50.0, 90.0, 1.0]);
    let world = app.world_mut();
    let mut frusta = CascadesFrusta::default();
    frusta.frusta.insert(camera, vec![frustum]);
    let light = world
        .spawn((
            DirectionalLight {
                shadows_enabled: true,
                ..default()
            },
            frusta,
        ))
        .id();
    let unit = part(ModelKind::Creature);
    let root = world.spawn((Visibility::Inherited, SceneKept(false))).id();
    let caster = world.spawn((cube(), at(AHEAD), unit, ChildOf(root))).id();
    let muted = world.spawn((cube(), at(AHEAD), unit, NotShadowCaster)).id();
    let hidden = world
        .spawn((cube(), at(AHEAD), unit, Visibility::Hidden))
        .id();
    let outside = world.spawn((cube(), at([110.0, 900.0, 1.0]), unit)).id();
    app.update();
    assert!(flagged(&app, light), "the renderer reads the shown light");
    let lists = app
        .world()
        .get::<CascadesVisibleEntities>(light)
        .expect("a light");
    let casters = &lists.entities[&camera][0].entities;
    assert!(casters.contains(&caster) && !listed(&app, camera, caster));
    assert!(flagged(&app, caster), "the renderer extracts it");
    assert!(!casters.contains(&muted));
    assert!(!casters.contains(&hidden));
    assert!(!casters.contains(&outside));
}

/// One read of the shared verdict folds the hides and the culls up the chain: a culled body's
/// batches are not drawn, one a shadow map takes is still posed, and a hidden parent hides.
#[test]
fn a_verdict_folds_the_chains_hides_and_culls() {
    use crate::scene_list::SceneCast;
    let mut world = World::new();
    let mut under = |own: Visibility, kept: bool, cast: bool| {
        let root = world.spawn((own, SceneKept(kept), SceneCast(cast))).id();
        let joint = world.spawn((Visibility::Inherited, ChildOf(root))).id();
        world.spawn((Visibility::Inherited, ChildOf(joint))).id()
    };
    let kept = under(Visibility::Inherited, true, false);
    let out = under(Visibility::Inherited, false, false);
    let cast = under(Visibility::Inherited, false, true);
    let hidden = under(Visibility::Hidden, true, true);
    let mut read = bevy::ecs::system::SystemState::<SceneShown>::new(&mut world);
    let scene = read.get(&world);
    let of = |e| {
        (
            scene.shown(e),
            scene.kept(e),
            scene.drawn(e),
            scene.posed(e),
        )
    };
    assert_eq!(of(kept), (true, true, true, true));
    assert_eq!(of(out), (true, false, false, false));
    assert_eq!(of(cast), (true, false, false, true));
    assert_eq!(of(hidden), (false, true, false, false));
}

/// A walk reads each body once however many batches ask, and the next walk reads it anew.
#[test]
fn a_walk_reads_each_body_once() {
    let mut world = World::new();
    let bodies = [world.spawn_empty().id(), world.spawn_empty().id()];
    let (open, out) = (
        SceneVerdict {
            shown: true,
            kept: true,
            taken: true,
        },
        SceneVerdict {
            shown: true,
            kept: false,
            taken: true,
        },
    );
    let mut verdicts = BodyVerdicts::default();
    // The first walk sizes the table.
    verdicts.begin();
    for &body in &bodies {
        verdicts.of(body, || open);
    }
    for (walk, answer) in [open, out].into_iter().enumerate() {
        verdicts.begin();
        for _ in 0..50 {
            for &body in &bodies {
                assert_eq!(verdicts.of(body, || answer), answer, "walk {walk}");
            }
        }
        assert_eq!(verdicts.read(), 2, "walk {walk}: once a body");
    }
}
