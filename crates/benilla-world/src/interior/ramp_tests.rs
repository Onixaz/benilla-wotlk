//! The indoor light against the node's ramps, through both plugins as the world update runs them.

use super::*;
use crate::entity_shade::{EntityShadePlugin, GroundShade};
use crate::lighting::CharacterAmbient;
use crate::world_unit::WorldUnit;
use std::time::Duration;

/// A frame at 60 a second, and one long enough for any ramp to land in it.
const SHORT: Duration = Duration::from_millis(16);
const LONG: Duration = Duration::from_secs(1);

/// The floor's sample, a grey the ambient's cap leaves alone.
const GREY: [u8; 3] = [96; 3];

/// Outside the room, past its walls.
const OUTSIDE: Vec3 = Vec3::new(50.0, 0.0, 0.0);

/// A green dusk outside, and a room 20 yd wide around the origin whose floor is [`GREY`]; with a
/// `share`, a doorway's floor blending that far toward the outdoors.
fn world_with_room(share: Option<u8>) -> App {
    let mut app = App::new();
    app.init_resource::<Time>()
        .init_resource::<Assets<WmoModel>>()
        .init_resource::<Assets<AdtTile>>()
        .init_resource::<PropProbes>()
        .init_resource::<TerrainStreamer>()
        .init_resource::<CharacterAmbient>()
        .init_resource::<WowLighting>()
        .add_plugins((InteriorPlugin, EntityShadePlugin));
    let mut sky = app.world_mut().resource_mut::<WowLighting>();
    sky.ambient = [0.2, 0.7, 0.2];
    sky.diffuse = [0.8, 0.6, 0.4];
    sky.sun_dir = Vec3::NEG_Y;
    let corners = [
        [-10.0, -10.0, 0.0],
        [10.0, -10.0, 0.0],
        [10.0, 10.0, 0.0],
        [-10.0, 10.0, 0.0],
    ];
    let mut model = WmoModel {
        group_collision_tris: vec![vec![
            [corners[0], corners[1], corners[2]],
            [corners[0], corners[2], corners[3]],
        ]],
        group_nav: vec![benilla_assets::WmoGroupNav {
            flags: 0,
            bbox_min: corners[0],
            bbox_max: [10.0; 3],
            ref_start: 0,
            ref_count: 0,
            area_table_id: 0,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        }],
        group_footprints: vec![Some(benilla_formats::FootprintTris {
            positions: corners.to_vec(),
            indices: vec![0, 1, 2, 0, 2, 3],
            // The sampler doubles the bake.
            mocv: vec![
                [
                    GREY[0] / 2,
                    GREY[1] / 2,
                    GREY[2] / 2,
                    share.unwrap_or_default()
                ];
                4
            ],
            mopy_flags: vec![u8::from(share.is_some()); 2],
            sample_ambient: [0; 3],
        })],
        ..Default::default()
    };
    let (groups, all) = benilla_assets::collision_tri_bounds(&model.group_collision_tris);
    model.group_collision_bounds = groups;
    model.collision_bounds = all;
    let handle = app
        .world_mut()
        .resource_mut::<Assets<WmoModel>>()
        .add(model);
    app.world_mut().spawn(WmoPortalInstance {
        handle,
        world_from_local: bevy::math::Affine3A::IDENTITY,
        name_set: 0,
        visible: vec![true],
        interior_fog: vec![false],
        liquid_visited: vec![false],
        views: Vec::new(),
        flooded: vec![None],
    });
    app
}

/// A body with one lit mesh part and one lit emitter: a unit, or a GameObject. Returns it and its
/// part.
fn body(app: &mut App, unit: bool, node: GroundShade, at: Vec3) -> (Entity, Entity) {
    let world = app.world_mut();
    let body = world
        .spawn((
            GlobalTransform::from_translation(at),
            Visibility::Inherited,
            node,
            WorldUnit {
                wades: unit,
                character_light: unit,
                scale: 1.0,
                height: 2.0,
                bound: None,
                link: None,
                head_links: false,
            },
        ))
        .id();
    if !unit {
        world.entity_mut(body).insert(ContainmentAttach);
    }
    let material = Handle::default();
    let part = world
        .spawn((
            part_interior_lit(&material, Some(&material), Some(&material), body).unwrap(),
            MeshMaterial3d::<WowModelMaterial>(Handle::default()),
            MeshTag(crate::mesh_tag::alpha_bits(1.0)),
            ChildOf(body),
        ))
        .id();
    world.spawn(EmitterLitBy(body));
    (body, part)
}

fn frame(app: &mut App, dt: Duration) {
    app.world_mut().resource_mut::<Time>().advance_by(dt);
    app.update();
}

/// The words a body's probe, emitters and trail hold, which must be one set.
fn held(app: &App, body: Entity) -> NodeWords {
    let world = app.world();
    let slot = world.get::<PropProbeSlot>(body).expect("in the room").0;
    let folded = world.get::<BakeState>(body).unwrap().folded;
    assert_eq!(
        world.resource::<PropProbes>().rows_of(slot),
        folded.rows(),
        "the probe"
    );
    assert_eq!(
        *world.get::<ParticleLight>(body).unwrap(),
        folded.particle(),
        "the emitters"
    );
    assert_eq!(
        *world.get::<NodeAmbient>(body).unwrap(),
        folded.trail(),
        "the trail"
    );
    folded
}

/// The floor's own light on a body, its ramps over.
fn landed(app: &App, share: Option<u8>, unit: bool) -> NodeWords {
    let out = Outdoors::of(app.world().resource::<WowLighting>());
    let floor = floor_light(GREY, share.unwrap_or_default(), &out);
    let factor = app.world().resource::<CharacterAmbient>().factor;
    NodeWords::of(
        floor.ambient,
        1.0,
        floor.diffuse,
        floor.to_light,
        unit.then_some(factor),
    )
}

fn assert_words(got: NodeWords, want: NodeWords, what: &str) {
    assert_eq!(got.ambient, want.ambient, "{what}: the ambient");
    assert_eq!(got.diffuse, want.diffuse, "{what}: the diffuse");
    assert_eq!(got.to_light, want.to_light, "{what}: the axis");
}

/// 12340 ramps a node from the outdoors to the floor's light and draws with the word each step
/// leaves (`0x7a1e90`, `0x7c1730`): the last one too, whether the ramp takes one long frame, as while
/// a world loads, or many short ones. The body never moves.
#[test]
fn a_still_body_ends_on_the_floors_light() {
    for unit in [false, true] {
        for (dt, frames) in [(LONG, 1), (SHORT, 60)] {
            let what = format!("unit {unit}, {frames} frames of {dt:?}");
            let mut app = world_with_room(None);
            app.world_mut().resource_mut::<CharacterAmbient>().factor = 1.5;
            let (body, _) = body(&mut app, unit, GroundShade::default(), Vec3::ZERO);
            for i in 0..frames {
                frame(&mut app, dt);
                if frames > 1 && i == 0 {
                    let [r, g, _] = held(&app, body).ambient;
                    let [end, ..] = landed(&app, None, unit).ambient;
                    assert!(r < end && end < g, "{what}: {r} {g} on the way to {end}");
                }
            }
            assert_words(held(&app, body), landed(&app, None, unit), &what);
        }
    }
}

/// The intensity's ramp ends as the ambient's does: a body in from a shadow starts at half the
/// floor's diffuse and stops at the whole of it.
#[test]
fn a_body_in_from_a_shadow_ends_on_the_whole_diffuse() {
    for (dt, frames) in [(LONG, 1), (SHORT, 60)] {
        let mut app = world_with_room(None);
        let node = GroundShade::shadowed_for_test();
        let (body, _) = body(&mut app, false, node, Vec3::ZERO);
        for i in 0..frames {
            frame(&mut app, dt);
            if frames > 1 && i == 0 {
                let whole = landed(&app, None, false).diffuse[0];
                let now = held(&app, body).diffuse[0];
                assert!(0.5 * whole < now && now < 0.7 * whole, "{now} of {whole}");
            }
        }
        let what = format!("{frames} frames of {dt:?}");
        assert_words(held(&app, body), landed(&app, None, false), &what);
    }
}

/// The node of a body the culls leave out steps too, so it is right on the frame that draws it
/// again.
#[test]
fn a_body_out_of_view_ends_on_the_floors_light() {
    let mut app = world_with_room(None);
    let (body, _) = body(&mut app, true, GroundShade::default(), Vec3::ZERO);
    frame(&mut app, SHORT);
    app.world_mut().entity_mut(body).insert((
        crate::rig_anim::AnimParked,
        crate::scene_list::SceneKept(false),
    ));
    frame(&mut app, LONG);
    assert_words(held(&app, body), landed(&app, None, true), "parked");
}

/// What moves without the body: the character ambient, on a unit alone and at once, and the
/// outdoors on a doorway's floor, whose ambient ramps like any other.
#[test]
fn a_still_body_follows_what_changes_around_it() {
    for share in [None, Some(0), Some(128), Some(255)] {
        for unit in [false, true] {
            let what = format!("share {share:?}, unit {unit}");
            let mut app = world_with_room(share);
            let (body, _) = body(&mut app, unit, GroundShade::default(), Vec3::ZERO);
            frame(&mut app, LONG);
            let first = landed(&app, share, unit);
            assert_words(held(&app, body), first, &what);

            app.world_mut().resource_mut::<CharacterAmbient>().factor = 1.5;
            frame(&mut app, SHORT);
            let brighter = landed(&app, share, unit);
            assert_eq!(brighter != first, unit, "{what}: a unit's alone");
            assert_words(held(&app, body), brighter, &what);

            let mut sky = app.world_mut().resource_mut::<WowLighting>();
            sky.ambient = [0.1, 0.1, 0.3];
            sky.diffuse = [0.3, 0.3, 0.9];
            sky.sun_dir = Vec3::new(0.6, -0.8, 0.0);
            let night = landed(&app, share, unit);
            assert_eq!(night != brighter, share > Some(0), "{what}: by a door");
            frame(&mut app, LONG);
            assert_words(held(&app, body), night, &what);
        }
    }
}

/// Out of the room a body's parts and emitters leave the probe for the outdoor light, and back in it
/// ramps to the floor's again.
#[test]
fn a_body_that_leaves_and_comes_back_ends_on_the_floors_light() {
    let mut app = world_with_room(None);
    let (body, part) = body(&mut app, true, GroundShade::default(), Vec3::ZERO);
    let go = |app: &mut App, at| {
        *app.world_mut().get_mut::<GlobalTransform>(body).unwrap() =
            GlobalTransform::from_translation(at);
        frame(app, LONG);
    };
    frame(&mut app, LONG);
    let baked = |app: &App| app.world().get::<InteriorLit>(part).unwrap().is_bake();
    assert!(baked(&app));

    go(&mut app, OUTSIDE);
    assert!(!baked(&app), "the outdoor law");
    let world = app.world();
    assert!(world.get::<PropProbeSlot>(body).is_none());
    assert!(world.get::<BakeState>(body).is_none());
    assert!(world.get::<ParticleLight>(body).is_none());
    assert!(world.get::<NodeAmbient>(body).is_none());
    assert_eq!(world.resource::<PropProbes>().occupancy().0, 0);

    go(&mut app, Vec3::ZERO);
    assert!(baked(&app));
    assert_words(held(&app, body), landed(&app, None, true), "back in");
}

/// A body at rest writes nothing: a city holds hundreds.
#[test]
fn a_settled_body_writes_no_light() {
    let mut app = world_with_room(Some(128));
    let (body, _) = body(&mut app, true, GroundShade::default(), Vec3::ZERO);
    frame(&mut app, LONG);
    let writes = |app: &App| {
        let e = app.world().entity(body);
        (
            app.world().resource::<PropProbes>().writes(),
            e.get_ref::<ParticleLight>().unwrap().last_changed(),
            e.get_ref::<NodeAmbient>().unwrap().last_changed(),
        )
    };
    let settled = writes(&app);
    for _ in 0..3 {
        frame(&mut app, SHORT);
    }
    assert_eq!(writes(&app), settled);
}
