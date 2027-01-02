//! The indoor light against the node's ramps, through both plugins as the world update runs them.

use super::*;
use crate::entity_shade::{EntityShadePlugin, GroundShade};
use crate::lighting::CharacterAmbient;
use crate::scene_list::SceneCast;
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

/// A terrain shadow over the ground around [`OUTSIDE`].
fn shade_outside(app: &mut App) {
    let wow = benilla_assets::coords::bevy_to_wow(OUTSIDE);
    app.world_mut()
        .resource_scope(|world, mut tiles: Mut<Assets<AdtTile>>| {
            let mut streamer = world.resource_mut::<TerrainStreamer>();
            crate::terrain_stream::seed_test_area(&mut streamer, &mut tiles, wow, 1);
            for (_, tile) in tiles.iter_mut() {
                for chunk in &mut tile.chunks {
                    chunk.mcsh = Some(vec![0xff; 512]);
                }
            }
        });
}

fn node(app: &App, body: Entity) -> &GroundShade {
    app.world().get::<GroundShade>(body).unwrap()
}

/// Bytes, as the node's words count.
fn bytes(n: u32) -> f32 {
    n as f32 / 255.0
}

fn assert_near(got: f32, want: f32, what: &str) {
    assert!((got - want).abs() < 1e-5, "{what}: {got}, not {want}");
}

fn frame(app: &mut App, dt: Duration) {
    app.world_mut().resource_mut::<Time>().advance_by(dt);
    app.update();
}

/// The words a body's probe, emitters and string hold, which must be one set.
fn held(app: &App, body: Entity) -> NodeWords {
    let world = app.world();
    let slot = world.get::<PropProbeSlot>(body).expect("lit from a slot").0;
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
        folded.ambient_word(),
        "the string"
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
    assert_eq!(got.outside, want.outside, "{what}: in or out");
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

/// The ambient goes in whole bytes (`0x7a1e96`-`0x7a1eb4`): 8 in 16 ms, not 8.16, and one in a frame
/// too short for any.
#[test]
fn the_ambient_steps_in_whole_bytes() {
    let mut app = world_with_room(None);
    let (body, _) = body(&mut app, false, GroundShade::default(), Vec3::ZERO);
    let mut gone = 0;
    for (dt, step) in [(SHORT, 8), (Duration::from_millis(1), 1), (SHORT, 8)] {
        frame(&mut app, dt);
        gone += step;
        let [r, g, _] = held(&app, body).ambient;
        assert_near(r, 0.2 + bytes(gone), "red, up");
        assert_near(g, 0.7 - bytes(gone), "green, down");
    }
}

/// A node starts at intensity 1.0 (`0x781a79`) and steps like any other, so a body first seen in a
/// terrain shadow dims to half (`0x7a1e50`).
#[test]
fn a_body_first_seen_in_a_shadow_dims_into_it() {
    let mut app = world_with_room(None);
    shade_outside(&mut app);
    let (body, _) = body(&mut app, true, GroundShade::default(), OUTSIDE);
    frame(&mut app, SHORT);
    let now = node(&app, body).intensity();
    assert_near(now, 1.0 - 3.3333 * 0.016, "one frame");
    frame(&mut app, LONG);
    assert_near(node(&app, body).intensity(), 0.5, "the end");
}

/// A removed object leaves the update that steps its node, and its model fades out with the light it
/// had (`0x743dcc`, `0x782f20`).
#[test]
fn a_removed_body_fades_out_with_the_light_it_had() {
    let mut app = world_with_room(None);
    let (body, _) = body(&mut app, true, GroundShade::shadowed_for_test(), Vec3::ZERO);
    frame(&mut app, SHORT);
    let had = held(&app, body);
    app.world_mut()
        .entity_mut(body)
        .insert(crate::model_fade::DespawnFade::default());
    frame(&mut app, LONG);
    assert_words(held(&app, body), had, "fading out");
}

/// A mount called up while its rider's ambient is on the way is lit as the rider is, in the room and
/// out of it (`0x6e6f80`, `0x782350`), and stays so.
#[test]
fn a_mount_takes_its_riders_words() {
    for at in [Vec3::ZERO, OUTSIDE] {
        let mut app = world_with_room(None);
        let (rider, _) = body(&mut app, true, GroundShade::default(), Vec3::ZERO);
        frame(&mut app, if at == OUTSIDE { LONG } else { SHORT });
        go(&mut app, rider, at, SHORT);
        let shared = node(&app, rider).shared();
        let (mount, _) = body(&mut app, true, shared, at);
        for to in [at, at + Vec3::X, OUTSIDE, OUTSIDE] {
            for body in [rider, mount] {
                *app.world_mut().get_mut::<GlobalTransform>(body).unwrap() =
                    GlobalTransform::from_translation(to);
            }
            frame(&mut app, SHORT);
            assert_words(
                held(&app, mount),
                held(&app, rider),
                &format!("{at} to {to}"),
            );
        }
    }
}

/// The draw commits one light for all a node lights (`0x7c19c9`, `0x7c19d8`): outdoors too a unit's
/// emitters and bowstring take the character ambient, and what stands in a shadow gives its
/// emitters the dimmed sun. Where that is the scene's own light they take the scene's.
#[test]
fn emitters_and_strings_take_the_nodes_light_outdoors() {
    for (unit, shadow) in [(true, false), (false, false), (true, true), (false, true)] {
        let what = format!("unit {unit}, shadow {shadow}");
        let mut app = world_with_room(None);
        app.world_mut().resource_mut::<CharacterAmbient>().factor = 1.25;
        if shadow {
            shade_outside(&mut app);
        }
        let (body, _) = body(&mut app, unit, GroundShade::default(), OUTSIDE);
        frame(&mut app, LONG);
        frame(&mut app, SHORT);
        let sun = if shadow { 0.5 } else { 1.0 };
        let k = if unit { 1.25 } else { 1.0 };
        let world = app.world();
        let light = world.get::<ParticleLight>(body).map(|l| l.0);
        let string = world.get::<NodeAmbient>(body).map(|a| a.0);
        if !unit && !shadow {
            assert_eq!((light, string), (None, None), "{what}");
            continue;
        }
        // The sun stands straight above.
        for (c, (sky, day)) in [(0.2, 0.8), (0.7, 0.6), (0.2, 0.4)].into_iter().enumerate() {
            assert_near(string.unwrap()[c], sky * k, &what);
            assert_near(light.unwrap()[c], sky * k + day * sun, &what);
        }

        // Out of the shadow, and with the area's factor gone, the scene's light serves again.
        app.world_mut().resource_mut::<CharacterAmbient>().factor = 1.0;
        go(&mut app, body, -OUTSIDE, LONG);
        frame(&mut app, SHORT);
        assert!(app.world().get::<ParticleLight>(body).is_none(), "{what}");
        assert!(app.world().get::<NodeAmbient>(body).is_none(), "{what}");
    }
}

/// Nothing steps a corpse's node (`0x4f69ec`), so in a room or out, in a shadow or not, it keeps the
/// intensity it was made with and the sky's ambient of that moment, whatever the clock does after.
/// Its class still picks the sun or the floor's light (`0x7c1730`).
#[test]
fn a_corpse_keeps_the_ambient_it_was_made_with() {
    for at in [Vec3::ZERO, OUTSIDE] {
        let mut app = world_with_room(None);
        shade_outside(&mut app);
        let (body, _) = body(&mut app, false, GroundShade::unstepped(), at);
        frame(&mut app, LONG);
        let made = held(&app, body);
        assert_eq!(made.ambient, [0.2, 0.7, 0.2], "at {at}");
        assert_eq!(node(&app, body).intensity(), 1.0, "at {at}");
        assert_eq!(made.outside, at == OUTSIDE);

        let mut night = app.world_mut().resource_mut::<WowLighting>();
        night.ambient = [0.1, 0.1, 0.3];
        night.diffuse = [0.3, 0.3, 0.9];
        frame(&mut app, LONG);
        let later = held(&app, body);
        assert_eq!(later.ambient, made.ambient, "at {at}");
        let sun = if at == OUTSIDE {
            [0.3, 0.3, 0.9]
        } else {
            made.diffuse
        };
        assert_eq!(later.diffuse, sun, "at {at}");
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

fn go(app: &mut App, body: Entity, at: Vec3, dt: Duration) {
    *app.world_mut().get_mut::<GlobalTransform>(body).unwrap() =
        GlobalTransform::from_translation(at);
    frame(app, dt);
}

/// The sky's own light on a body, from a slot, its ramps over.
fn sky(app: &App, unit: bool) -> NodeWords {
    let out = Outdoors::of(app.world().resource::<WowLighting>());
    let factor = app.world().resource::<CharacterAmbient>().factor;
    NodeWords {
        outside: true,
        ..NodeWords::of(
            out.ambient,
            1.0,
            out.diffuse,
            -out.sun_dir,
            unit.then_some(factor),
        )
    }
}

/// The room's group in its asset, changed under what stands in it.
fn change_room(app: &mut App, change: impl Fn(&mut WmoModel)) {
    let mut wmos = app.world_mut().resource_mut::<Assets<WmoModel>>();
    let id = wmos.ids().next().unwrap();
    change(wmos.get_mut(id).unwrap());
    app.world_mut()
        .resource_mut::<WmoResidency>()
        .update([(1, id)]);
}

/// Nothing of a body is lit from the probe table.
fn assert_on_the_scenes_light(app: &App, body: Entity, part: Entity, what: &str) {
    let world = app.world();
    assert!(!world.get::<InteriorLit>(part).unwrap().is_bake(), "{what}");
    assert!(world.get::<PropProbeSlot>(body).is_none(), "{what}");
    assert!(world.get::<BakeState>(body).is_none(), "{what}");
    assert!(world.get::<ParticleLight>(body).is_none(), "{what}");
    assert!(world.get::<NodeAmbient>(body).is_none(), "{what}");
    assert_eq!(world.resource::<PropProbes>().occupancy().0, 0, "{what}");
}

/// Out of a room the ambient goes back to the sky's at the rate it came (`0x7a1e90`), while the sun
/// and its direction, the fog and the shadow maps are the outdoors' from the first frame
/// (`0x7c178b`). The frame after it lands the body is on the scene's light, though it stands still
/// or is out of view.
#[test]
fn a_body_out_of_a_room_ramps_back_to_the_sky() {
    for (unit, parked) in [(false, false), (true, false), (true, true)] {
        let what = format!("unit {unit}, parked {parked}");
        let mut app = world_with_room(None);
        app.world_mut()
            .query::<&mut WmoPortalInstance>()
            .single_mut(app.world_mut())
            .unwrap()
            .interior_fog[0] = true;
        let (body, part) = body(&mut app, unit, GroundShade::default(), Vec3::ZERO);
        let fogged = |app: &App| {
            app.world().get::<MeshTag>(part).unwrap().0 & crate::mesh_tag::INTERIOR_FOG_BIT != 0
        };
        let standing = |app: &App| app.world().get::<InteriorAnchor>(body).unwrap().standing();
        frame(&mut app, LONG);
        let inside = held(&app, body);
        assert!(
            fogged(&app) && standing(&app) == Standing::Indoors,
            "{what}"
        );
        assert_eq!(inside.rows()[0].w, 0.0, "{what}");

        go(&mut app, body, OUTSIDE, SHORT);
        let first = held(&app, body);
        let end = sky(&app, unit);
        assert_near(first.ambient[0], inside.ambient[0] - bytes(8), &what);
        assert_near(first.ambient[1], inside.ambient[1] + bytes(8), &what);
        assert_eq!(first.diffuse, end.diffuse, "{what}: the sun");
        assert_eq!(first.to_light, end.to_light, "{what}: its direction");
        assert_eq!(first.rows()[0].w, 1.0, "{what}: the mark for the shader");
        assert!(!fogged(&app), "{what}: the fog");
        assert_eq!(standing(&app), Standing::Outdoors, "{what}");
        assert!(app.world().get::<InteriorLit>(part).unwrap().is_bake());

        // The clock moves on the way: the sun at once, the ambient's end with it.
        let mut out = app.world_mut().resource_mut::<WowLighting>();
        out.ambient = [0.1, 0.8, 0.1];
        out.diffuse = [0.9, 0.5, 0.3];
        if parked {
            app.world_mut().entity_mut(body).insert((
                crate::rig_anim::AnimParked,
                crate::scene_list::SceneKept(false),
            ));
        }
        frame(&mut app, SHORT);
        assert_eq!(held(&app, body).diffuse, [0.9, 0.5, 0.3], "{what}");
        frame(&mut app, LONG);
        assert_words(held(&app, body), sky(&app, unit), &what);
        // It landed, wherever the clock has the sky by the next frame.
        app.world_mut().resource_mut::<WowLighting>().ambient = [0.2, 0.7, 0.2];
        frame(&mut app, SHORT);
        assert_on_the_scenes_light(&app, body, part, &what);

        app.world_mut()
            .entity_mut(body)
            .remove::<crate::rig_anim::AnimParked>();
        go(&mut app, body, Vec3::ZERO, SHORT);
        let [r, ..] = held(&app, body).ambient;
        assert_near(r, 0.2 + bytes(8), "back in, from the sky's");
        frame(&mut app, LONG);
        assert_words(held(&app, body), landed(&app, None, unit), "back in");
    }
}

/// A node carries its ambient over a doorstep both ways, so a body in and out again before a ramp
/// lands goes on from where it was.
#[test]
fn a_body_back_in_before_the_ramp_lands_goes_on_from_there() {
    let mut app = world_with_room(None);
    let (body, _) = body(&mut app, false, GroundShade::default(), Vec3::ZERO);
    frame(&mut app, LONG);
    let [inside, ..] = held(&app, body).ambient;
    for (at, gone) in [
        (OUTSIDE, 8),
        (OUTSIDE + Vec3::X, 16),
        (Vec3::ZERO, 8),
        (OUTSIDE, 16),
    ] {
        go(&mut app, body, at, SHORT);
        let [now, ..] = held(&app, body).ambient;
        assert_near(now, inside - bytes(gone), "on the way");
    }
}

/// Onto another floor the ambient goes from where it is to the new floor's, and the diffuse is the new
/// floor's at once (`0x7a0e4e`).
#[test]
fn a_body_onto_another_floor_ramps_from_the_last_ones_light() {
    let mut app = world_with_room(None);
    let (body, _) = body(&mut app, true, GroundShade::default(), Vec3::ZERO);
    frame(&mut app, LONG);
    let [last, ..] = held(&app, body).ambient;
    change_room(&mut app, |room| {
        let floor = room.group_footprints[0].as_mut().unwrap();
        floor.mocv = vec![[30, 30, 30, 0]; 4];
    });
    let dark = floor_light(
        [60; 3],
        0,
        &Outdoors::of(app.world().resource::<WowLighting>()),
    );
    frame(&mut app, SHORT);
    let now = held(&app, body);
    assert_near(now.ambient[0], last - bytes(8), "a step");
    assert_eq!(now.diffuse, dark.diffuse.to_array(), "at once");
    frame(&mut app, LONG);
    assert_eq!(held(&app, body).ambient, dark.ambient.to_array());
}

/// The intensity is a word of its own: out into a terrain shadow the sun dims at its own rate.
#[test]
fn a_body_out_into_a_shadow_dims_as_its_ambient_ramps() {
    let mut app = world_with_room(None);
    shade_outside(&mut app);
    let (body, _) = body(&mut app, false, GroundShade::default(), Vec3::ZERO);
    frame(&mut app, LONG);
    go(&mut app, body, OUTSIDE, SHORT);
    assert_near(
        held(&app, body).diffuse[0],
        0.8 * (1.0 - 3.3333 * 0.016),
        "the sun",
    );
}

/// A floor of the outdoor class, a porch or a street, is outdoors to a node (`0x7c162b`).
#[test]
fn a_body_onto_an_outdoor_floor_ramps_to_the_sky_too() {
    for flags in [0x8, 0x40] {
        let mut app = world_with_room(None);
        let (body, part) = body(&mut app, true, GroundShade::default(), Vec3::ZERO);
        frame(&mut app, LONG);
        let [inside, ..] = held(&app, body).ambient;
        change_room(&mut app, |room| room.group_nav[0].flags = flags);
        frame(&mut app, SHORT);
        assert_near(held(&app, body).ambient[0], inside - bytes(8), "a step");
        frame(&mut app, LONG);
        frame(&mut app, SHORT);
        assert_on_the_scenes_light(&app, body, part, &format!("group flags {flags:#x}"));
    }
}

/// A ray that finds no floor in a room leaves the node's words alone (`0x7a0e3e`), so the body keeps
/// the last floor's light.
#[test]
fn a_body_over_no_floor_keeps_the_last_ones_light() {
    let mut app = world_with_room(None);
    let (body, _) = body(&mut app, true, GroundShade::default(), Vec3::ZERO);
    frame(&mut app, SHORT);
    change_room(&mut app, |room| room.group_footprints[0] = None);
    frame(&mut app, LONG);
    assert_words(held(&app, body), landed(&app, None, true), "no floor");
}

/// Out of a room by a doorway and in again over no floor: the ray leaves the target alone
/// (`0x7a0e3e`), so the ambient goes on to the sky's it was on the way to, wherever the clock goes,
/// until the body is over a floor again.
#[test]
fn a_body_back_in_over_no_floor_keeps_the_skys_target() {
    let share = Some(128);
    let mut app = world_with_room(share);
    let (body, _) = body(&mut app, false, GroundShade::default(), Vec3::ZERO);
    frame(&mut app, LONG);
    go(&mut app, body, OUTSIDE, SHORT);
    let mut wmos = app.world_mut().resource_mut::<Assets<WmoModel>>();
    let id = wmos.ids().next().unwrap();
    let floor = wmos.get_mut(id).unwrap().group_footprints[0].take();
    assert!(floor.is_some());
    go(&mut app, body, Vec3::ZERO, SHORT);
    let back = held(&app, body);
    assert!(
        !back.outside && back.ambient != [0.2, 0.7, 0.2],
        "on the way"
    );

    let mut night = app.world_mut().resource_mut::<WowLighting>();
    night.ambient = [0.1, 0.1, 0.3];
    night.diffuse = [0.3, 0.3, 0.9];
    frame(&mut app, LONG);
    assert_eq!(held(&app, body).ambient, [0.2, 0.7, 0.2], "over no floor");

    let mut wmos = app.world_mut().resource_mut::<Assets<WmoModel>>();
    wmos.get_mut(id).unwrap().group_footprints[0] = floor;
    app.world_mut()
        .resource_mut::<WmoResidency>()
        .objects_changed();
    frame(&mut app, LONG);
    assert_words(held(&app, body), landed(&app, share, false), "a floor");
    app.world_mut().resource_mut::<WowLighting>().ambient = [0.2, 0.2, 0.4];
    frame(&mut app, LONG);
    assert_words(held(&app, body), landed(&app, share, false), "by the door");
}

/// The shipped shader takes the outdoor shadow maps for a part by the mark in its own probe
/// (`0x780d6a`, `0x81f2a5`). naga evaluates its fragment's own expressions as constants, over a tag
/// with every other field set and the row [`NodeWords::rows`] writes.
#[test]
fn the_shader_reads_the_mark_from_the_parts_own_probe() {
    let src = include_str!("../../../benilla-assets/src/shaders/wow_model.wgsl").replace('\r', "");
    let between = |head: &str, tail: &str| {
        assert_eq!(src.matches(head).count(), 1, "one `{head}`");
        let from = src.find(head).unwrap() + head.len();
        &src[from..from + src[from..].find(tail).expect("closed")]
    };
    let marked = between(
        "var indoors = is_interior;\n#ifndef WOW_MERGED_SLOT\n        if (interior_prop) {\n            \
         indoors = wow_light.prop_probes[",
        ";\n        }\n#endif\n",
    );
    let (row, read) = marked.split_once(']').expect("one row");
    let (w, limit) = read.split_once(" < ").expect("a limit");
    assert_eq!(w, ".w");
    // The slot the vertex stage lights the part from.
    let lit = between(
        "#else\n    let probe_slot = (mesh_functions::get_tag(vertex.instance_index)",
        ";",
    );
    for slot in [0, 1, 4097, 8191] {
        for outside in [false, true] {
            let words = NodeWords {
                outside,
                ..NodeWords::of(Vec3::ONE, 1.0, Vec3::ONE, Vec3::Y, None)
            };
            let tag = crate::mesh_tag::with_interior_fog(
                crate::mesh_tag::with_interior_probe(u32::MAX, slot),
                true,
            ) | (1 << 31);
            let module = |indoors: bool| {
                format!(
                    "const raw_tag = {tag}u;\nconst fade_tag = raw_tag & 0x3fffffffu;\n\
                     const lit = (raw_tag{lit};\nconst_assert lit == {slot}u;\n\
                     const row = {row};\nconst_assert row == 3u * lit;\n\
                     const w = {:?};\nconst indoors = w < {limit};\n\
                     const_assert indoors == {indoors};\n",
                    words.rows()[0].w
                )
            };
            let holds = |indoors| wgpu::naga::front::wgsl::parse_str(&module(indoors)).is_ok();
            assert!(holds(!outside), "{}", module(!outside));
            assert!(!holds(outside), "{}", module(outside));
        }
    }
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

/// Parks a body whose sphere reaches a shadow map.
fn park(app: &mut App, body: Entity) {
    app.world_mut()
        .entity_mut(body)
        .insert((crate::rig_anim::AnimParked, SceneCast(true)));
}

fn wake(app: &mut App, body: Entity) {
    app.world_mut()
        .entity_mut(body)
        .remove::<crate::rig_anim::AnimParked>();
    frame(app, LONG);
    frame(app, SHORT);
}

fn standing(app: &App, body: Entity) -> Standing {
    app.world().get::<InteriorAnchor>(body).unwrap().standing()
}

/// The shadow maps have a parked body where it now is (`0x7a1bde`, `0x7bbae0`); its light stays until
/// it wakes, and is resolved then though it has long stood still.
#[test]
fn a_parked_body_moved_out_of_a_room_takes_the_outdoor_shadows() {
    for unit in [false, true] {
        let mut app = world_with_room(None);
        let (body, part) = body(&mut app, unit, GroundShade::default(), Vec3::ZERO);
        frame(&mut app, LONG);
        let inside = held(&app, body);
        park(&mut app, body);
        go(&mut app, body, OUTSIDE, SHORT);
        frame(&mut app, LONG);
        assert_eq!(standing(&app, body), Standing::Outdoors, "unit {unit}");
        assert_words(held(&app, body), inside, "parked, the light waits");

        wake(&mut app, body);
        assert_eq!(standing(&app, body), Standing::Outdoors, "unit {unit}");
        assert_on_the_scenes_light(&app, body, part, "woken");
    }
}

#[test]
fn a_parked_body_moved_into_a_room_takes_the_indoor_shadows() {
    for (share, indoors) in [(None, Standing::Indoors), (Some(128), Standing::Doorway)] {
        let mut app = world_with_room(share);
        let (body, part) = body(&mut app, true, GroundShade::default(), OUTSIDE);
        frame(&mut app, LONG);
        park(&mut app, body);
        go(&mut app, body, Vec3::ZERO, SHORT);
        frame(&mut app, LONG);
        assert_eq!(standing(&app, body), indoors);
        assert_on_the_scenes_light(&app, body, part, "parked, the light waits");

        wake(&mut app, body);
        assert_eq!(standing(&app, body), indoors);
        assert_words(held(&app, body), landed(&app, share, true), "woken");
    }
}

/// A body back at the place of its last resolve is resolved again all the same.
#[test]
fn a_parked_body_that_goes_out_and_back_wakes_as_it_was() {
    let mut app = world_with_room(None);
    let (body, _) = body(&mut app, true, GroundShade::default(), Vec3::ZERO);
    frame(&mut app, LONG);
    park(&mut app, body);
    go(&mut app, body, OUTSIDE, SHORT);
    go(&mut app, body, Vec3::ZERO, SHORT);
    assert_eq!(standing(&app, body), Standing::Indoors);
    wake(&mut app, body);
    assert_eq!(standing(&app, body), Standing::Indoors);
    assert_words(held(&app, body), landed(&app, None, true), "woken");
    assert!(app
        .world()
        .get::<InteriorAnchor>(body)
        .unwrap()
        .parked
        .is_none());
}

/// A still parked body casts no ray; a building that streams under it does.
#[test]
fn a_still_parked_body_rays_only_when_a_building_streams() {
    for moved in [false, true] {
        let mut app = world_with_room(None);
        let (body, _) = body(&mut app, true, GroundShade::default(), Vec3::ZERO);
        frame(&mut app, LONG);
        park(&mut app, body);
        if moved {
            go(&mut app, body, Vec3::X, SHORT);
        }
        // The room turns outdoor-class under it, unannounced: a ray would see it.
        let mut wmos = app.world_mut().resource_mut::<Assets<WmoModel>>();
        let id = wmos.ids().next().unwrap();
        wmos.get_mut(id).unwrap().group_nav[0].flags = 0x8;
        frame(&mut app, LONG);
        assert_eq!(standing(&app, body), Standing::Indoors, "moved {moved}");

        app.world_mut()
            .resource_mut::<WmoResidency>()
            .update([(1, id)]);
        frame(&mut app, LONG);
        assert_eq!(standing(&app, body), Standing::Outdoors, "moved {moved}");
    }
}

/// A parked body that reaches no shadow map casts no ray, and is put where it stands once it does.
#[test]
fn a_parked_body_rays_only_while_a_shadow_map_takes_it() {
    let mut app = world_with_room(None);
    let (body, _) = body(&mut app, true, GroundShade::default(), Vec3::ZERO);
    frame(&mut app, LONG);
    park(&mut app, body);
    let cast = |app: &mut App, cast| {
        app.world_mut()
            .entity_mut(body)
            .insert(SceneCast(cast))
            .id()
    };
    cast(&mut app, false);
    go(&mut app, body, OUTSIDE, SHORT);
    frame(&mut app, LONG);
    assert_eq!(standing(&app, body), Standing::Indoors, "no map reads it");
    cast(&mut app, true);
    frame(&mut app, SHORT);
    assert_eq!(standing(&app, body), Standing::Outdoors);
}

/// A parked body is put where it stands again each half yard, however short its steps, and where it
/// stopped once it wakes.
#[test]
fn a_parked_body_rays_again_every_half_yard() {
    let mut app = world_with_room(None);
    let at = |x: f32| Vec3::X * x;
    // The room's wall stands at 10 yd.
    let (body, _) = body(&mut app, true, GroundShade::default(), at(9.8));
    frame(&mut app, LONG);
    park(&mut app, body);
    go(&mut app, body, at(10.1), SHORT);
    frame(&mut app, SHORT);
    assert_eq!(standing(&app, body), Standing::Indoors, "0.3 yd on");
    go(&mut app, body, at(10.4), SHORT);
    frame(&mut app, SHORT);
    assert_eq!(standing(&app, body), Standing::Outdoors, "0.6 yd on");
    go(&mut app, body, at(9.95), SHORT);
    frame(&mut app, SHORT);
    assert_eq!(standing(&app, body), Standing::Outdoors, "0.45 yd back");
    wake(&mut app, body);
    assert_eq!(standing(&app, body), Standing::Indoors, "woken");
}
