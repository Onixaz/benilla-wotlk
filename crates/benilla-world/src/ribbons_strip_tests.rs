//! The shape of a trail's strip: which way up its texture is, and how wide its owner makes it
//! (`0x97f700`, `0x97fef0`, `0x980267`-`0x9802b2`).

use super::alpha_tests::{frame, trail_with};
use super::link_tests::sim_app;
use super::*;

/// Every vertex of the strip as drawn: its place and its texture row.
fn rows(app: &mut App) -> Vec<(Vec3, f32)> {
    assert!(frame(app).len() >= 2, "the head and older edges");
    let quads = app.world().resource::<EffectQuads>();
    let rows = quads.verts.iter();
    rows.map(|v| (Vec3::from(v.pos), v.uv[1])).collect()
}

/// The texture's first row is at the vertex below the node and its last at the one above, at the
/// head and at every older edge, within the cell the texture slot names.
#[test]
fn the_texture_starts_below_the_node() {
    let mut app = sim_app();
    let (owner, _) = trail_with(&mut app, None, |def| {
        def.height_above = benilla_formats::RibbonTrack::constant(2.0);
        def.height_below = benilla_formats::RibbonTrack::constant(1.0);
        def.tile_rows = 2;
        def.tex_slot = benilla_formats::RibbonTrack::constant(1.0);
    });
    for _ in 0..4 {
        app.update();
    }
    let node = app.world().get::<GlobalTransform>(owner).unwrap();
    let node = node.translation();
    let left = wow_to_bevy([0.0, 1.0, 0.0]);
    for (pos, v) in rows(&mut app) {
        let above = (pos - node).dot(left);
        let want = if above > 0.0 { (2.0, 1.0) } else { (-1.0, 0.5) };
        assert!((above - want.0).abs() < 1e-4 && v == want.1, "{above} {v}");
    }
}

/// An edge is as wide as the scale of the bone it was made on: a flag of 0.75 on a gnome's chest, scaled
/// by 0.6 and 1.15, leaves a trail of 0.5175. Only the bone's Y counts, and older edges keep theirs.
#[test]
fn a_trail_is_as_wide_as_its_owners_scale_makes_it() {
    let mut app = sim_app();
    let (owner, trail) = trail_with(&mut app, None, |def| {
        def.height_above = benilla_formats::RibbonTrack::constant(0.0);
        def.height_below = benilla_formats::RibbonTrack::constant(0.75);
    });
    // WoW's Y is Bevy's X. The bone is rolled over, so that below is up, as the flag's is.
    let mut place = Transform::from_translation(wow_to_bevy([10.0, 0.0, 0.0]))
        .with_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2))
        .with_scale(Vec3::new(0.69, 3.0, 5.0));
    app.world_mut()
        .entity_mut(owner)
        .insert(GlobalTransform::from(place));
    for _ in 0..3 {
        app.update();
    }
    let up = place.rotation * -wow_to_bevy([0.0, 1.0, 0.0]);
    assert!(up.abs_diff_eq(Vec3::Y, 1e-6), "{up}");
    for (pos, v) in rows(&mut app) {
        let want = if v == 0.0 { 0.5175 } else { 0.0 };
        assert!((pos.y - want).abs() < 1e-4, "{pos} {v}");
    }
    place.scale = Vec3::splat(2.0);
    app.world_mut()
        .entity_mut(owner)
        .insert(GlobalTransform::from(place));
    app.update();
    let edges = &app.world().get::<RibbonTrail>(trail).unwrap().edges;
    let width = |e: &Edge| (e.top - e.bottom).length();
    assert!((width(edges.front().unwrap()) - 0.5175).abs() < 1e-4);
    assert!((width(edges.back().unwrap()) - 1.5).abs() < 1e-4);
}
