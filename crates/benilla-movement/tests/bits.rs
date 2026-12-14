//! The 12340 functions' results, bit for bit, for inputs chosen to reach each branch: the
//! answers the client's own code gives, as words. A NaN result matches any NaN; every other
//! result, signed zeros included, matches by its bits.

use benilla_movement::block::{MoveBlock, SplineFall};
use benilla_movement::body::{body, body_planes, Body};
use benilla_movement::contact::{sweep_bevels, sweep_body, Contacts};
use benilla_movement::facet::{covers, has_level_plane, is_steep, prism_planes, supports};
use benilla_movement::fall::{
    drop_after, drop_below_apex, drop_since_start, drop_since_start_here, fall_speed,
    latch_far_fall, peak_time, start_height_for, time_to_drop, time_to_drop_from_rest,
};
use benilla_movement::gather::Gather;
use benilla_movement::ground::settle_floor_normal;
use benilla_movement::lists::{FacetLists, List};
use benilla_movement::math::{Bounds, Facet, Plane, Vec3};
use benilla_movement::push::{bevel_normal, climb, fall_slide, slide};
use benilla_movement::query::{collides_with, Mover};
use benilla_movement::sweep::{first_contact, sweep_face, trim_to_plane, Polygon};
use benilla_movement::walkable::follows_facet;
use benilla_movement::world::{fill_facets, fill_facets_in, FacetSource};

fn f(b: u32) -> f32 {
    f32::from_bits(b)
}

/// A block from its words at `+0x18` (z), `+0x44`, `+0x80`, `+0x84` and `+0xb8`.
fn block(z: u32, flags: u32, ms: u32, z0: u32, v: u32) -> MoveBlock {
    MoveBlock {
        position: Vec3::new(0.0, 0.0, f(z)),
        flags,
        fall_time_ms: ms,
        fall_start_z: f(z0),
        fall_velocity: f(v),
        ..MoveBlock::default()
    }
}

/// A block from its words at `+0x10` (position), `+0x44`, `+0x88`, `+0xc8`, `+0xcc` and `+0xd0`.
fn mover(pos: [u32; 3], flags: u32, climb_start_z: u32, r: u32, h: u32, step: u32) -> MoveBlock {
    MoveBlock {
        position: v3(pos),
        flags,
        climb_start_z: f(climb_start_z),
        collision_radius: f(r),
        collision_height: f(h),
        step_height: f(step),
        ..MoveBlock::default()
    }
}

fn same(got: f64, want: u64) {
    let w = f64::from_bits(want);
    assert!(
        got.to_bits() == want || (got.is_nan() && w.is_nan()),
        "{:#018x} != {want:#018x}",
        got.to_bits()
    );
}

fn v3(w: [u32; 3]) -> Vec3 {
    Vec3::new(f(w[0]), f(w[1]), f(w[2]))
}

fn plane(w: &[u32]) -> Plane {
    Plane::new(v3([w[0], w[1], w[2]]), f(w[3]))
}

/// A facet from its 13 words: the plane, then the three vertices.
fn facet(w: &[u32]) -> Facet {
    Facet {
        plane: plane(w),
        v: [
            v3([w[4], w[5], w[6]]),
            v3([w[7], w[8], w[9]]),
            v3([w[10], w[11], w[12]]),
        ],
    }
}

fn same32(a: u32, b: u32) -> bool {
    a == b || (f(a).is_nan() && f(b).is_nan())
}

fn assert_v3(got: Vec3, want: [u32; 3]) {
    let got = [got.x, got.y, got.z].map(f32::to_bits);
    assert!(
        got.iter().zip(&want).all(|(&a, &b)| same32(a, b)),
        "{got:08x?} != {want:08x?}"
    );
}

fn assert_planes(got: &[Plane], want: &[u32]) {
    let got: Vec<u32> = got
        .iter()
        .flat_map(|p| [p.n.x, p.n.y, p.n.z, p.d])
        .map(f32::to_bits)
        .collect();
    assert_eq!(got.len(), want.len());
    assert!(
        got.iter().zip(want).all(|(&a, &b)| same32(a, b)),
        "{got:08x?} != {want:08x?}"
    );
}

fn polygon(v: &[u32], tags: &[u32]) -> Polygon {
    let mut p = Polygon::default();
    for (i, c) in v.chunks(3).enumerate() {
        p.v[i] = v3([c[0], c[1], c[2]]);
        p.tag[i] = tags[i] as i32;
    }
    p.count = tags.len();
    p
}

fn assert_polygon(p: &Polygon, v: &[u32], tags: &[u32]) {
    assert_eq!(p.count, tags.len());
    let got: Vec<u32> = p.v[..p.count]
        .iter()
        .flat_map(|q| [q.x, q.y, q.z])
        .map(f32::to_bits)
        .collect();
    assert_eq!(got, v);
    let got: Vec<u32> = p.tag[..p.count].iter().map(|&t| t as u32).collect();
    assert_eq!(got, tags);
}

/// The unit's three answers: locally controlled, the active mover, a ghost.
fn unit(u: [bool; 3]) -> Mover {
    Mover {
        locally_controlled: u[0],
        active_mover: u[1],
        ghost: u[2],
    }
}

/// A world's answer: the facets' words, their ids, and whether the query succeeded.
type Served = (&'static [u32], &'static [u64], bool);
/// A facet list as words, and its ids.
type Words = (&'static [u32], &'static [u64]);
/// A query the world was asked: the body's box, the query box, the flags.
type Asked = ([u32; 6], [u32; 6], u32);

fn bounds(w: [u32; 6]) -> Bounds {
    Bounds::new(v3([w[0], w[1], w[2]]), v3([w[3], w[4], w[5]]))
}

fn bounds_words(b: &Bounds) -> [u32; 6] {
    [b.min.x, b.min.y, b.min.z, b.max.x, b.max.y, b.max.z].map(f32::to_bits)
}

fn assert_words(got: &[u32], want: &[u32]) {
    assert_eq!(got.len(), want.len());
    assert!(
        got.iter().zip(want).all(|(&a, &b)| same32(a, b)),
        "{got:08x?} != {want:08x?}"
    );
}

fn assert_list(facets: &[Facet], ids: &[u64], want: Words) {
    let got: Vec<u32> = facets
        .iter()
        .flat_map(|f| {
            let (p, v) = (f.plane, f.v);
            [
                p.n.x, p.n.y, p.n.z, p.d, v[0].x, v[0].y, v[0].z, v[1].x, v[1].y, v[1].z, v[2].x,
                v[2].y, v[2].z,
            ]
        })
        .map(f32::to_bits)
        .collect();
    assert_words(&got, want.0);
    assert_eq!(ids, want.1);
}

/// A world that answers each query from the first rule sharing a bit with its flags, else from
/// the default, and keeps what it was asked.
struct Rules {
    rules: &'static [(u32, Served)],
    default: Served,
    asked: Vec<Asked>,
}

impl FacetSource for Rules {
    fn query_facets(
        &mut self,
        body: &Bounds,
        query: &Bounds,
        flags: u32,
        facets: &mut Vec<Facet>,
        ids: &mut Vec<u64>,
    ) -> bool {
        self.asked
            .push((bounds_words(body), bounds_words(query), flags));
        let (w, i, ok) = self
            .rules
            .iter()
            .find(|r| r.0 & flags != 0)
            .map_or(self.default, |r| r.1);
        facets.extend(w.chunks(13).map(facet));
        ids.extend_from_slice(i);
        ok
    }
}

fn assert_asked(got: &[Asked], want: &[Asked]) {
    assert_eq!(got.len(), want.len());
    for (g, w) in got.iter().zip(want) {
        assert_words(&g.0, &w.0);
        assert_words(&g.1, &w.1);
        assert_eq!(g.2, w.2);
    }
}

/// A list fill: the boxes and flags it is given, what the world serves, and what it keeps.
struct FillPin {
    body: [u32; 6],
    query: [u32; 6],
    flags: u32,
    served: Served,
    ok: bool,
    kept: Words,
}

fn check_fill(p: &FillPin, query_only: bool) {
    let mut world = Rules {
        rules: &[],
        default: p.served,
        asked: vec![],
    };
    let (mut facets, mut ids) = (vec![Facet::default()], vec![0]);
    let ok = if query_only {
        fill_facets_in(&mut world, &bounds(p.query), p.flags, &mut facets, &mut ids)
    } else {
        let (body, query) = (bounds(p.body), bounds(p.query));
        fill_facets(&mut world, &body, &query, p.flags, &mut facets, &mut ids)
    };
    assert_eq!(ok, p.ok);
    assert_asked(&world.asked, &[(p.body, p.query, p.flags)]);
    assert_list(&facets, &ids, p.kept);
}

/// A gather: the block, the unit, the call's arguments, the cached box and the lists before,
/// the world's answers, and the result, the queries, the lists and the cached box after.
struct GatherPin {
    /// Position, `+0x44`, `+0x48`, pitch, radius, height, step height, fall ms, fall start
    /// height, fall speed.
    block: [u32; 12],
    unit: [bool; 3],
    args: &'static [u32],
    cached: [u32; 6],
    movement: Words,
    liquid: Words,
    rules: &'static [(u32, Served)],
    default: Served,
    ok: bool,
    calls: &'static [Asked],
    movement_after: Words,
    liquid_after: Words,
    cached_after: [u32; 6],
}

fn check_gather(p: &GatherPin, step: bool) {
    let w = p.block;
    let b = MoveBlock {
        position: v3([w[0], w[1], w[2]]),
        flags: w[3],
        flags2: w[4] as u16,
        pitch: f(w[5]),
        collision_radius: f(w[6]),
        collision_height: f(w[7]),
        step_height: f(w[8]),
        fall_time_ms: w[9],
        fall_start_z: f(w[10]),
        fall_velocity: f(w[11]),
        ..MoveBlock::default()
    };
    let mut lists = FacetLists {
        movement: p.movement.0.chunks(13).map(facet).collect(),
        movement_ids: p.movement.1.to_vec(),
        liquid: p.liquid.0.chunks(13).map(facet).collect(),
        liquid_ids: p.liquid.1.to_vec(),
        query_box: bounds(p.cached),
    };
    let mut world = Rules {
        rules: p.rules,
        default: p.default,
        asked: vec![],
    };
    let mut g = Gather {
        mover: unit(p.unit),
        transport: None,
        world: &mut world,
    };
    let a = p.args;
    let ok = if step {
        g.for_step(&b, &mut lists, f(a[0]), a[1], v3([a[2], a[3], a[4]]))
    } else {
        g.for_move(&b, &mut lists, v3([a[0], a[1], a[2]]))
    };
    assert_eq!(ok, p.ok);
    assert_asked(&world.asked, p.calls);
    assert_list(&lists.movement, &lists.movement_ids, p.movement_after);
    assert_list(&lists.liquid, &lists.liquid_ids, p.liquid_after);
    assert_words(&bounds_words(&lists.query_box), &p.cached_after);
}

/// `0x986e10`.
#[test]
fn at_986e10() {
    for &(z, flags, ms, z0, v, want) in &[
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0xc2700000,
            0xc04e000000000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000c2d,
            0x00000000,
            0xc2700000,
            0x3fc0b039cc569800,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x80000000,
            0x0000000000000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x000000fa,
            0x00000000,
            0x80000000,
            0x40134a85ef5f62ae,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x7fc00000,
            0x7ff8000000000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x7f800000,
            0x404e12f1c0000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0xff800000,
            0xfff0000000000000,
        ),
        (
            0x00000000,
            0x00001000,
            0x00000000,
            0x00000000,
            0xc2700000,
            0xc04e000000000000,
        ),
        (
            0x00000000,
            0x00001000,
            0x00000c2d,
            0x00000000,
            0xc2700000,
            0x3fc0b039cc569800,
        ),
        (
            0x00000000,
            0x00001000,
            0x00000000,
            0x00000000,
            0x80000000,
            0x0000000000000000,
        ),
    ] {
        let b = block(z, flags, ms, z0, v);
        same(fall_speed(&b), want);
    }
}

/// `0x986e80`.
#[test]
fn at_986e80() {
    for &(z, flags, ms, z0, v, want) in &[
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0xc2700000,
            0x0000000000000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x80000000,
            0x0000000000000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x7fc00000,
            0x0000000000000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x7f800000,
            0x0000000000000000,
        ),
        (
            0x00000000,
            0x00001000,
            0x00000000,
            0x00000000,
            0xc2700000,
            0x4008e1c66c000000,
        ),
        (
            0x00000000,
            0x00001000,
            0x00000000,
            0x00000000,
            0x80000000,
            0x0000000000000000,
        ),
        (
            0x00000000,
            0x00001000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x8000000000000000,
        ),
        (
            0x00000000,
            0x00001000,
            0x00000000,
            0x00000000,
            0x40dffffe,
            0xbfd7391f62eb2580,
        ),
        (
            0x00000000,
            0x00001000,
            0x00000000,
            0x00000000,
            0x7fc00000,
            0x7ff8000000000000,
        ),
        (
            0x00000000,
            0x00001000,
            0x00000000,
            0x00000000,
            0x7f800000,
            0xfff0000000000000,
        ),
    ] {
        let b = block(z, flags, ms, z0, v);
        same(peak_time(&b), want);
    }
}

/// `0x986f70`.
#[test]
fn at_986f70() {
    for &(z, flags, ms, z0, v, a0, want) in &[
        (
            0xc3d89ba7,
            0x00000000,
            0x00000309,
            0x43aabcad,
            0xc2700000,
            0x00000000,
            0xc07b1374e0000000,
        ),
        (
            0x42debc55,
            0x00000000,
            0x00000309,
            0xc3cea39e,
            0xc2700000,
            0x000001f4,
            0x4054f1decf000000,
        ),
        (
            0xc2bd3ede,
            0x00000000,
            0x00000309,
            0x414ee1d6,
            0x80000000,
            0x00000000,
            0xc057a7dbc0000000,
        ),
        (
            0x43be2f3e,
            0x00000000,
            0x00000309,
            0x438a41ae,
            0x80000000,
            0x00000001,
            0x4077c5e7ca1d3565,
        ),
        (
            0x437dfee2,
            0x00001000,
            0x00000309,
            0xc3f5d455,
            0xc2700000,
            0x00000000,
            0x406fbfdc40000000,
        ),
        (
            0xc2e2a33e,
            0x00001000,
            0x00000309,
            0x43810ad4,
            0xc2700000,
            0x00000001,
            0xc05c583ea1cbaa6e,
        ),
        (
            0x42af32b9,
            0x00001000,
            0x00000309,
            0xc3939841,
            0x80000000,
            0x00000000,
            0x4055e65720000000,
        ),
        (
            0xc3aaf554,
            0x00001000,
            0x00000309,
            0x439f2041,
            0x80000000,
            0x00000001,
            0xc0755eaa75e2ca9b,
        ),
        (
            0xc3f18fa9,
            0x00002000,
            0x00000309,
            0x43aacfb0,
            0xc2700000,
            0x00000000,
            0xc07e31f520000000,
        ),
        (
            0x4322ca58,
            0x00002000,
            0x00000309,
            0x43b6b32d,
            0xc2700000,
            0x00000001,
            0x4064575f8f1a2ac9,
        ),
    ] {
        let b = block(z, flags, ms, z0, v);
        same(start_height_for(&b, a0), want);
    }
}

/// `0x987050`.
#[test]
fn at_987050() {
    for &(z, flags, ms, z0, v, a0, a1, want) in &[
        (
            0xc3d89ba7,
            0x00000000,
            0x00000309,
            0x43aabcad,
            0xc2700000,
            0x00000000,
            0xc3dc80bd,
            0x8000000000000000,
        ),
        (
            0xc2efa99b,
            0x00000000,
            0x00000309,
            0x430e863d,
            0xc2700000,
            0x00000001,
            0xc2efa99b,
            0xbfaeb70e5d536d79,
        ),
        (
            0xc3964daf,
            0x00000000,
            0x00000309,
            0x43f4784f,
            0xc2700000,
            0x0000ea60,
            0x80000000,
            0x40a94575d887dfad,
        ),
        (
            0xc2bd3ede,
            0x00000000,
            0x00000309,
            0x414ee1d6,
            0x80000000,
            0x00000000,
            0x4343f9e6,
            0x0000000000000000,
        ),
        (
            0x43be2f3e,
            0x00000000,
            0x00000309,
            0x438a41ae,
            0x80000000,
            0x00000001,
            0x80000000,
            0x3ee43a6ac928603f,
        ),
        (
            0xc3a64eb4,
            0x00000000,
            0x00000309,
            0xc3c75550,
            0x40dffffe,
            0x00000000,
            0xc3cc9bb8,
            0x0000000000000000,
        ),
        (
            0x437dfee2,
            0x00001000,
            0x00000309,
            0xc3f5d455,
            0xc2700000,
            0x00000000,
            0xc29881db,
            0x4079f67bc8000000,
        ),
        (
            0xc2e2a33e,
            0x00001000,
            0x00000309,
            0x43810ad4,
            0xc2700000,
            0x00000001,
            0x4311444c,
            0xc05c382de1cbaa6e,
        ),
        (
            0x427ef826,
            0x00001000,
            0x00000309,
            0xc3ee3793,
            0xc2700000,
            0x00000010,
            0x7fc00000,
            0x7ff8000000000000,
        ),
        (
            0x42af32b9,
            0x00001000,
            0x00000309,
            0xc3939841,
            0x80000000,
            0x00000000,
            0x7fc00000,
            0x7ff8000000000000,
        ),
    ] {
        let b = block(z, flags, ms, z0, v);
        same(drop_since_start(&b, a0, f32::from_bits(a1)), want);
    }
}

/// `0x9870d0`.
#[test]
fn at_9870d0() {
    for &(z, flags, ms, z0, v, a0, want) in &[
        (
            0xc3d89ba7,
            0x00000000,
            0x00000309,
            0x43aabcad,
            0xc2700000,
            0x00000000,
            0x8000000000000000,
        ),
        (
            0xc2efa99b,
            0x00000000,
            0x00000309,
            0x430e863d,
            0xc2700000,
            0x00000001,
            0xbfaeb70e5d536d79,
        ),
        (
            0xc3964daf,
            0x00000000,
            0x00000309,
            0x43f4784f,
            0xc2700000,
            0x0000ea60,
            0x40a94575d887dfad,
        ),
        (
            0xc2bd3ede,
            0x00000000,
            0x00000309,
            0x414ee1d6,
            0x80000000,
            0x00000000,
            0x0000000000000000,
        ),
        (
            0x43be2f3e,
            0x00000000,
            0x00000309,
            0x438a41ae,
            0x80000000,
            0x00000001,
            0x3ee43a6ac928603f,
        ),
        (
            0xc3a64eb4,
            0x00000000,
            0x00000309,
            0xc3c75550,
            0x40dffffe,
            0x00000000,
            0x0000000000000000,
        ),
        (
            0x437dfee2,
            0x00001000,
            0x00000309,
            0xc3f5d455,
            0xc2700000,
            0x00000000,
            0x40874d3c60000000,
        ),
        (
            0xc2e2a33e,
            0x00001000,
            0x00000309,
            0x43810ad4,
            0xc2700000,
            0x00000001,
            0xc077376a2872ea9b,
        ),
        (
            0x42af32b9,
            0x00001000,
            0x00000309,
            0xc3939841,
            0x80000000,
            0x00000000,
            0x4077ec9de8000000,
        ),
        (
            0xc3aaf554,
            0x00001000,
            0x00000309,
            0x439f2041,
            0x80000000,
            0x00000001,
            0xc084a1594af1654e,
        ),
    ] {
        let b = block(z, flags, ms, z0, v);
        same(drop_since_start_here(&b, a0), want);
    }
}

/// `0x988280`.
#[test]
fn at_988280() {
    for &(z, flags, ms, z0, v, a0, a1, want) in &[
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0xc2700000,
            0x00000000,
            0x00000000,
            0x4018e1c66c000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0xc2700000,
            0x00000000,
            0x00000001,
            0x0000000000000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x80000000,
            0x00000000,
            0x00000000,
            0x0000000000000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x80000000,
            0x3f000000,
            0x00000000,
            0x3fcd248f29972351,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x80000000,
            0x7fc00000,
            0x00000000,
            0x7ff8000000000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x40dffffe,
            0xc0400000,
            0x00000000,
            0xbfd7391f62eb2580,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x7fc00000,
            0x00000000,
            0x00000000,
            0x7ff8000000000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x7f800000,
            0x00000000,
            0x00000000,
            0x0000000000000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x7f800000,
            0xc0400000,
            0x00000000,
            0xbfa9be9e06e4609a,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0x7f800000,
            0x3f000000,
            0x00000000,
            0x3f810650e2f8ce3c,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0xff800000,
            0x00000000,
            0x00000000,
            0x7ff0000000000000,
        ),
        (
            0x00000000,
            0x00000000,
            0x00000000,
            0x00000000,
            0xff800000,
            0x00000000,
            0x00000001,
            0xfff8000000000000,
        ),
    ] {
        let b = block(z, flags, ms, z0, v);
        same(time_to_drop(&b, f32::from_bits(a0), a1 != 0), want);
    }
}

/// `0x986fb0`.
#[test]
fn at_986fb0() {
    for &(z, flags, ms, z0, v, spline, want) in &[
        (
            0x4382874a,
            0x00003000,
            0x00000000,
            0x7fc00000,
            0xc0fe93d7,
            None,
            0x7ff8000000000000,
        ),
        (
            0xc2ae2b0f,
            0x00003000,
            0x00000000,
            0x80000000,
            0x40e00002,
            None,
            0x4055c561e0000000,
        ),
        (
            0xc392564d,
            0x00003000,
            0x00000000,
            0xc3ed8d32,
            0x42709791,
            None,
            0x0000000000000000,
        ),
        (
            0xc3c3a75b,
            0x00002000,
            0x00000000,
            0x80000000,
            0xc1d42848,
            None,
            0x40799892fe42da2f,
        ),
        (
            0x43297725,
            0x00001000,
            0x00000000,
            0x80000000,
            0x7149f2ca,
            None,
            0x0000000000000000,
        ),
        (
            0xc35571af,
            0x20002000,
            0x00000000,
            0x43c0a11b,
            0x40e00002,
            Some((0x00000000, 0x4058ae59, 0x4058a0fa, 0x419a542f)),
            0x4082b59f28000000,
        ),
        (
            0x42eab40c,
            0x20002000,
            0x00000000,
            0x00000000,
            0xc1cf1243,
            Some((0x00000000, 0xe52136e2, 0xe52136e2, 0x80000000)),
            0x0000000000000000,
        ),
        (
            0xc3ba343f,
            0x20001000,
            0x00000000,
            0x7fc00000,
            0x7149f2ca,
            Some((0x00000000, 0xbcb305e8, 0xbcb305e8, 0x7fc00000)),
            0x7ff8000000000000,
        ),
        (
            0xc377b3e0,
            0x00001000,
            0x00000000,
            0x00000000,
            0xff800000,
            Some((0x00000000, 0x42978e3a, 0x429784a7, 0xc1c3bc52)),
            0x7ff0000000000000,
        ),
        (
            0xc3240c85,
            0x00002000,
            0x00000000,
            0x00000000,
            0xc20da039,
            Some((0x00000200, 0x7c6947fc, 0x7c695931, 0x419a542f)),
            0xc2c43a642dbf023e,
        ),
    ] {
        let mut b = block(z, flags, ms, z0, v);
        b.spline = spline.map(
            |(flags, time_ms, effect_start_ms, a): (u32, u32, u32, u32)| SplineFall {
                flags,
                time_ms,
                effect_start_ms,
                vertical_acceleration: f32::from_bits(a),
                fall_time_ms: 0,
                position: Default::default(),
            },
        );
        same(drop_below_apex(&b), want);
    }
}

/// `0x986f00`.
#[test]
fn at_986f00() {
    for (a, want) in [
        ([0x00000000, 0x00000000, 0xc2700000], 0x8000000000000000),
        ([0x00000000, 0x00000000, 0x80000000], 0x0000000000000000),
        ([0x00000000, 0x00000000, 0x40dffffe], 0x0000000000000000),
        ([0x00000000, 0x00000000, 0x7fc00000], 0x7ff8000000000000),
        ([0x00000000, 0x00000000, 0x7f800000], 0x0000000000000000),
        ([0x00000000, 0x00000000, 0xff800000], 0xfff8000000000000),
        ([0x00000000, 0x00000001, 0xc2700000], 0x8000000000000000),
        ([0x00000000, 0x00000001, 0x80000000], 0x0000000000000000),
        ([0x00000000, 0x00000001, 0x40dffffe], 0x0000000000000000),
        ([0x00000000, 0x00000001, 0x7fc00000], 0x7ff8000000000000),
        ([0x00000000, 0x00000001, 0x7f800000], 0x0000000000000000),
        ([0x00000000, 0x00000001, 0xff800000], 0xfff8000000000000),
    ] {
        same(
            drop_after(f32::from_bits(a[0]), a[1] != 0, f32::from_bits(a[2])),
            want,
        );
    }
}

/// `0x988220`.
#[test]
fn at_988220() {
    for (a, want) in [
        ([0x00000000, 0x00000000], 0x0000000000000000),
        ([0xbf800000, 0x00000000], 0x0000000000000000),
        ([0x33d6bf95, 0x00000000], 0x3f1ab113cb6af196),
        ([0x7fc00000, 0x00000000], 0x7ff8000000000000),
        ([0x7f800000, 0x00000000], 0x7ff0000000000000),
        ([0xff800000, 0x00000000], 0x0000000000000000),
        ([0x00000000, 0x00000001], 0x0000000000000000),
        ([0xbf800000, 0x00000001], 0x0000000000000000),
        ([0x33d6bf95, 0x00000001], 0x3f1ab113cb6af196),
        ([0x7fc00000, 0x00000001], 0x7ff8000000000000),
    ] {
        same(
            time_to_drop_from_rest(f32::from_bits(a[0]), a[1] != 0),
            want,
        );
    }
}

/// `0x75cf80`.
#[test]
fn at_75cf80() {
    for &(z, flags, ms, z0, v, want) in &[
        (
            0xc2a5d013, 0x00000000, 0x00000000, 0xc2a7d013, 0xbf800000, 0x00000000,
        ),
        (
            0xc2633a3a, 0x00000000, 0x000001f4, 0xc2673a3a, 0xbf800000, 0x00002000,
        ),
        (
            0xc2b12a72, 0x00000000, 0x00000000, 0x7fc00000, 0xbf800000, 0x00000000,
        ),
        (
            0x3fc547df, 0x00000000, 0x000001f4, 0x7fc00000, 0xbf800000, 0x00002000,
        ),
        (
            0x3fea7844, 0x00000000, 0x00000000, 0x3f54f088, 0x80000000, 0x00000000,
        ),
        (
            0x41c55778, 0x00000000, 0x000001f4, 0x41bd5778, 0x80000000, 0x00002000,
        ),
        (
            0xc1b3f5b2, 0x00000000, 0x00000000, 0x7fc00000, 0x80000000, 0x00000000,
        ),
        (
            0xc238a974, 0x00000000, 0x000001f4, 0x7fc00000, 0x80000000, 0x00002000,
        ),
        (
            0x418db6e2, 0x00000000, 0x00000000, 0x4185b6e2, 0x7fc00000, 0x00000000,
        ),
        (
            0x424b85ab, 0x00000000, 0x000001f4, 0x424785ab, 0x7fc00000, 0x00002000,
        ),
        (
            0x4272b158, 0x00000000, 0x00000000, 0x7fc00000, 0x7fc00000, 0x00000000,
        ),
        (
            0xc2985715, 0x00000000, 0x000001f4, 0x7fc00000, 0x7fc00000, 0x00002000,
        ),
    ] {
        let mut b = block(z, flags, ms, z0, v);
        latch_far_fall(&mut b);
        assert_eq!(b.flags, want);
    }
}

/// `0x75c8f0`.
#[test]
fn at_75c8f0() {
    for (pos, h, r, want) in [
        (
            [0xc531c94d, 0xc5769ce8, 0x45714407],
            0x4001c71c,
            0x4006c5ab,
            [
                0xbf800000, 0x00000000, 0x00000000, 0xc531eafe, 0x3f800000, 0x00000000, 0x00000000,
                0x4531a79c, 0x00000000, 0x3f800000, 0x00000000, 0x45767b37, 0x00000000, 0xbf800000,
                0x00000000, 0xc576be99, 0x00000000, 0x00000000, 0x3f800000, 0xc5716479, 0xbf613036,
                0x00000000, 0xbef386a4, 0xc42688b2, 0x3f613036, 0x00000000, 0xbef386a4, 0x45879252,
                0x00000000, 0x3f613036, 0xbef386a4, 0x45a5d7ca, 0x00000000, 0xbf613036, 0xbef386a4,
                0xc4cc5a3c,
            ],
        ),
        (
            [0x449c5d7c, 0xc5609746, 0xc51d47ce],
            0xffc00000,
            0x403614f5,
            [
                0xbf800000, 0x00000000, 0x00000000, 0x449c0272, 0x3f800000, 0x00000000, 0x00000000,
                0xc49cb886, 0x00000000, 0x3f800000, 0x00000000, 0x456069c1, 0x00000000, 0xbf800000,
                0x00000000, 0xc560c4cb, 0x00000000, 0x00000000, 0x3f800000, 0xffc00000, 0xbf613036,
                0x00000000, 0xbef386a4, 0xc2c12446, 0x3f613036, 0x00000000, 0xbef386a4, 0xc50f94bf,
                0x00000000, 0x3f613036, 0xbef386a4, 0x44f580a0, 0x00000000, 0xbf613036, 0xbef386a4,
                0xc5882f18,
            ],
        ),
        (
            [0x4513a709, 0x441c3ae6, 0xc48d3d8e],
            0xff800000,
            0x3ffa1fcb,
            [
                0xbf800000, 0x00000000, 0x00000000, 0x451387c5, 0x3f800000, 0x00000000, 0x00000000,
                0xc513c64d, 0x00000000, 0x3f800000, 0x00000000, 0xc41cb7f6, 0x00000000, 0xbf800000,
                0x00000000, 0x441bbdd6, 0x00000000, 0x00000000, 0x3f800000, 0x7f800000, 0xbf613036,
                0x00000000, 0xbef386a4, 0x44c09560, 0x3f613036, 0x00000000, 0xbef386a4, 0xc523788b,
                0x00000000, 0x3f613036, 0xbef386a4, 0xc487e473, 0x00000000, 0xbf613036, 0xbef386a4,
                0x41445e6a,
            ],
        ),
        (
            [0xc4de4f40, 0x456d5f1a, 0x444058d8],
            0x40c3f967,
            0xff800000,
            [
                0xbf800000, 0x00000000, 0x00000000, 0x7f800000, 0x3f800000, 0x00000000, 0x00000000,
                0x7f800000, 0x00000000, 0x3f800000, 0x00000000, 0x7f800000, 0x00000000, 0xbf800000,
                0x00000000, 0x7f800000, 0x00000000, 0x00000000, 0x3f800000, 0xc441e0cb, 0xbf613036,
                0x00000000, 0xbef386a4, 0xc495cf25, 0x3f613036, 0x00000000, 0xbef386a4, 0x44f14be5,
                0x00000000, 0x3f613036, 0xbef386a4, 0xc539ee1a, 0x00000000, 0xbf613036, 0xbef386a4,
                0x4567ac7a,
            ],
        ),
    ] {
        let planes = body_planes(v3(pos), f32::from_bits(h), f32::from_bits(r));
        assert_planes(&planes, &want);
    }
}

/// `0x75ca80`: the points.
#[test]
fn at_75ca80() {
    for (pos, h, r, want) in [
        (
            [0xc5292af5, 0x454acc46, 0xc3d807fd],
            0x40e50afe,
            0x40854404,
            [
                0xc5292af5, 0x454acc46, 0xc3d807fd, 0xc5296d97, 0x454a89a4, 0xc3d42e25, 0xc5296d97,
                0x454b0ee8, 0xc3d42e25, 0xc528e853, 0x454b0ee8, 0xc3d42e25, 0xc528e853, 0x454a89a4,
                0xc3d42e25, 0xc5296d97, 0x454a89a4, 0xc3d473d1, 0xc5296d97, 0x454b0ee8, 0xc3d473d1,
                0xc528e853, 0x454b0ee8, 0xc3d473d1, 0xc528e853, 0x454a89a4, 0xc3d473d1,
            ],
        ),
        (
            [0xc117080c, 0xc0e7b873, 0xc4ab2c91],
            0x4001c71c,
            0xff800000,
            [
                0xc117080c, 0xc0e7b873, 0xc4ab2c91, 0x7f800000, 0x7f800000, 0xff800000, 0x7f800000,
                0xff800000, 0xff800000, 0xff800000, 0xff800000, 0xff800000, 0xff800000, 0x7f800000,
                0xff800000, 0x7f800000, 0x7f800000, 0xc4aaebad, 0x7f800000, 0xff800000, 0xc4aaebad,
                0xff800000, 0xff800000, 0xc4aaebad, 0xff800000, 0x7f800000, 0xc4aaebad,
            ],
        ),
        (
            [0x4575c82d, 0x4523b2bb, 0xc5119011],
            0x4001c71c,
            0x3f8fd97e,
            [
                0x4575c82d, 0x4523b2bb, 0xc5119011, 0x4575b632, 0x4523a0c0, 0xc5116ed0, 0x4575b632,
                0x4523c4b6, 0xc5116ed0, 0x4575da28, 0x4523c4b6, 0xc5116ed0, 0x4575da28, 0x4523a0c0,
                0xc5116ed0, 0x4575b632, 0x4523a0c0, 0xc5116f9f, 0x4575b632, 0x4523c4b6, 0xc5116f9f,
                0x4575da28, 0x4523c4b6, 0xc5116f9f, 0x4575da28, 0x4523a0c0, 0xc5116f9f,
            ],
        ),
    ] {
        let b = body(v3(pos), f32::from_bits(h), f32::from_bits(r));
        let got: Vec<u32> = b
            .points
            .iter()
            .flat_map(|p| [p.x, p.y, p.z])
            .map(f32::to_bits)
            .collect();
        assert_eq!(got, want);
    }
}

/// `0x75bc50`.
#[test]
fn at_75bc50() {
    for (verts, idx, normal, offset, init, ok, want) in [
        (
            [
                0x44efc136, 0xc47ab764, 0x438c5b93, 0x44eae0d7, 0xc471abe3, 0x43989e5a, 0x44e6c9fa,
                0xc47710c4, 0x43940a0e,
            ],
            0x00000201,
            [0x3dace6a2, 0xbefd798f, 0x3f5d5fc9],
            [0x3bdde887, 0xbc0af4dd, 0xbcd177a9],
            [
                0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000,
                0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000,
                0x3f800000, 0x00000000,
            ],
            true,
            [
                0xbedc80d4, 0x3f50fc2b, 0xbec50951, 0x44d67b7e, 0xbe08cd76, 0xbf735f67, 0x3e8f5525,
                0xc441ef70, 0x3f26b13a, 0x3f4143e5, 0xbd9fa5d8, 0xc3eaf694, 0x3dace6a2, 0xbefd798f,
                0x3f5d5fc9, 0xc4614946,
            ],
        ),
        (
            [
                0x44bd2c0d, 0xc4e03d03, 0xc391177f, 0x44bd3710, 0xc4e027dc, 0xc3915094, 0x44bd3710,
                0xc4e027dc, 0xc3915094,
            ],
            0x00000201,
            [0x00000000, 0x00000000, 0x3f800000],
            [0xbfaffe72, 0x3fc49f82, 0xc091c433],
            [
                0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000,
                0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000,
                0x3f800000, 0x00000000,
            ],
            false,
            [
                0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000,
                0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000,
                0x3f800000, 0x00000000,
            ],
        ),
        (
            [
                0x439cb203, 0xc404b8a6, 0x4333289d, 0x439a4f07, 0xc4060e17, 0x43369334, 0x439da13b,
                0xc4063be6, 0x432e6ac4,
            ],
            0x00010200,
            [0x3f3cc2a8, 0xbe857106, 0x3f1f8aec],
            [0xbc9301c4, 0x3cabec04, 0x3b4620b4],
            [
                0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000,
                0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000,
                0x3f800000, 0x00000000,
            ],
            true,
            [
                0x3f1c3389, 0x3f18c7f1, 0xbf0565f8, 0x435af898, 0xbf2fded3, 0xbf036aa3, 0xbf03a9df,
                0x41f53789, 0x3ecc9f6b, 0x3e5a6e62, 0x3f643972, 0xc32bb957, 0x3f3cc2a8, 0xbe857106,
                0x3f1f8aec, 0xc3f089f9,
            ],
        ),
        (
            [
                0xc48efe7e, 0x441a6945, 0x43a5c3fe, 0xc48f128b, 0x441a5b17, 0x43a59842, 0xc48efec8,
                0x441a430d, 0x43a5d2b5,
            ],
            0x00000201,
            [0xbf046e4f, 0x3e2d616c, 0x3f56c103],
            [0xbc975e7c, 0x3ad76da7, 0xbca95fd1],
            [
                0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000,
                0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000,
                0x3f800000, 0x00000000,
            ],
            true,
            [
                0xbf30e3da, 0xbeda64c5, 0x3f1567c7, 0xc4343364, 0x3f3b9ac2, 0xbe0ea393, 0xbf2a7f01,
                0x448f2512, 0xbf05cc35, 0x3f2cce8e, 0x3f054fc2, 0xc4946e8e, 0xbf046e4f, 0x3e2d616c,
                0x3f56c103, 0xc4739d94,
            ],
        ),
    ] {
        let verts: Vec<Vec3> = verts.chunks(3).map(|c| v3([c[0], c[1], c[2]])).collect();
        let ib = u32::to_le_bytes(idx);
        let mut planes: [Plane; 4] = std::array::from_fn(|i| plane(&init[i * 4..]));
        assert_eq!(
            prism_planes(
                &verts,
                [ib[0], ib[1], ib[2]],
                v3(normal),
                v3(offset),
                &mut planes
            ),
            ok
        );
        assert_planes(&planes, &want);
    }
}

/// `0x75d2d0`.
#[test]
fn at_75d2d0() {
    for (f, want) in [
        (
            [
                0xbf0fd310, 0x3f129ad3, 0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            false,
        ),
        (
            [
                0x3f1afc42, 0xbecc4e31, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            true,
        ),
        (
            [
                0xbe9108d5, 0x3d8ca722, 0x3f248dbb, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            true,
        ),
        (
            [
                0xbe6ec8a3, 0xbf598de5, 0x7fc00000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            false,
        ),
        (
            [
                0x3f462578, 0xbe511774, 0x7f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            false,
        ),
        (
            [
                0xbf6ff660, 0xbf15e2cc, 0x3e2b73b0, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            true,
        ),
        (
            [
                0x3ee602ce, 0xbf6500d7, 0xbf24932e, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            false,
        ),
        (
            [
                0xbf34ec30, 0xbf08027b, 0xbf24913b, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            false,
        ),
    ] {
        assert_eq!(is_steep(&facet(&f)), want);
    }
}

/// `0x75de40`.
#[test]
fn at_75de40() {
    let cases: &[(&[u32], bool)] = &[
        (
            &[
                0xbebde3f5, 0x3f34cedb, 0x3f50325f, 0xc08e42f2, 0xbf088c71, 0x3eaaf8e6, 0x3f7ffff0,
                0x40533a61, 0xbf7f9a06, 0x3e3fc079, 0x3efc5a5b, 0x4059a471,
            ],
            false,
        ),
        (
            &[
                0x3dc221c5, 0xbf5aa907, 0xbf800000, 0xbf09af8e, 0x3f432d18, 0x3eaa3d48, 0x3f7ffff9,
                0xc0bd03c7, 0x3ebee7aa, 0xbe890f4d, 0x3f7fffef, 0xc0c20acf, 0x3f7f935f, 0xbf170eb0,
                0xbf00ef87, 0x3f8d3360, 0xbd68a41f, 0xbeefd8da, 0x00000000, 0x40f8974b, 0xbe756f26,
                0xbe83536f, 0xbf800000, 0xc0fdc2a1,
            ],
            true,
        ),
        (
            &[
                0xbeef69a0, 0x3f756140, 0x3f7ffff0, 0xc0ee63cf, 0x3e92eac5, 0xbf37ae14, 0x3f800003,
                0x40c6fad7, 0xbe7c97a0, 0xbd907fe9, 0xbcddfb50, 0xc0af892b, 0x3d88c929, 0x3f6c37ab,
                0xbee5b774, 0x40b8bf9e, 0xbf37521b, 0x3f00e570, 0x7f800000, 0x40b4987a, 0x3f5022bd,
                0xbf259807, 0x3f7ffff9, 0x409aec5c, 0xbf1e162e, 0xbeccad83, 0x3f7d70a4, 0x407b2ac5,
            ],
            true,
        ),
        (
            &[
                0x3ea75028, 0x3f1f8867, 0xbf6dd38f, 0xbf137d0b, 0xbf38dd3d, 0xbde90842, 0xbf715e4c,
                0xbf95ac6c, 0x3eec84bb, 0x3e1f7c0e, 0xbbddf2f4, 0x40c9597b, 0xbf3a52d2, 0x3e73716b,
                0x3f5c3c41, 0x40612176, 0x3f29029a, 0xbf34ca22, 0xbf3fd5ad, 0xbed9fa55, 0xbe005871,
                0x3f0b09bc, 0x3f80000a, 0x405f6265, 0xbe30973d, 0xbf7f98ff, 0xbe8dbc01, 0xbffbc7c3,
                0xbf4dff4f, 0x3f71fc77, 0x7fc00000, 0x40a5800a,
            ],
            false,
        ),
        (
            &[
                0x3ea0d423, 0x3ec3b308, 0x3f7ffff9, 0x40d67243, 0x3f38d954, 0x3ea1b029, 0x3f800000,
                0xc084517c, 0xbd4cbd4f, 0x3db187b5, 0xbed9ff51, 0x406f6eeb, 0x3e670b24, 0xbf2c575a,
                0x7fc00000, 0xc0d0509f, 0xbf224bd5, 0x3e8641eb, 0x00000000, 0x40957709,
            ],
            true,
        ),
        (
            &[
                0x3e6afc93, 0xbf5f7d3e, 0x7fc00000, 0x4074658b, 0xbeb5b5ed, 0x3f7ebf2a, 0x7fc00000,
                0xc000a0d9, 0xbf60d91d, 0xbf50304f, 0x3ea30acc, 0xc04401c3, 0xbf2c0256, 0xbea976e8,
                0x3f7d70a4, 0xc0b9f45b, 0x3f1ed36f, 0xbf5b7e39, 0xbf800000, 0xc0f2c044,
            ],
            false,
        ),
    ];
    for &(w, want) in cases {
        let planes: Vec<Plane> = w.chunks(4).map(plane).collect();
        assert_eq!(has_level_plane(&planes), want);
    }
}

/// `0x75d0a0`.
#[test]
fn at_75d0a0() {
    for (f, point, want) in [
        (
            [
                0xbf35e436, 0xbe9be82c, 0x3f226730, 0x409aa9ee, 0x41284718, 0x41f5d312, 0x419747fa,
                0xbe53e7ab, 0x41c2f077, 0x407621fd, 0x410e059d, 0x41966cf0, 0x413592a7,
            ],
            [0x3fe77604, 0x41cd22a9, 0x7f800000],
            true,
        ),
        (
            [
                0xbf35e436, 0xbe9be82d, 0x3f226730, 0x41e0e3d6, 0x4206c65c, 0x424420f4, 0x4187adf7,
                0x41ba9e06, 0x426f25a8, 0x41282f8f, 0x41b2ee5e, 0x42235510, 0x3eacf061,
            ],
            [0x41d77ddf, 0x7f800000, 0x410ee858],
            false,
        ),
        (
            [
                0xbf35e436, 0xbe9be82d, 0x3f226730, 0x4124eccd, 0x419c7eb4, 0x40fe5d4e, 0x41179eea,
                0x41af7c96, 0x419ccf1b, 0x418dd361, 0x412482bc, 0x418644b5, 0x4054b269,
            ],
            [0x41a4c235, 0x4180dfba, 0x7fc00000],
            true,
        ),
        (
            [
                0xbea77823, 0xbe0f8b88, 0x3f6f3ded, 0xbf9b7008, 0x41cfb13b, 0xc125b72f, 0x410d5165,
                0x42011226, 0xc18f8714, 0x411e6e7f, 0x41fc213a, 0xc1069c9a, 0x413116fa,
            ],
            [0x7f800000, 0xc146dc71, 0x41090e0a],
            false,
        ),
        (
            [
                0xbf35e435, 0xbe9be831, 0x3f226730, 0x417c3f9a, 0x41ede5d7, 0x4145784e, 0x41660d1a,
                0x41c10446, 0x41b47541, 0x414ff8bd, 0x41b31e25, 0x4156fe0e, 0x40d596da,
            ],
            [0x4186f390, 0x3fe23b58, 0x80000000],
            false,
        ),
        (
            [
                0x00000000, 0x00000000, 0x3f800000, 0xc1200000, 0xc1875733, 0xbf9a00c7, 0x41200000,
                0xc165f6ed, 0xc0d282f9, 0x41200000, 0xc1122e27, 0xbfae184e, 0x41200000,
            ],
            [0xc11fb64c, 0xbfe41e2f, 0x40e0db7a],
            true,
        ),
        (
            [
                0xbe0db9a8, 0xbd72f54e, 0x3f7d14c3, 0xc1606078, 0xc142ebbd, 0xc2183ccf, 0x41232384,
                0xc175ddb1, 0xc214a748, 0x411cddda, 0xc15dff4b, 0xc21de1ea, 0x411dfe46,
            ],
            [0xc16f838f, 0xc2450b5d, 0x412e5947],
            false,
        ),
        (
            [
                0x00000000, 0x00000000, 0x3f800000, 0xc1200000, 0x423e1345, 0xc21f1aac, 0x41200000,
                0x4223845b, 0xc21cbb4b, 0x41200000, 0x4234ffff, 0xc23955cf, 0x41200000,
            ],
            [0x422ddc91, 0xc22d5243, 0x412a39b7],
            true,
        ),
    ] {
        assert_eq!(covers(&facet(&f), v3(point)), want);
    }
}

/// `0x75d340`.
#[test]
fn at_75d340() {
    for (f, pos, delta, controlled, want) in [
        (
            [
                0xbf35e436, 0xbe9be82c, 0x3f226730, 0x409aa9ee, 0x41284718, 0x41f5d312, 0x419747fa,
                0xbe53e7ab, 0x41c2f077, 0x407621fd, 0x410e059d, 0x41966cf0, 0x413592a7,
            ],
            [0x40261a23, 0x41c96aa7, 0x7f800000],
            [0xbf497c86, 0x3eee009d, 0xbf40db3a],
            true,
            false,
        ),
        (
            [
                0xbf35e436, 0xbe9be82d, 0x3f226730, 0x41e0e3d6, 0x4206c65c, 0x424420f4, 0x4187adf7,
                0x41ba9e06, 0x426f25a8, 0x41282f8f, 0x41b2ee5e, 0x42235510, 0x3eacf061,
            ],
            [0x41d5f5a9, 0x7f800000, 0x411aabbc],
            [0x3e441ad7, 0xbe938795, 0xbf3c363c],
            false,
            false,
        ),
        (
            [
                0xbf35e436, 0xbe9be82d, 0x3f226730, 0x4124eccd, 0x419c7eb4, 0x40fe5d4e, 0x41179eea,
                0x41af7c96, 0x419ccf1b, 0x418dd361, 0x412482bc, 0x418644b5, 0x4054b269,
            ],
            [0x419fddc7, 0x41886560, 0x7fc00000],
            [0x3f1c8dd9, 0xbf70b4bf, 0x3dff92d8],
            false,
            true,
        ),
        (
            [
                0x00000000, 0x80000000, 0x3f800000, 0xc1200000, 0x423f7bc1, 0x420c0826, 0x41200000,
                0x42511758, 0x423274b9, 0x41200000, 0x421e2a40, 0x4227d9d2, 0x41200000,
            ],
            [0x422dd718, 0x421a9e14, 0x4138e6a4],
            [0x3ef6f3ff, 0xbea535e5, 0xbf35a2d5],
            true,
            true,
        ),
        (
            [
                0x00000000, 0x00000000, 0x3f800000, 0xc1200000, 0x423e1345, 0xc21f1aac, 0x41200000,
                0x4223845b, 0xc21cbb4b, 0x41200000, 0x4234ffff, 0xc23955cf, 0x41200000,
            ],
            [0x422eec6c, 0xc22f9a4e, 0x412183cc],
            [0xbe87ed91, 0x3f1202c8, 0x3f0b5eb3],
            false,
            true,
        ),
        (
            [
                0xbeffbbd8, 0xbe5b3347, 0x3f56e6ff, 0xbf441d84, 0x419c3ea0, 0xc18b97c0, 0x4101570f,
                0x41c2bfcd, 0xc152503a, 0x4140b912, 0x41813414, 0xc0fca43a, 0x4108243d,
            ],
            [0x41a1e610, 0xc186fa89, 0x4101a75f],
            [0x3f3a5422, 0x3f0fda5c, 0x3e6d92f9],
            false,
            false,
        ),
        (
            [
                0xbea77826, 0xbe0f8b8f, 0x3f6f3dec, 0xc17adf8f, 0xc195f7b5, 0xc1ad83f2, 0x40ded40f,
                0xc0618803, 0xc1e9091e, 0x4132cd2c, 0xc101e56d, 0xc18683af, 0x4136a0ce,
            ],
            [0xc14f7057, 0xc19b76ca, 0x40d6fd1a],
            [0xbf72cfb5, 0xbf2b6c66, 0x3f613b36],
            false,
            true,
        ),
        (
            [
                0xbedd62c4, 0xbe3dc25f, 0x3f61e762, 0xbf82d3ad, 0x41b9cb52, 0xc191161b, 0x410bac94,
                0x41d8a404, 0xc18c256c, 0x412bfa82, 0x41aeabf4, 0xc13d968a, 0x4115e597,
            ],
            [0x418c2517, 0xc17b6242, 0x413165ed],
            [0x3d9cbb5e, 0x3e81e4e0, 0xbf4d742d],
            false,
            false,
        ),
    ] {
        assert_eq!(supports(&facet(&f), v3(pos), v3(delta), controlled), want);
    }
}

/// `0x75b710`, among them polygons of ten and more vertices whose new vertices overwrite the
/// depths still to be read.
#[test]
fn at_75b710() {
    type Case = (
        &'static [u32],
        &'static [u32],
        [u32; 4],
        i32,
        &'static [u32],
        &'static [u32],
    );
    let cases: &[Case] = &[
        (
            &[
                0x428bc01f, 0x42ba6a4e, 0xc29a7fa2, 0x428b5fb5, 0x42b9e857, 0xc29af0e8, 0x4289dde6,
                0x42b21b7b, 0xc29fc5d0, 0x428b0ad0, 0x42ae88bf, 0xc2a120e8, 0x428c0f3a, 0x42acc134,
                0xc2a19af4, 0x428fd522, 0x42a8c1d8, 0xc2a1fe12, 0x428ffe01, 0x42a8a366, 0xc2a1fb72,
                0x42952373, 0x42a62002, 0xc2a0f362, 0x429b5cac, 0x42a5f236, 0xc29e2f7a, 0x42a2c479,
                0x42af6dfe, 0xc295bff3, 0x42a20cac, 0x42b39284, 0xc293e1ac,
            ],
            &[
                0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
                0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
            ],
            [0x3e4c6918, 0xbda921f4, 0x3f79f482, 0x428a0944],
            8,
            &[
                0x428c5b6e, 0x42ba3aa5, 0xc29a518c, 0x428bc01f, 0x42ba6a4e, 0xc29a7fa2, 0x428b5fb5,
                0x42b9e857, 0xc29af0e8, 0x4289dde6, 0x42b21b7b, 0xc29fc5d0, 0x428b0ad0, 0x42ae88bf,
                0xc2a120e8, 0x428c0f3a, 0x42acc134, 0xc2a19af4, 0x428fd522, 0x42a8c1d8, 0xc2a1fe12,
                0x428ffe01, 0x42a8a366, 0xc2a1fb72, 0x42952373, 0x42a62002, 0xc2a0f362, 0x4299f470,
                0x42a5fc91, 0xc29ecf8a, 0x429b68ae, 0x42a60197, 0xc29e21cc, 0x42a2c479, 0x42af6dfe,
                0xc295bff3, 0x42a20cac, 0x42b39284, 0xc293e1ac,
            ],
            &[
                0x00000008, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
                0xffffffff, 0xffffffff, 0x00000008, 0x00000008, 0xffffffff, 0xffffffff,
            ],
        ),
        (
            &[
                0xc054f423, 0x419804e2, 0x4247755f, 0xc036e635, 0x41750295, 0x42432209, 0xc01187cd,
                0x4149fc30, 0x42465d24, 0xbf57838f, 0x4121acd2, 0x4260c680, 0xbf4493d0, 0x4126dc35,
                0x42643326, 0xbf3bd1c8, 0x412bc71a, 0x42667f6f, 0xbf391d04, 0x413ee469, 0x426c321f,
                0xbf8a8a3a, 0x41751f96, 0x427213cd, 0xbfc87db2, 0x418ed807, 0x4270c9d4, 0xbfd59c92,
                0x41925885, 0x427010c0, 0xc02f0a86, 0x41aaded0, 0x4261cc89,
            ],
            &[
                0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
                0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
            ],
            [0x3db0f691, 0x3f623ceb, 0xbeeb7bab, 0x414b6f4c],
            0,
            &[
                0xc00214d3, 0x414330ba, 0x424ad0db, 0xbf57838f, 0x4121acd2, 0x4260c680, 0xbf4493d0,
                0x4126dc35, 0x42643326, 0xbf3bd1c8, 0x412bc71a, 0x42667f6f, 0xbf391d04, 0x413ee469,
                0x426c321f, 0xbf8a8a3a, 0x41751f96, 0x427213cd, 0xbfb6bc3d, 0x418907e4, 0x42712867,
                0xbfe91a00, 0x4195d926, 0x426e0729, 0xc02f0a86, 0x41aaded0, 0x4261cc89,
            ],
            &[
                0x00000000, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0x00000000,
                0x00000000, 0xffffffff,
            ],
        ),
        (
            &[
                0x42876857, 0xc26e8111, 0x42108476, 0x42883f5b, 0xc26beb69, 0x420d4f09, 0x428e125f,
                0xc261f1d8, 0x4204e445, 0x42a20311, 0xc2636633, 0x42260c0a, 0x42a0c560, 0xc268dc1d,
                0x422da548, 0x429f5293, 0xc26c5e52, 0x42318732, 0x429db067, 0xc26f6089, 0x42344195,
                0x429c07f1, 0xc271e068, 0x42360f70, 0x42980fc8, 0xc2767715, 0x4237f36d, 0x42946c3f,
                0xc2796bcc, 0x423781e6, 0x428b15f8, 0xc27bc609, 0x422d4334, 0x4288d01a, 0xc27a693f,
                0x4227667f,
            ],
            &[
                0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
                0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
            ],
            [0xbf67df48, 0xbed40d35, 0xbdb82473, 0x42358013],
            2,
            &[
                0x42910eeb, 0xc262299d, 0x4209db83, 0x42a20311, 0xc2636633, 0x42260c0a, 0x42a0c560,
                0xc268dc1d, 0x422da548, 0x429f5293, 0xc26c5e52, 0x42318732, 0x429db067, 0xc26f6089,
                0x42344195, 0x429c07f1, 0xc271e068, 0x42360f70, 0x42980fc8, 0xc2767715, 0x4237f36d,
                0x42946c3f, 0xc2796bcc, 0x423781e6, 0x428f2d0f, 0xc27abe38, 0x4231c01c, 0x4289ac76,
                0xc27aed56, 0x42299ed4, 0x4288d01a, 0xc27a693f, 0x4227667f,
            ],
            &[
                0x00000002, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
                0xffffffff, 0x00000002, 0x00000002, 0xffffffff,
            ],
        ),
        (
            &[
                0x422856e5, 0x4209575f, 0xc20a72b4, 0x42341509, 0x4201d459, 0xc20fdda6, 0x423b06f3,
                0x41f0bcd9, 0xc211e955, 0x423f7d0e, 0x41cd206d, 0xc2108488, 0x423e91bf, 0x41bca74a,
                0xc20e0e61, 0x423c17b4, 0x41aef69a, 0xc20af79f, 0x420b0eb3, 0x41b651db, 0xc1dbe6d5,
                0x4209e598, 0x41badb87, 0xc1db8921, 0x42072ff4, 0x41ca4dc8, 0xc1dbcd28, 0x42071c20,
                0x41caf761, 0xc1dbdc29, 0x4206a310, 0x41cfc738, 0xc1dc651a,
            ],
            &[
                0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
                0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
            ],
            [0x3e1c8378, 0x3f152dd2, 0x7f800000, 0xc26e0234],
            6,
            &[
                0x422856e5, 0x4209575f, 0xc20a72b4, 0x42341509, 0x4201d459, 0xc20fdda6, 0x423b06f3,
                0x41f0bcd9, 0xc211e955, 0x423f7d0e, 0x41cd206d, 0xc2108488, 0x423e91bf, 0x41bca74a,
                0xc20e0e61, 0x423c17b4, 0x41aef69a, 0xc20af79f, 0x420b0eb3, 0x41b651db, 0xc1dbe6d5,
                0x4209e598, 0x41badb87, 0xc1db8921, 0x42072ff4, 0x41ca4dc8, 0xc1dbcd28, 0x42071c20,
                0x41caf761, 0xc1dbdc29, 0x4206a310, 0x41cfc738, 0xc1dc651a,
            ],
            &[
                0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
                0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
            ],
        ),
        (
            &[
                0xc250d911, 0x42c2ef10, 0xc29bf067, 0xc250f1b1, 0x42bd247d, 0xc29ef0bc, 0xc253a42b,
                0x42b798a7, 0xc29eeb33, 0xc2545be5, 0x42b6a3a3, 0xc29ea277, 0xc25b3c7b, 0x42b12033,
                0xc299f2d9, 0xc25caa0c, 0x42b093e8, 0xc298a7c3, 0xc264ddd9, 0x42b2f515, 0xc28e4298,
                0xc263a234, 0x42bd9d26, 0xc289e951, 0xc260da07, 0x42c170f3, 0xc28af322, 0xc258b684,
                0x42c699f4, 0xc2913a44,
            ],
            &[
                0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
                0xffffffff, 0xffffffff, 0xffffffff,
            ],
            [0xbe2b81ca, 0x7f800000, 0xbf2188e5, 0x4161287f],
            7,
            &[],
            &[],
        ),
    ];
    for &(v, tags, pl, index, want_v, want_tags) in cases {
        let mut poly = polygon(v, tags);
        trim_to_plane(&mut poly, index, &plane(&pl));
        assert_polygon(&poly, want_v, want_tags);
    }
}

/// `0x75c0b0`.
#[test]
fn at_75c0b0() {
    type Case = (
        &'static [u32],
        &'static [u32],
        [u32; 36],
        usize,
        u32,
        [u32; 3],
        bool,
        u32,
        &'static [u32],
        &'static [u32],
    );
    let cases: &[Case] = &[
        (
            &[
                0xc2816617, 0xc28a3237, 0x42a0dd8a, 0xc28203fc, 0xc28b59db, 0x42a03479, 0xc284621c,
                0xc28b2b60, 0x42a0b366,
            ],
            &[0xffffffff, 0xffffffff, 0xffffffff],
            [
                0xbf800000, 0x00000000, 0x00000000, 0xc28fcf20, 0x3f800000, 0x00000000, 0x00000000,
                0x428bffee, 0x00000000, 0x3f800000, 0x00000000, 0x4289b9e7, 0x00000000, 0xbf800000,
                0x00000000, 0xc28d8919, 0x00000000, 0x00000000, 0x3f800000, 0xc2a512f8, 0xbf613036,
                0x00000000, 0xbef386a4, 0xc1c0f47a, 0x3f613036, 0x00000000, 0xbef386a4, 0x42c9694f,
                0x00000000, 0x3f613036, 0xbef386a4, 0x42c76956, 0x00000000, 0xbf613036, 0xbef386a4,
                0xc1b8f493,
            ],
            1,
            0x7f7fffff,
            [0xbf328c2d, 0xbf3754b6, 0xbcda50b4],
            false,
            0x7f7fffff,
            &[],
            &[],
        ),
        (
            &[
                0xc280b894, 0x42bd09ce, 0x3fd9155c, 0xc28208ed, 0x42bfcc87, 0x3fd37325, 0xc281ddf2,
                0x42c05766, 0x3ff50f86, 0xc27ebf6e, 0x42bebc69, 0x40429c71, 0xc27ea494, 0x42be7ee7,
                0x404055a3,
            ],
            &[0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff],
            [
                0xbf800000, 0x00000000, 0x00000000, 0xc2802a14, 0x3f800000, 0x00000000, 0x00000000,
                0x427a1e06, 0x00000000, 0x3f800000, 0x00000000, 0xc2bf8367, 0x00000000, 0xbf800000,
                0x00000000, 0x42bc6855, 0x00000000, 0x00000000, 0x3f800000, 0xc0be2670, 0xbf613036,
                0x00000000, 0xbef386a4, 0xc2591d44, 0x3f613036, 0x00000000, 0xbef386a4, 0x42646077,
                0x00000000, 0x3f613036, 0xbef386a4, 0xc2a44811, 0x00000000, 0xbf613036, 0xbef386a4,
                0x42a9e9ab,
            ],
            5,
            0x410e1e05,
            [0xbee0eeeb, 0xbf0ff0d9, 0xbf335af1],
            true,
            0x3ecec8bb,
            &[
                0xc280b894, 0x42bd09ce, 0x3fd9155c, 0xc28208ed, 0x42bfcc87, 0x3fd37325, 0xc281ddf2,
                0x42c05766, 0x3ff50f86, 0xc27ebf6e, 0x42bebc69, 0x40429c71, 0xc27ea494, 0x42be7ee7,
                0x404055a3,
            ],
            &[0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff],
        ),
        (
            &[
                0xc2a59509, 0x42741739, 0xc206c9eb, 0xc2a5c10c, 0x42723918, 0xc2040620, 0xc2a55582,
                0x427452cf, 0xc20170a7, 0xc2a52b2b, 0x42756cb0, 0xc2017644,
            ],
            &[0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff],
            [
                0xbf800000, 0x00000000, 0x00000000, 0xc2a5d1d7, 0x3f800000, 0x00000000, 0x00000000,
                0x42a39505, 0x00000000, 0x3f800000, 0x00000000, 0xc275c28c, 0x00000000, 0xbf800000,
                0x00000000, 0x427148e8, 0x00000000, 0x00000000, 0x3f800000, 0x41f81a4a, 0xbf613036,
                0x00000000, 0xbef386a4, 0xc2b04ef7, 0x3f613036, 0x00000000, 0xbef386a4, 0x4262e4f2,
                0x00000000, 0x3f613036, 0xbef386a4, 0xc28a8972, 0x00000000, 0xbf613036, 0xbef386a4,
                0x421759e7,
            ],
            2,
            0x7f7fffff,
            [0x3f7f3b92, 0x3cec141b, 0x3d930b58],
            false,
            0x7f7fffff,
            &[
                0xc2a54bc7, 0x4274b66e, 0xc201f614, 0xc2a55f66, 0x42742158, 0xc201ad80, 0xc2a55582,
                0x427452cf, 0xc20170a7, 0xc2a53bfb, 0x4274fcbf, 0xc2017409,
            ],
            &[0x00000007, 0x00000005, 0xffffffff, 0x00000007],
        ),
        (
            &[
                0xc2070500, 0x41d2392a, 0x42687fa7, 0xc2070d8a, 0x41d22df0, 0x42686fdd, 0xc2070d0a,
                0x41d17f3c, 0x426870c8, 0xc2070587, 0x41d17561, 0x42687ead, 0xc206f6ed, 0x41d1811a,
                0x426899af, 0xc206edd0, 0x41d2066e, 0x4268aa89, 0xc206f451, 0x41d22607, 0x42689e81,
                0xc206f5f7, 0x41d22ac7, 0x42689b76,
            ],
            &[
                0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff, 0xffffffff,
                0xffffffff,
            ],
            [
                0xbf800000, 0x00000000, 0x00000000, 0xc204789c, 0x3f800000, 0x00000000, 0x00000000,
                0x4201cdf2, 0x00000000, 0x3f800000, 0x00000000, 0xc1d3e472, 0x00000000, 0xbf800000,
                0x00000000, 0x41ce8f1c, 0x00000000, 0x00000000, 0x3f800000, 0xc2702499, 0xbf613036,
                0x00000000, 0xbef386a4, 0xbfc242a1, 0x3f613036, 0x00000000, 0xbef386a4, 0x4260a352,
                0x00000000, 0x3f613036, 0xbef386a4, 0x408a183a, 0x00000000, 0xbf613036, 0xbef386a4,
                0x42494e36,
            ],
            6,
            0x41200000,
            [0x3c661d96, 0xbf2ff7dc, 0xbf39e606],
            false,
            0x41200000,
            &[],
            &[],
        ),
    ];
    for &(v, tags, pw, index, dist, dir, ok, want_dist, want_v, want_tags) in cases {
        let mut poly = polygon(v, tags);
        let planes: [Plane; 9] = std::array::from_fn(|i| plane(&pw[i * 4..]));
        let mut d = f32::from_bits(dist);
        assert_eq!(
            first_contact(&mut poly, &planes, index, &mut d, v3(dir)),
            ok
        );
        assert_eq!(d.to_bits(), want_dist);
        assert_polygon(&poly, want_v, want_tags);
    }
}

/// `0x75c5a0`.
#[test]
fn at_75c5a0() {
    type Case = (
        &'static [u32],
        [u32; 3],
        &'static [u32],
        [u32; 36],
        usize,
        u32,
        u32,
        bool,
        u32,
        u32,
    );
    let cases: &[Case] = &[
        (
            &[
                0xbf0907d8, 0xbdbab13e, 0xbf56f975, 0xc2b45970, 0xc2384556, 0x424767b5, 0xc2a6dc54,
                0xc232856e, 0x423ec65d, 0xc2a83987, 0xc22661a6, 0x4245fd8f, 0xc2ac7c48, 0xbf509597,
                0xbe88d760, 0x3f03b56f, 0x41d47933, 0xc21d45f8, 0x4251fe2c, 0xc2ad3c87, 0xc21c9c28,
                0x42500970, 0xc2ad3820, 0xc21b78c2, 0x42519339, 0xc2abeb1a, 0xbeb1e95a, 0xbf4d04f7,
                0x3ef9b81e, 0x428aa239, 0xc22e839c, 0x42560004, 0xc2aab687, 0xc22ffee4, 0x425b9bd6,
                0xc2a6a2d4, 0xc2342cfb, 0x42561f35, 0xc2aca138,
            ],
            [0x3e5e7b73, 0xbe42e8be, 0x3f751677],
            &[
                0x3eceb6f5, 0xbedd39fb, 0xbf4e70f3, 0xc2025661, 0xbeb62936, 0xbf0ed598, 0x3f3fef20,
                0x42988268, 0x3e269268, 0xbf6aa3b6, 0x3ebb0abd, 0x42a9602f, 0xbdd661b2, 0xbd27ff2d,
                0x3f7e6080, 0x42a4bb12,
            ],
            [
                0xbf800000, 0x00000000, 0x00000000, 0xc22861e0, 0x3f800000, 0x00000000, 0x00000000,
                0x4225b736, 0x00000000, 0x3f800000, 0x00000000, 0xc24dc41e, 0x00000000, 0xbf800000,
                0x00000000, 0x424b1974, 0x00000000, 0x00000000, 0x3f800000, 0x42a68706, 0xbf613036,
                0x00000000, 0xbef386a4, 0xc29a9b6f, 0x3f613036, 0x00000000, 0xbef386a4, 0xc0753e67,
                0x00000000, 0x3f613036, 0xbef386a4, 0xc2ab0ca0, 0x00000000, 0xbf613036, 0xbef386a4,
                0x408c73e3,
            ],
            4,
            0x7f7fffff,
            0xeeeeeeee,
            false,
            0x7f7fffff,
            0xeeeeeeee,
        ),
        (
            &[
                0x3ecd8501, 0xbf4ae1bc, 0xbeeb13f7, 0xc253a99b, 0xc28bb2fa, 0xc2476d2e, 0xc2b4855f,
                0xc28c7ffb, 0xc2528741, 0xc2aba3c6, 0xc2871adb, 0xc24bcf40, 0xc2acb8be, 0xbf0aeb7c,
                0x3f3ff39a, 0x3ec1d2c3, 0x420c028c, 0xc28f77df, 0xc255bd49, 0xc2b2e7e3, 0xc28e21b5,
                0xc25ee381, 0xc2a7edce, 0xc28a9cdb, 0xc251a542, 0xc2affff8,
            ],
            [0x80000000, 0xbf800000, 0x80000000],
            &[0x00000000, 0x00000000, 0xbf800000, 0xc4883e72],
            [
                0xbf800000, 0x00000000, 0x00000000, 0xc28f4216, 0x3f800000, 0x00000000, 0x00000000,
                0x428decc0, 0x00000000, 0x3f800000, 0x00000000, 0x4251ec56, 0x00000000, 0xbf800000,
                0x00000000, 0xc2549700, 0x00000000, 0x00000000, 0x3f800000, 0x42afd8e2, 0xbf613036,
                0x00000000, 0xbef386a4, 0xc2d2ff6e, 0x3f613036, 0x00000000, 0xbef386a4, 0x419f71c4,
                0x00000000, 0x3f613036, 0xbef386a4, 0x406b1835, 0x00000000, 0xbf613036, 0xbef386a4,
                0xc2b27bbf,
            ],
            2,
            0x41200000,
            0xeeeeeeee,
            true,
            0x00000000,
            0x00000001,
        ),
        (
            &[
                0x3f1a0c77, 0x3f36aa64, 0x3eb7b864, 0x42bcf10e, 0xc2bb0ccd, 0xc1e42b97, 0xc246e10d,
                0xc2be2447, 0xc1fa6feb, 0xc2265ed9, 0xc2b823e0, 0xc1fcc514, 0xc2382e2f, 0x3f1a0c77,
                0x3f36aa64, 0x3eb7b864, 0x42bcf10e, 0xc2bb0ccd, 0xc1e42b97, 0xc246e10d, 0xc2be2447,
                0xc1fa6feb, 0xc2265ed9, 0xc2b823e0, 0xc1fcc514, 0xc2382e2f, 0xbd4b8b47, 0x3f20e0b7,
                0x3f46ba2a, 0x4245da45, 0xc2af7a82, 0xc206a6cd, 0xc228557a, 0xc2aeec08, 0xc205ace8,
                0xc2290d89, 0xc2afec76, 0xc205304c, 0xc229933e, 0x3f43e95d, 0x3ecf40d1, 0x3f00202a,
                0x42ca53a0, 0xc2b30a9e, 0xc1e3735c, 0xc22900e9, 0xc2b44a31, 0xc1e0b24c, 0xc2264cbd,
                0xc2b487c1, 0xc1e484b3, 0xc22404d0,
            ],
            [0x3eb9e0b2, 0xbf24e1c6, 0xbf2c5f64],
            &[],
            [
                0xbf800000, 0x00000000, 0x00000000, 0xc2b55daf, 0x3f800000, 0x00000000, 0x00000000,
                0x42b40859, 0x00000000, 0x3f800000, 0x00000000, 0x41f849af, 0x00000000, 0xbf800000,
                0x00000000, 0xc1fd9f05, 0x00000000, 0x00000000, 0x3f800000, 0x42251902, 0xbf613036,
                0x00000000, 0xbef386a4, 0xc2c82494, 0x3f613036, 0x00000000, 0xbef386a4, 0x426b8451,
                0x00000000, 0x3f613036, 0xbef386a4, 0x40dfecbf, 0x00000000, 0xbf613036, 0xbef386a4,
                0xc240c26e,
            ],
            8,
            0x7f7fffff,
            0xeeeeeeee,
            true,
            0x00000000,
            0x00000001,
        ),
        (
            &[
                0xbf05a75f, 0x3f12d34a, 0x3f2199ef, 0xc26f774e, 0xc1822553, 0x42c3aba2, 0xc0f03b02,
                0xc189336d, 0x42c661c7, 0xc1177e6a, 0xc192ac6d, 0x42c4ee10, 0xc11c9bd5, 0xbe92f258,
                0x3e6bc07b, 0xbf6e0abf, 0xc2088831, 0xc14d0246, 0x42c80aee, 0xc0ffa0f9, 0xc13eec83,
                0x42ca45e6, 0xc0ff7cf5, 0xc153f303, 0x42ca8593, 0xc0f18603,
            ],
            [0xbf084114, 0x3eaae34c, 0x3f472c71],
            &[],
            [
                0xbf800000, 0x00000000, 0x00000000, 0xc17de8cc, 0x3f800000, 0x00000000, 0x00000000,
                0x41733e22, 0x00000000, 0x3f800000, 0x00000000, 0xc2c79ab2, 0x00000000, 0xbf800000,
                0x00000000, 0x42c6455c, 0x00000000, 0x00000000, 0x3f800000, 0x407a1e02, 0xbf613036,
                0x00000000, 0xbef386a4, 0xc183ea5a, 0x3f613036, 0x00000000, 0xbef386a4, 0x412d7c23,
                0x00000000, 0x3f613036, 0xbef386a4, 0xc2b4a3f6, 0x00000000, 0xbf613036, 0xbef386a4,
                0x42a958e4,
            ],
            5,
            0x3f157e13,
            0xeeeeeeee,
            false,
            0x3f157e13,
            0xeeeeeeee,
        ),
    ];
    for &(fw, dir, bw, pw, index, dist, fi, ok, want_dist, want_fi) in cases {
        let facets: Vec<Facet> = fw.chunks(13).map(facet).collect();
        let bounds: Vec<Plane> = bw.chunks(4).map(plane).collect();
        let planes: [Plane; 9] = std::array::from_fn(|i| plane(&pw[i * 4..]));
        let (mut d, mut i) = (f32::from_bits(dist), fi as usize);
        assert_eq!(
            sweep_face(&facets, v3(dir), &bounds, &planes, index, &mut d, &mut i),
            ok
        );
        assert_eq!((d.to_bits(), i as u32), (want_dist, want_fi));
    }
}
/// `0x75be80`.
#[test]
fn at_75be80() {
    type Case = ([u32; 27], u32, [u32; 3], [u32; 3], bool, [u32; 20]);
    let cases: &[Case] = &[
        (
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x05060201,
            [0xbf800000, 0x00000000, 0x00000000],
            [0xbf000000, 0x00000000, 0x00000000],
            true,
            [
                0x80000000, 0x00000000, 0xbf800000, 0x3f8c1c9f, 0x80000000, 0x3f800000, 0x80000000,
                0x3f822f77, 0x00000000, 0x00000000, 0x3f800000, 0xc044066d, 0x80000000, 0xbf800000,
                0x80000000, 0xbfe5be6b, 0xbf800000, 0x00000000, 0x00000000, 0xbec73160,
            ],
        ),
        (
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x07080403,
            [0x3f800000, 0x00000000, 0x00000000],
            [0xc0e00000, 0x80000000, 0x80000000],
            true,
            [
                0x80000000, 0x80000000, 0xbf800000, 0x3f8c1c9f, 0x00000000, 0xbf800000, 0x00000000,
                0xbfe5be6b, 0x00000000, 0x80000000, 0x3f800000, 0xc044066d, 0x00000000, 0x3f800000,
                0x00000000, 0x3f822f77, 0x3f800000, 0x00000000, 0x00000000, 0x40c38f59,
            ],
        ),
        (
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x06070302,
            [0x00000000, 0x3f800000, 0x00000000],
            [0xbfb51fb3, 0x40000000, 0xbfb4ea30],
            true,
            [
                0x00000000, 0xbf13bea8, 0xbf511039, 0x3e9d2823, 0x3f50fba0, 0x3f13dbc9, 0x80000000,
                0xbe0d674a, 0x00000000, 0x3f13bea8, 0x3f511039, 0xbff5091f, 0xbf50fba0, 0xbf13dbc9,
                0x80000000, 0xbefe6460, 0x00000000, 0x3f800000, 0x00000000, 0xbf7ba112,
            ],
        ),
        (
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x08050104,
            [0x00000000, 0xbf800000, 0x00000000],
            [0xbef28f44, 0x00000000, 0xbe23b799],
            true,
            [
                0x80000000, 0xbf800000, 0x00000000, 0xbfe5be6b, 0x80000000, 0xbf800000, 0x00000000,
                0xbfe5be6b, 0x80000000, 0x3f800000, 0x00000000, 0x3fe5be6b, 0x00000000, 0x3f800000,
                0x00000000, 0x3fe5be6b, 0x00000000, 0xbf800000, 0x00000000, 0xbfe5be6b,
            ],
        ),
        (
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x08070605,
            [0x00000000, 0x00000000, 0x3f800000],
            [0x00000000, 0x00000000, 0x00000000],
            false,
            [
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
            ],
        ),
        (
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x05060201,
            [0xbf800000, 0x00000000, 0x00000000],
            [0x80000000, 0x80000000, 0x80000000],
            false,
            [
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
            ],
        ),
        (
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x07080403,
            [0x3f800000, 0x00000000, 0x00000000],
            [0x33d6bf95, 0x00000000, 0x00000000],
            false,
            [
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
            ],
        ),
        (
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x06070302,
            [0x00000000, 0x3f800000, 0x00000000],
            [0xbfb51fb3, 0xb60637bd, 0xbfb4ea30],
            true,
            [
                0x00000000, 0x3f800000, 0xb5bdec16, 0x3f822f84, 0x35bdb3fa, 0xbf800000, 0x00000000,
                0xbf822f82, 0x00000000, 0xbf800000, 0x35bdec16, 0xbf822f9b, 0xb5bdb3fa, 0x3f800000,
                0x00000000, 0x3f822f78, 0x00000000, 0x3f800000, 0x00000000, 0x3f822f88,
            ],
        ),
        (
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x08050104,
            [0x00000000, 0xbf800000, 0x00000000],
            [0xbec09847, 0xbfc604fb, 0x3ee733dd],
            true,
            [
                0x80000000, 0xbe8f767f, 0xbf75beb8, 0x3f0c3fd7, 0xbf78c08d, 0x3e71f010, 0x80000000,
                0x3f08294c, 0x80000000, 0x3e8f767f, 0x3f75beb8, 0xc01bfc43, 0x3f78c08d, 0xbe71f010,
                0x80000000, 0xbfa4d204, 0x00000000, 0xbf800000, 0x00000000, 0xc055e1b3,
            ],
        ),
        (
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x05060201,
            [0xbf800000, 0x00000000, 0x00000000],
            [0x00000000, 0x00000000, 0x00000000],
            false,
            [
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
            ],
        ),
    ];
    for &(verts, idx, normal, mv, ok, want) in cases {
        let verts: Vec<Vec3> = verts.chunks(3).map(|c| v3([c[0], c[1], c[2]])).collect();
        let mut planes = [Plane::new(v3([0xeeee_eeee; 3]), f(0xeeee_eeee)); 5];
        assert_eq!(
            prism_planes(
                &verts,
                u32::to_le_bytes(idx),
                v3(normal),
                v3(mv),
                &mut planes
            ),
            ok
        );
        assert_planes(&planes, &want);
    }
}

/// `0x75cd70`, fresh and with contacts already held.
#[test]
fn at_75cd70() {
    type Case = (
        &'static [u32],
        [u32; 3],
        u32,
        [u32; 3],
        [u32; 36],
        [u32; 27],
        u32,
        [u32; 36],
        u32,
        u32,
        u32,
        u32,
        [u32; 36],
        u32,
    );
    let cases: &[Case] = &[
        (
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbebf7d9d, 0xc0b00138, 0xc0ecfdbc, 0x3ebf7d9d,
                0x40cffec8, 0xc026c845, 0x3ebf7d9d, 0xbfa66b45, 0x40930244, 0x3ebf7d9d,
            ],
            [0x00000000, 0x00000000, 0xbf800000],
            0x40e00000,
            [0x00000000, 0x00000000, 0xc0e00000],
            [
                0xbf800000, 0x00000000, 0x00000000, 0x3de33a80, 0x3f800000, 0x00000000, 0x00000000,
                0xbf638537, 0x00000000, 0x3f800000, 0x00000000, 0x3f822f77, 0x00000000, 0xbf800000,
                0x00000000, 0xbfe5be6b, 0x00000000, 0x00000000, 0x3f800000, 0xc044066d, 0xbf613036,
                0x00000000, 0xbef386a4, 0x3f1e4502, 0x3f613036, 0x00000000, 0xbef386a4, 0xbe85b426,
                0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x00000000, 0xbf613036, 0xbef386a4,
                0xbf877332,
            ],
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x00000001,
            [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x00000000,
            0x40e00000,
            0x00000000,
            0x00000004,
            [
                0x00000000, 0xbf613036, 0xbef386a4, 0xbf877332, 0xbf613036, 0x00000000, 0xbef386a4,
                0x3f1e4502, 0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x3f613036, 0x00000000,
                0xbef386a4, 0xbe85b426, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x3ab5c26c,
        ),
        (
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbebf701d, 0xc0900138, 0xc0ccfdbc, 0x3ebf701d,
                0x40affec8, 0xc019fb78, 0x3ebf701d, 0xbf8004de, 0x40660488, 0x3ebf701d, 0x00000000,
                0x00000000, 0x3f800000, 0xbec0264a, 0xc0b00138, 0xc0ecfdbc, 0x3ec0264a, 0x40cffec8,
                0xc026c845, 0x3ec0264a, 0xbfa66b45, 0x40930244, 0x3ec0264a,
            ],
            [0x00000000, 0x00000000, 0xbf800000],
            0x40e00000,
            [0x00000000, 0x00000000, 0xc0e00000],
            [
                0xbf800000, 0x00000000, 0x00000000, 0x3de33a80, 0x3f800000, 0x00000000, 0x00000000,
                0xbf638537, 0x00000000, 0x3f800000, 0x00000000, 0x3f822f77, 0x00000000, 0xbf800000,
                0x00000000, 0xbfe5be6b, 0x00000000, 0x00000000, 0x3f800000, 0xc044066d, 0xbf613036,
                0x00000000, 0xbef386a4, 0x3f1e4502, 0x3f613036, 0x00000000, 0xbef386a4, 0xbe85b426,
                0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x00000000, 0xbf613036, 0xbef386a4,
                0xbf877332,
            ],
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x00000002,
            [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x00000000,
            0x40e00000,
            0x00000001,
            0x00000004,
            [
                0x00000000, 0xbf613036, 0xbef386a4, 0xbf877332, 0xbf613036, 0x00000000, 0xbef386a4,
                0x3f1e4502, 0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x3f613036, 0x00000000,
                0xbef386a4, 0xbe85b426, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x38d156c6,
        ),
        (
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbebf7d17, 0xc0b00138, 0xc0ecfdbc, 0x3ebf7d17,
                0x40cffec8, 0xc026c845, 0x3ebf7d17, 0xbfa66b45, 0x40930244, 0x3ebf7d17, 0xbf800000,
                0x00000000, 0x80000000, 0x3f63e05e, 0x3f63e05e, 0xbfb3f6f1, 0x40a20336, 0x3f63e05e,
                0x40260488, 0xbf1fe64e, 0x3f63e05e, 0xc0acfdbc, 0xbf1fe64e,
            ],
            [0x3f3504f3, 0x3f3504f3, 0x00000000],
            0x40e00000,
            [0x409e6455, 0x409e6455, 0x00000000],
            [
                0xbf800000, 0x00000000, 0x00000000, 0x3de33a80, 0x3f800000, 0x00000000, 0x00000000,
                0xbf638537, 0x00000000, 0x3f800000, 0x00000000, 0x3f822f77, 0x00000000, 0xbf800000,
                0x00000000, 0xbfe5be6b, 0x00000000, 0x00000000, 0x3f800000, 0xc044066d, 0xbf613036,
                0x00000000, 0xbef386a4, 0x3f1e4502, 0x3f613036, 0x00000000, 0xbef386a4, 0xbe85b426,
                0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x00000000, 0xbf613036, 0xbef386a4,
                0xbf877332,
            ],
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x00000002,
            [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x00000000,
            0x40e00000,
            0x00000001,
            0x00000002,
            [
                0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x3f613036, 0x00000000, 0xbef386a4,
                0xbe85b426, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x3b00e7f5,
        ),
        (
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbd9a672e, 0xc0b00138, 0xc0ecfdbc, 0x3d9a672e,
                0x40cffec8, 0xc026c845, 0x3d9a672e, 0xbfa66b45, 0x40930244, 0x3d9a672e, 0xbf800000,
                0x00000000, 0x80000000, 0x3f982902, 0x3f982902, 0xbfb3f6f1, 0x40a20336, 0x3f982902,
                0x40260488, 0xbf1fe64e, 0x3f982902, 0xc0acfdbc, 0xbf1fe64e,
            ],
            [0x00000000, 0x00000000, 0xbf800000],
            0x40000000,
            [0x00000000, 0x00000000, 0xc0000000],
            [
                0xbf800000, 0x00000000, 0x00000000, 0x3de33a80, 0x3f800000, 0x00000000, 0x00000000,
                0xbf638537, 0x00000000, 0x3f800000, 0x00000000, 0x3f822f77, 0x00000000, 0xbf800000,
                0x00000000, 0xbfe5be6b, 0x00000000, 0x00000000, 0x3f800000, 0xc044066d, 0xbf613036,
                0x00000000, 0xbef386a4, 0x3f1e4502, 0x3f613036, 0x00000000, 0xbef386a4, 0xbe85b426,
                0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x00000000, 0xbf613036, 0xbef386a4,
                0xbf877332,
            ],
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x00000002,
            [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x00000000,
            0x40000000,
            0x00000000,
            0x00000004,
            [
                0x00000000, 0xbf613036, 0xbef386a4, 0xbf877332, 0xbf613036, 0x00000000, 0xbef386a4,
                0x3f1e4502, 0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x3f613036, 0x00000000,
                0xbef386a4, 0xbe85b426, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x3e999994,
        ),
        (
            &[
                0x3f800000, 0x00000000, 0x00000000, 0xbebac705, 0x3ebac705, 0xc0acfdbc, 0xbf1fe64e,
                0x3ebac705, 0x40260488, 0xbf1fe64e, 0x3ebac705, 0xbfb3f6f1, 0x40a20336,
            ],
            [0x00000000, 0x00000000, 0xbf800000],
            0x3f800000,
            [0x00000000, 0x00000000, 0xbf800000],
            [
                0xbf800000, 0x00000000, 0x00000000, 0x3de33a80, 0x3f800000, 0x00000000, 0x00000000,
                0xbf638537, 0x00000000, 0x3f800000, 0x00000000, 0x3f822f77, 0x00000000, 0xbf800000,
                0x00000000, 0xbfe5be6b, 0x00000000, 0x00000000, 0x3f800000, 0xc044066d, 0xbf613036,
                0x00000000, 0xbef386a4, 0x3f1e4502, 0x3f613036, 0x00000000, 0xbef386a4, 0xbe85b426,
                0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x00000000, 0xbf613036, 0xbef386a4,
                0xbf877332,
            ],
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x00000001,
            [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x00000000,
            0x3f800000,
            0x00000001,
            0x00000000,
            [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x3f800000,
        ),
        (
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbebf7d9d, 0xc0b00138, 0xc0ecfdbc, 0x3ebf7d9d,
                0x40cffec8, 0xc026c845, 0x3ebf7d9d, 0xbfa66b45, 0x40930244, 0x3ebf7d9d,
            ],
            [0x00000000, 0x00000000, 0xbf800000],
            0x40e00000,
            [0x00000000, 0x00000000, 0xc0e00000],
            [
                0xbf800000, 0x00000000, 0x00000000, 0x3de33a80, 0x3f800000, 0x00000000, 0x00000000,
                0xbf638537, 0x00000000, 0x3f800000, 0x00000000, 0x3f822f77, 0x00000000, 0xbf800000,
                0x00000000, 0xbfe5be6b, 0x00000000, 0x00000000, 0x3f800000, 0xc044066d, 0xbf613036,
                0x00000000, 0xbef386a4, 0x3f1e4502, 0x3f613036, 0x00000000, 0xbef386a4, 0xbe85b426,
                0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x00000000, 0xbf613036, 0xbef386a4,
                0xbf877332,
            ],
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x00000003,
            [
                0xbf800000, 0x00000000, 0x00000000, 0x3f800000, 0x3f800000, 0x00000000, 0x00000000,
                0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x00000002,
            0x3ab5a0de,
            0x00000000,
            0x00000006,
            [
                0xbf800000, 0x00000000, 0x00000000, 0x3f800000, 0x3f800000, 0x00000000, 0x00000000,
                0x3f800000, 0xbf613036, 0x00000000, 0xbef386a4, 0x3f1e4502, 0x3f613036, 0x00000000,
                0xbef386a4, 0xbe85b426, 0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x00000000,
                0xbf613036, 0xbef386a4, 0xbf877332, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x3ab5a0de,
        ),
        (
            &[
                0xbf089d3a, 0x3e56fc51, 0x3f51b92f, 0x3ef5049a, 0xc0b00138, 0xc0ecfdbc, 0xc0113755,
                0x40cffec8, 0xc026c845, 0x408a2aac, 0xbfa66b45, 0x40930244, 0xc026efd8,
            ],
            [0x00000000, 0x00000000, 0xbf800000],
            0x3f800000,
            [0x00000000, 0x00000000, 0xbf800000],
            [
                0xbf800000, 0x00000000, 0x00000000, 0x3de33a80, 0x3f800000, 0x00000000, 0x00000000,
                0xbf638537, 0x00000000, 0x3f800000, 0x00000000, 0x3f822f77, 0x00000000, 0xbf800000,
                0x00000000, 0xbfe5be6b, 0x00000000, 0x00000000, 0x3f800000, 0xc044066d, 0xbf613036,
                0x00000000, 0xbef386a4, 0x3f1e4502, 0x3f613036, 0x00000000, 0xbef386a4, 0xbe85b426,
                0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x00000000, 0xbf613036, 0xbef386a4,
                0xbf877332,
            ],
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x00000002,
            [
                0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x00000001,
            0x3e8b61d4,
            0x00000000,
            0x00000001,
            [
                0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x3e8b61d4,
        ),
        (
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbebf7d17, 0xc0b00138, 0xc0ecfdbc, 0x3ebf7d17,
                0x40cffec8, 0xc026c845, 0x3ebf7d17, 0xbfa66b45, 0x40930244, 0x3ebf7d17, 0xbf800000,
                0x00000000, 0x80000000, 0x3f63e05e, 0x3f63e05e, 0xbfb3f6f1, 0x40a20336, 0x3f63e05e,
                0x40260488, 0xbf1fe64e, 0x3f63e05e, 0xc0acfdbc, 0xbf1fe64e,
            ],
            [0x3f3504f3, 0x3f3504f3, 0x00000000],
            0x40e00000,
            [0x409e6455, 0x409e6455, 0x00000000],
            [
                0xbf800000, 0x00000000, 0x00000000, 0x3de33a80, 0x3f800000, 0x00000000, 0x00000000,
                0xbf638537, 0x00000000, 0x3f800000, 0x00000000, 0x3f822f77, 0x00000000, 0xbf800000,
                0x00000000, 0xbfe5be6b, 0x00000000, 0x00000000, 0x3f800000, 0xc044066d, 0xbf613036,
                0x00000000, 0xbef386a4, 0x3f1e4502, 0x3f613036, 0x00000000, 0xbef386a4, 0xbe85b426,
                0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x00000000, 0xbf613036, 0xbef386a4,
                0xbf877332,
            ],
            [
                0x3effec87, 0xbfb3f6f1, 0x3ec03365, 0x3de33a80, 0xbfe5be6b, 0x3f8c1c9f, 0x3de33a80,
                0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbf822f77, 0x3f8c1c9f, 0x3f638537, 0xbfe5be6b,
                0x3f8c1c9f, 0x3de33a80, 0xbfe5be6b, 0x4044066d, 0x3de33a80, 0xbf822f77, 0x4044066d,
                0x3f638537, 0xbf822f77, 0x4044066d, 0x3f638537, 0xbfe5be6b, 0x4044066d,
            ],
            0x00000001,
            [
                0xbf800000, 0x00000000, 0x00000000, 0x3f800000, 0xbf800000, 0x00000000, 0x00000000,
                0x3f800000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x00000003,
            0x3b5bfe6c,
            0x00000001,
            0x00000002,
            [
                0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x3f613036, 0x00000000, 0xbef386a4,
                0xbe85b426, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                0x00000000,
            ],
            0x3b00e7f5,
        ),
    ];
    for &(fw, dir, distance, mv, pw, qw, fi, hp, hc, hd, want_fi, want_hc, want_hp, want_hd) in
        cases
    {
        let facets: Vec<Facet> = fw.chunks(13).map(facet).collect();
        let b = Body {
            planes: std::array::from_fn(|i| plane(&pw[i * 4..])),
            points: std::array::from_fn(|i| v3([qw[i * 3], qw[i * 3 + 1], qw[i * 3 + 2]])),
        };
        let mut contacts = Contacts {
            planes: std::array::from_fn(|i| plane(&hp[i * 4..])),
            count: hc as usize,
        };
        let (mut facet_index, mut best) = (fi as usize, f(hd));
        sweep_bevels(
            &facets,
            v3(dir),
            f(distance),
            v3(mv),
            &b,
            &mut facet_index,
            &mut contacts,
            &mut best,
        );
        assert_eq!(
            (facet_index as u32, contacts.count as u32),
            (want_fi, want_hc)
        );
        assert!(
            same32(best.to_bits(), want_hd),
            "{:#x} != {want_hd:#x}",
            best.to_bits()
        );
        assert_planes(&contacts.planes, &want_hp);
    }
}

/// `0x75f9d0`, from a given position, so it gathers nothing.
#[test]
fn at_75f9d0() {
    type Case = (
        [u32; 3],
        u32,
        u32,
        u32,
        &'static [u32],
        bool,
        [u32; 3],
        u32,
        [u32; 3],
        u32,
        u32,
        u32,
        &'static [u32],
    );
    let cases: &[Case] = &[
        (
            [0x3effec87, 0xbfb3f6f1, 0x3ec03365],
            0x00200000,
            0x3ec71de7,
            0x402c0000,
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbebf7d17, 0xc0b00138, 0xc0ecfdbc, 0x3ebf7d17,
                0x40cffec8, 0xc026c845, 0x3ebf7d17, 0xbfa66b45, 0x40930244, 0x3ebf7d17, 0xbf800000,
                0x00000000, 0x80000000, 0x3f63e05e, 0x3f63e05e, 0xbfb3f6f1, 0x40a20336, 0x3f63e05e,
                0x40260488, 0xbf1fe64e, 0x3f63e05e, 0xc0acfdbc, 0xbf1fe64e,
            ],
            true,
            [0x3f3504f3, 0x00000000, 0xbf3504f3],
            0x7f800000,
            [0x3effec87, 0xbfb3f6f1, 0x3ec03365],
            0x00000001,
            0x00000009,
            0x00000000,
            &[
                0xbf613036, 0x00000000, 0xbef386a4, 0x3f1e4502, 0x3f613036, 0x00000000, 0xbef386a4,
                0xbe85b426, 0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x00000000, 0xbf613036,
                0xbef386a4, 0xbf877332, 0xbf800000, 0x00000000, 0x00000000, 0x3de33a80, 0x3f800000,
                0x00000000, 0x00000000, 0xbf638537, 0x00000000, 0x3f800000, 0x00000000, 0x3f822f77,
                0x00000000, 0xbf800000, 0x00000000, 0xbfe5be6b, 0x00000000, 0x00000000, 0x3f800000,
                0xc019066d,
            ],
        ),
        (
            [0x41607d52, 0x45132b54, 0x419cf9ed],
            0x00200001,
            0x3f9a184a,
            0x402c0000,
            &[
                0x3d35b64d, 0xbf7298e7, 0x3ea1e889, 0x450b1be6, 0x41007d52, 0x4512cb54, 0xbf909748,
                0x41a03ea9, 0x45131821, 0x4139242c, 0x4143b085, 0x45138b54, 0x4208f7a8,
            ],
            true,
            [0xbd3771f4, 0x3f74ef72, 0xbe931f43],
            0x3f800000,
            [0x41608f32, 0x45132ac6, 0x419cfa06],
            0x00000000,
            0x00000002,
            0x3f1e7978,
            &[
                0x00000000, 0x3f800000, 0x00000000, 0xc5133e09, 0xbf800000, 0x00000000, 0x00000000,
                0x414d4c29,
            ],
        ),
        (
            [0x451a4e9a, 0x44ad23ad, 0xc3425d30],
            0x00200000,
            0x3eaaaaab,
            0x3f02f295,
            &[
                0xbdfe4791, 0xbf529ec2, 0x3f0e00ca, 0x44c246d8, 0x4519ee9a, 0x44ac63ad, 0xc34d1b63,
                0x451aae9a, 0x44acfd47, 0xc3434d30, 0x451a31cd, 0x44ade3ad, 0xc33a5e4f,
            ],
            true,
            [0x3e18cef2, 0x3f7d2231, 0x00000000],
            0x3e800000,
            [0x451a4e9a, 0x44ad23ad, 0xc3425d30],
            0x00000000,
            0x00000002,
            0x3e57491a,
            &[
                0x00000000, 0x3f800000, 0x00000000, 0xc4ad2e58, 0x3f800000, 0x00000000, 0x00000000,
                0xc51a53ef,
            ],
        ),
        (
            [0x3effec87, 0xbfb3f6f1, 0x3ec03365],
            0x00200000,
            0x3ec71de7,
            0x402c0000,
            &[
                0x00000000, 0x80000000, 0x3f800000, 0xbebfd85f, 0x3f632a31, 0xc0ccfdbc, 0x3ebfd85f,
                0x3f632a31, 0x40660488, 0x3ebfd85f, 0xc0e39aba, 0xbfb3f6f1, 0x3ebfd85f,
            ],
            false,
            [0x3f3504f3, 0x00000000, 0xbf3504f3],
            0x7fc00000,
            [0x3effec87, 0xbfb3f6f1, 0x3ec03365],
            0x00000001,
            0x00000000,
            0x7fc00000,
            &[],
        ),
        (
            [0x3effec87, 0xbfb3f6f1, 0x3ec03365],
            0x00200001,
            0x3ec71de7,
            0x402c0000,
            &[
                0xbf800000, 0x00000000, 0x80000000, 0x3f63b2ba, 0x3f63b2ba, 0xbfb3f6f1, 0x40a20336,
                0x3f63b2ba, 0x40260488, 0xbf1fe64e, 0x3f63b2ba, 0xc0acfdbc, 0xbf1fe64e,
            ],
            true,
            [0x3f70d315, 0x3e907ea6, 0xbe40a8de],
            0x00000000,
            [0x3ef8616c, 0xbfafa6d0, 0x3eb6d8b2],
            0x00000001,
            0x00000000,
            0x00000000,
            &[],
        ),
        (
            [0x3effec87, 0xbfb3f6f1, 0x3ec03365],
            0x00200000,
            0x3ec71de7,
            0x402c0000,
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbebf7d17, 0xc0b00138, 0xc0ecfdbc, 0x3ebf7d17,
                0x40cffec8, 0xc026c845, 0x3ebf7d17, 0xbfa66b45, 0x40930244, 0x3ebf7d17, 0xbf800000,
                0x00000000, 0x80000000, 0x3f63e05e, 0x3f63e05e, 0xbfb3f6f1, 0x40a20336, 0x3f63e05e,
                0x40260488, 0xbf1fe64e, 0x3f63e05e, 0xc0acfdbc, 0xbf1fe64e,
            ],
            true,
            [0x3f3504f3, 0x00000000, 0xbf3504f3],
            0x7f800000,
            [0x3effec87, 0xbfb3f6f1, 0x3ec03365],
            0x00000001,
            0x00000009,
            0x00000000,
            &[
                0xbf613036, 0x00000000, 0xbef386a4, 0x3f1e4502, 0x3f613036, 0x00000000, 0xbef386a4,
                0xbe85b426, 0x00000000, 0x3f613036, 0xbef386a4, 0x3fb528aa, 0x00000000, 0xbf613036,
                0xbef386a4, 0xbf877332, 0xbf800000, 0x00000000, 0x00000000, 0x3de33a80, 0x3f800000,
                0x00000000, 0x00000000, 0xbf638537, 0x00000000, 0x3f800000, 0x00000000, 0x3f822f77,
                0x00000000, 0xbf800000, 0x00000000, 0xbfe5be6b, 0x00000000, 0x00000000, 0x3f800000,
                0xc019066d,
            ],
        ),
        (
            [0x3effec87, 0xbfb3f6f1, 0x3ec03365],
            0x00000001,
            0x3ec71de7,
            0x402c0000,
            &[
                0x00000000, 0x00000000, 0x3f800000, 0x3f1fe64e, 0xc0b00138, 0xc0ecfdbc, 0xbf1fe64e,
                0x40cffec8, 0xc026c845, 0xbf1fe64e, 0xbfa66b45, 0x40930244, 0xbf1fe64e, 0xbf800000,
                0x00000000, 0x80000000, 0x3ff1c29c, 0x3ff1c29c, 0xbfb3f6f1, 0x40a20336, 0x3ff1c29c,
                0x40260488, 0xbf1fe64e, 0x3ff1c29c, 0xc0acfdbc, 0xbf1fe64e,
            ],
            false,
            [0x3f800000, 0x00000000, 0x00000000],
            0xff800000,
            [0x3effec87, 0xbfb3f6f1, 0x3ec03365],
            0x00000002,
            0x00000000,
            0x00000000,
            &[],
        ),
        (
            [0x45389b2e, 0xc4b37d1e, 0x4390b26f],
            0x00000001,
            0x3ecb0c24,
            0x402c0000,
            &[
                0x00000000, 0x80000000, 0x3f800000, 0xc390b26f, 0x45389b2e, 0xc4b41d1e, 0x4390b26f,
                0x45389b2e, 0xc4b2dd1e, 0x4390b26f, 0x45381b2e, 0xc4b37d1e, 0x4390b26f,
            ],
            false,
            [0xbf7b0756, 0x00000000, 0xbe48d2ab],
            0x80000000,
            [0x45389b2e, 0xc4b37d1e, 0x4390b26f],
            0x00000001,
            0x00000000,
            0x00000000,
            &[],
        ),
        (
            [0x443b2bbf, 0x45353e01, 0x431d2462],
            0x00200001,
            0x3f000000,
            0x402c0000,
            &[
                0x3f800000, 0x00000000, 0x00000000, 0xc43b2969, 0x443b2969, 0x4534fe01, 0x431c2462,
                0x443b2969, 0x45357e01, 0x431c2462, 0x443b2969, 0x45353e01, 0x4321d462,
            ],
            false,
            [0x00000000, 0x00000000, 0xbf800000],
            0x358637bd,
            [0x443b2bbf, 0x45353e01, 0x431d2462],
            0x00000001,
            0x00000000,
            0x00000000,
            &[],
        ),
        (
            [0x45377a14, 0xc50d8403, 0x41e843bf],
            0x00001000,
            0x3fd8f6e3,
            0x402c0000,
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xc1e8438b, 0x45371a14, 0xc50de403, 0x41e8438b,
                0x4537da14, 0xc50d9736, 0x41e8438b, 0x45375d47, 0xc50d2403, 0x41e8438b, 0xbf800000,
                0x00000000, 0x80000000, 0x45379533, 0x45379533, 0xc50d8403, 0x4206e1e0, 0x45379533,
                0xc50d4403, 0x41e043bf, 0x45379533, 0xc50dc403, 0x41e043bf,
            ],
            false,
            [0x3f3504f3, 0x00000000, 0xbf3504f3],
            0x7f800000,
            [0x45377a14, 0xc50d8403, 0x41e843bf],
            0x00000001,
            0x00000009,
            0x00000000,
            &[
                0xbf613036, 0x00000000, 0xbef386a4, 0x452241cc, 0x3f613036, 0x00000000, 0xbef386a4,
                0xc52087e7, 0x00000000, 0x3f613036, 0xbef386a4, 0x44fab13f, 0x00000000, 0xbf613036,
                0xbef386a4, 0xc4f73d76, 0xbf800000, 0x00000000, 0x00000000, 0x45375ef5, 0x3f800000,
                0x00000000, 0x00000000, 0xc5379533, 0x00000000, 0x3f800000, 0x00000000, 0x450d68e4,
                0x00000000, 0xbf800000, 0x00000000, 0xc50d9f22, 0x00000000, 0x00000000, 0x3f800000,
                0xc1fdc3bf,
            ],
        ),
    ];
    for &(
        pos,
        flags,
        r,
        hgt,
        fw,
        liquid,
        dir,
        distance,
        from,
        want_fi,
        want_count,
        want_d,
        want_planes,
    ) in cases
    {
        let b = MoveBlock {
            position: v3(pos),
            flags,
            collision_radius: f(r),
            collision_height: f(hgt),
            ..MoveBlock::default()
        };
        let facets: Vec<Facet> = fw.chunks(13).map(facet).collect();
        let (list, mut lists) = if liquid {
            (
                List::Liquid,
                FacetLists {
                    liquid: facets,
                    ..FacetLists::default()
                },
            )
        } else {
            (
                List::Movement,
                FacetLists {
                    movement: facets,
                    ..FacetLists::default()
                },
            )
        };
        let c = sweep_body(
            &b,
            &mut lists,
            list,
            v3(dir),
            f(distance),
            Some(v3(from)),
            |_, _| unreachable!(),
        )
        .unwrap();
        assert_eq!(
            (c.facet as u32, c.contacts.count as u32),
            (want_fi, want_count)
        );
        assert!(
            same32(c.distance.to_bits(), want_d),
            "{:#x} != {want_d:#x}",
            c.distance.to_bits()
        );
        assert_planes(c.contacts.planes(), want_planes);
    }
}
/// `0x75d1c0`.
#[test]
fn at_75d1c0() {
    type Case = ([u32; 13], [u32; 3], u32, u32, u32, bool, bool, bool, u32);
    let cases: &[Case] = &[
        (
            [
                0x00000000, 0x00000000, 0x3f800000, 0xbfa596b0, 0xc0e59e93, 0xc097e517, 0x3fa596b0,
                0x409a616d, 0x3d5a416d, 0x3fa596b0, 0xc03e7059, 0x40e81ae9, 0x3fa596b0,
            ],
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00001000,
            0x3e2955e9,
            0x3fc00000,
            true,
            true,
            false,
            0x00001000,
        ),
        (
            [
                0x00000000, 0x00000000, 0x3f800000, 0xbfa5ad71, 0xc0e59e93, 0xc097e517, 0x3fa5ad71,
                0x409a616d, 0x3d5a416d, 0x3fa5ad71, 0xc03e7059, 0x40e81ae9, 0x3fa5ad71,
            ],
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00001000,
            0x3e2955e9,
            0x3fc00000,
            false,
            true,
            false,
            0x00001000,
        ),
        (
            [
                0xbe032d71, 0x3f527718, 0x3f0e00d5, 0xbfe0be13, 0xc0e59e93, 0xc097e517, 0x4108b192,
                0x409a616d, 0x3d5a416d, 0x40866a6a, 0xc03e7059, 0x40e81ae9, 0xc1045a72,
            ],
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00001000,
            0x3e2955e9,
            0x3fc00000,
            true,
            false,
            false,
            0x00001000,
        ),
        (
            [
                0xbe032d71, 0x3f527718, 0x3f0e00d5, 0xbfe0be13, 0xc0e59e93, 0xc097e517, 0x4108b192,
                0x409a616d, 0x3d5a416d, 0x40866a6a, 0xc03e7059, 0x40e81ae9, 0xc1045a72,
            ],
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04000000,
            0x3e2955e9,
            0x3fc00000,
            true,
            true,
            false,
            0x04000000,
        ),
        (
            [
                0xbf800000, 0x00000000, 0x80000000, 0xbc27c6f0, 0xbc27c6f0, 0x3fa06ba5, 0x40996b5c,
                0xbc27c6f0, 0x40a81ae9, 0x3e96b5c4, 0xbc27c6f0, 0xc02fca2e, 0x3e96b5c4,
            ],
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00001000,
            0x3e2955e9,
            0x3fc00000,
            true,
            false,
            false,
            0x00001000,
        ),
        (
            [
                0xbf800000, 0x00000000, 0x80000000, 0xbc27c6f0, 0xbc27c6f0, 0x3fa06ba5, 0x40996b5c,
                0xbc27c6f0, 0x40a81ae9, 0x3e96b5c4, 0xbc27c6f0, 0xc02fca2e, 0x3e96b5c4,
            ],
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04000001,
            0x3e2955e9,
            0x3fc00000,
            true,
            true,
            false,
            0x04000001,
        ),
        (
            [
                0xbf800000, 0x00000000, 0x80000000, 0xbf35d24f, 0xbf35d24f, 0x3fa06ba5, 0x40996b5c,
                0xbf35d24f, 0x40a81ae9, 0x3e96b5c4, 0xbf35d24f, 0xc02fca2e, 0x3e96b5c4,
            ],
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00000001,
            0x3e2955e9,
            0x3fc00000,
            false,
            false,
            false,
            0x00000001,
        ),
        (
            [
                0xbf800000, 0x00000000, 0x80000000, 0xbf35d24f, 0xbf35d24f, 0x3fa06ba5, 0x40996b5c,
                0xbf35d24f, 0x40a81ae9, 0x3e96b5c4, 0xbf35d24f, 0xc02fca2e, 0x3e96b5c4,
            ],
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04000001,
            0x3e2955e9,
            0x3fc00000,
            false,
            true,
            false,
            0x04000001,
        ),
        (
            [
                0xbef49c2c, 0xbe1705ae, 0x7fc00000, 0xbf47427e, 0xc0a59e93, 0xc02fca2e, 0xc378d9ac,
                0x4034c2da, 0x3ee814fa, 0x43348c1f, 0xc01809f2, 0x40a81ae9, 0x403a0aec,
            ],
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00000000,
            0x3e2955e9,
            0x3fc00000,
            false,
            true,
            false,
            0x00000000,
        ),
        (
            [
                0x3efd1c93, 0x3f15ce3f, 0xbf248dbb, 0xbf73bb85, 0xc0a59e93, 0xc02fca2e, 0x40feca59,
                0x4034c2da, 0x3ee814fa, 0xbf8d4592, 0xc01809f2, 0x40a81ae9, 0xbfbcb410,
            ],
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00001000,
            0x3e2955e9,
            0x3fc00000,
            false,
            false,
            false,
            0x00001000,
        ),
        (
            [
                0x3efd1c93, 0x3f15ce3f, 0xbf248dbb, 0xbf73bb85, 0xc0a59e93, 0xc02fca2e, 0x40feca59,
                0x4034c2da, 0x3ee814fa, 0xbf8d4592, 0xc01809f2, 0x40a81ae9, 0xbfbcb410,
            ],
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04001000,
            0x3e2955e9,
            0x3fc00000,
            false,
            true,
            false,
            0x04001000,
        ),
        (
            [
                0xbe3fd7c3, 0x3f3e26f9, 0xbf248dbb, 0xbff9bb06, 0xc0a59e93, 0xc02fca2e, 0x40966cbc,
                0x4034c2da, 0x3ee814fa, 0x40556ad0, 0xc01809f2, 0x40a81ae9, 0xc06e91d7,
            ],
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00000001,
            0x3e2955e9,
            0x3fc00000,
            true,
            false,
            false,
            0x00000001,
        ),
        (
            [
                0xbe3fd7c3, 0x3f3e26f9, 0xbf248dbb, 0xbff9bb06, 0xc0a59e93, 0xc02fca2e, 0x40966cbc,
                0x4034c2da, 0x3ee814fa, 0x40556ad0, 0xc01809f2, 0x40a81ae9, 0xc06e91d7,
            ],
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04000001,
            0x3e2955e9,
            0x3fc00000,
            true,
            true,
            false,
            0x04000001,
        ),
        (
            [
                0xbd2e2d7c, 0x3f7be02a, 0x3e31d0d3, 0x3ee3cfe9, 0xc06ec9a8, 0xc0901b0a, 0x41b05133,
                0x40889b2c, 0xbfa6d28f, 0x40bbc2fe, 0xbf6e59d3, 0x405fc9ec, 0xc1b4d228,
            ],
            [0x3e89b2c1, 0xbf00d851, 0x3ecf78c2],
            0x00000000,
            0x3ec71de7,
            0x4001c71c,
            false,
            false,
            false,
            0x00000000,
        ),
    ];
    for &(f, pos, flags, r, hgt, controlled, follows, ended, want_flags) in cases {
        let mut b = mover(pos, flags, 0, r, hgt, 0);
        let got = follows_facet(&mut b, &facet(&f), controlled);
        assert_eq!(
            (got.follows, got.climb_ended, b.flags),
            (follows, ended, want_flags)
        );
    }
}

/// `0x75de80`.
#[test]
fn at_75de80() {
    let cases: &[(&[u32], Option<[u32; 3]>)] = &[
        (&[], None),
        (
            &[
                0xbf613036, 0x00000000, 0xbef386a4, 0xbed641c0, 0x00000000, 0x3f613036, 0xbef386a4,
                0xbef93dbe, 0xbf800000, 0x00000000, 0x00000000, 0xbfaba508, 0x00000000, 0x3f800000,
                0x00000000, 0xbfb59662,
            ],
            None,
        ),
        (
            &[
                0xbf613036, 0x00000000, 0xbef386a4, 0xbed641c0, 0x00000000, 0x3f613036, 0xbef386a4,
                0xbef93dbe, 0x00000000, 0xbf613036, 0xbef386a4, 0x3fdbea35,
            ],
            Some([0xbf613036, 0x00000000, 0xbef386a4]),
        ),
        (
            &[
                0x3f613036, 0x00000000, 0xbef386a4, 0x3fd32b35, 0x3f800000, 0x00000000, 0x00000000,
                0x3f814f8e,
            ],
            None,
        ),
        (
            &[
                0x3f613036, 0x00000000, 0xbef386a4, 0x3fd32b35, 0xbf613036, 0x00000000, 0xbef386a4,
                0xbed641c0, 0x00000000, 0x3f613036, 0xbef386a4, 0xbef93dbe, 0x00000000, 0xbf613036,
                0xbef386a4, 0x3fdbea35,
            ],
            Some([0x00000000, 0x00000000, 0x00000000]),
        ),
        (
            &[
                0x00000000, 0x3f613036, 0xbef386a4, 0xbef93dbe, 0x3f613036, 0x00000000, 0xbef386a4,
                0x3fd32b35, 0x00000000, 0xbf613036, 0xbef386a4, 0x3fdbea35, 0x3f800000, 0x00000000,
                0x00000000, 0x3f814f8e,
            ],
            None,
        ),
        (
            &[
                0x3f613036, 0x00000000, 0xbef386a4, 0x3fd32b35, 0x00000000, 0x3f613036, 0xbef386a4,
                0xbef93dbe, 0x00000000, 0x3f800000, 0x00000000, 0xbfb59662,
            ],
            None,
        ),
        (
            &[
                0xbf613036, 0x00000000, 0xbef386a4, 0xbed641c0, 0x00000000, 0xbf613036, 0xbef386a4,
                0x3fdbea35,
            ],
            Some([0xbf0fcb9c, 0xbf0fcb9c, 0xbf1b8144]),
        ),
        (
            &[
                0x3f800000, 0x00000000, 0x00000000, 0xc41ae932, 0x00000000, 0x3f613036, 0xbef386a4,
                0x4418ab68, 0x00000000, 0xbf613036, 0xbef386a4, 0xc41fc371, 0x3f613036, 0x00000000,
                0xbef386a4, 0xc40bb400,
            ],
            None,
        ),
        (
            &[
                0x3f800000, 0x00000000, 0x00000000, 0xc41ae932, 0x3f613036, 0x00000000, 0xbef386a4,
                0xc40bb400,
            ],
            None,
        ),
        (
            &[
                0x3f800000, 0x00000000, 0x00000000, 0xc41ae932, 0x00000000, 0x3f613036, 0xbef386a4,
                0x4418ab68, 0x3f613036, 0x00000000, 0xbef386a4, 0xc40bb400, 0x00000000, 0x3f800000,
                0x00000000, 0x4431774d,
            ],
            None,
        ),
        (
            &[0x00000000, 0xbf613036, 0xbef386a4, 0xc4e2a2c9],
            Some([0x00000000, 0xbf613036, 0xbef386a4]),
        ),
        (
            &[
                0x00000000, 0x3f800000, 0x00000000, 0x44c63600, 0x00000000, 0x3f613036, 0xbef386a4,
                0x44a97605, 0x3f800000, 0x00000000, 0x00000000, 0xc3f8fd36, 0x3f613036, 0x00000000,
                0xbef386a4, 0xc3ee9886,
            ],
            None,
        ),
        (
            &[
                0x00000000, 0xbf800000, 0x00000000, 0xc4aeed47, 0xbf800000, 0x00000000, 0x00000000,
                0x4508bb7e,
            ],
            None,
        ),
        (
            &[
                0x3f800000, 0x00000000, 0x00000000, 0xc508edf8, 0x3f613036, 0x00000000, 0xbef386a4,
                0xc4f1d26a, 0x00000000, 0x3f800000, 0x00000000, 0x44ae8855,
            ],
            None,
        ),
        (
            &[
                0x357fffff, 0xbf613036, 0xbef386a4, 0xc061e14c, 0x80000000, 0x3f613036, 0x3f800000,
                0xbec3d46f,
            ],
            None,
        ),
    ];
    for &(w, want) in cases {
        let planes: Vec<Plane> = w.chunks(4).map(plane).collect();
        match (bevel_normal(&planes), want) {
            (Some(got), Some(want)) => assert_v3(got, want),
            (got, want) => assert_eq!((got.is_some(), want.is_some()), (false, false)),
        }
    }
}

/// `0x75e0c0`.
#[test]
fn at_75e0c0() {
    type Case = (
        [u32; 3],
        u32,
        u32,
        u32,
        bool,
        [u32; 3],
        u32,
        [u32; 3],
        Option<[u32; 3]>,
        [u32; 3],
        u32,
    );
    let cases: &[Case] = &[
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04000000,
            0x3dc13d76,
            0x3f000000,
            true,
            [0x3f44330a, 0x3f0c05ba, 0x00000000],
            0x00000000,
            [0x00000000, 0x00000000, 0x3f800000],
            None,
            [0x80000000, 0x80000000, 0x80000000],
            0x00000000,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04000000,
            0x3f64f47c,
            0x3f800000,
            true,
            [0x3f44330a, 0x3f0c05ba, 0x00000000],
            0x7fc00000,
            [0x00000000, 0x00000000, 0x3f800000],
            None,
            [0x7fc00000, 0x7fc00000, 0x7fc00000],
            0x7fc00000,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00000000,
            0x3f64f47c,
            0x3f000000,
            true,
            [0x3f44330a, 0x3f0c05ba, 0x00000000],
            0x3e8494e2,
            [0x00000000, 0x00000000, 0x3f800000],
            Some([0x00000000, 0x3f800000, 0x00000000]),
            [0x80000000, 0x80000000, 0x80000000],
            0x3e8494e2,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04000000,
            0x3fcc13d7,
            0x3f000000,
            false,
            [0xbf4b0917, 0x3eb418c1, 0x00000000],
            0x00000000,
            [0x00000000, 0x00000000, 0x3f800000],
            None,
            [0x00000000, 0x00000000, 0x00000000],
            0x00000000,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04000000,
            0x3dc13d76,
            0x3f800000,
            false,
            [0xbf4b0917, 0x3eb418c1, 0x00000000],
            0x00000000,
            [0x00000000, 0x00000000, 0x3f800000],
            None,
            [0x00000000, 0x00000000, 0x00000000],
            0x00000000,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04000000,
            0x3f64f47c,
            0x40000000,
            false,
            [0xbf4b0917, 0x3eb418c1, 0x00000000],
            0x00000000,
            [0x00000000, 0x00000000, 0x3f800000],
            Some([0x00000000, 0x7fc00000, 0x00000000]),
            [0x00000000, 0x00000000, 0x00000000],
            0x00000000,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04000000,
            0x3fa5ad71,
            0x3f800000,
            true,
            [0xbe1da7de, 0x3f7cf29d, 0x00000000],
            0x80000000,
            [0xbe032d71, 0x3f527718, 0x3f0e00d5],
            None,
            [0x00000000, 0x00000000, 0x00000000],
            0x80000000,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00000000,
            0x3dc13d76,
            0x3f800000,
            true,
            [0xbe1da7de, 0x3f7cf29d, 0x00000000],
            0x3f84fcce,
            [0xbe032d71, 0x3f527718, 0x3f0e00d5],
            None,
            [0x80000000, 0x80000000, 0xbf800000],
            0x3f2aaaab,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04000000,
            0x3fa5ad71,
            0x3f800000,
            false,
            [0xbef21053, 0x3f619505, 0x00000000],
            0x3ee81152,
            [0x3ee5a450, 0xbf560187, 0x3ea1e89b],
            None,
            [0x00000000, 0x00000000, 0x3fae0cfe],
            0x3ee81152,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04000000,
            0x3dc13d76,
            0x3f000000,
            false,
            [0xbef21053, 0x3f619505, 0x00000000],
            0x3fe7d2ea,
            [0x3ee5a450, 0xbf560187, 0x3ea1e89b],
            None,
            [0x00000000, 0x00000000, 0x3f4ccccd],
            0x3e888888,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00000000,
            0x3dc13d76,
            0x3f800000,
            false,
            [0xbef21053, 0x3f619505, 0x00000000],
            0x3ee81152,
            [0x3ee5a450, 0xbf560187, 0x3ea1e89b],
            None,
            [0x00000000, 0x00000000, 0x3fae0cfe],
            0x3ee81152,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00000000,
            0x3fa5ad71,
            0x3f800000,
            true,
            [0xbf7b0756, 0x00000000, 0x00000000],
            0x3e800000,
            [0x00000000, 0x80000000, 0x3f800000],
            Some([0xbf613036, 0x00000000, 0xbef386a4]),
            [0x00000000, 0x00000000, 0x00000000],
            0x3e800000,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x04000000,
            0x3fcc13d7,
            0x3f800000,
            true,
            [0xbf7b0756, 0x00000000, 0x00000000],
            0x3e800000,
            [0x00000000, 0x80000000, 0x3f800000],
            Some([0xbf613036, 0x00000000, 0xbef386a4]),
            [0x00000000, 0x00000000, 0x00000000],
            0x3e800000,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00000000,
            0x3fcc13d7,
            0x40000000,
            true,
            [0xbf7b0756, 0x00000000, 0x00000000],
            0x80000000,
            [0x00000000, 0x80000000, 0x3f800000],
            None,
            [0x80000000, 0x80000000, 0x80000000],
            0x80000000,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00000000,
            0x3fa5ad71,
            0x3f800000,
            false,
            [0x3f800000, 0x00000000, 0x00000000],
            0x00000000,
            [0x00000000, 0x80000000, 0x3f800000],
            None,
            [0x00000000, 0x00000000, 0x00000000],
            0x00000000,
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x00000000,
            0x3fcc13d7,
            0x3f800000,
            false,
            [0x3f800000, 0x00000000, 0x00000000],
            0x7fc00000,
            [0x00000000, 0x80000000, 0x3f800000],
            None,
            [0x7fc00000, 0x7fc00000, 0x7fc00000],
            0x7fc00000,
        ),
    ];
    for &(pos, flags, start, step, controlled, dir, dist, n, bevel, want, want_dist) in cases {
        let b = mover(pos, flags, start, 0, 0, step);
        let mut d = f(dist);
        let got = climb(&b, controlled, v3(dir), &mut d, v3(n), bevel.map(v3));
        assert_v3(got, want);
        assert!(
            same32(d.to_bits(), want_dist),
            "{:#x} != {want_dist:#x}",
            d.to_bits()
        );
    }
}

/// `0x75e250`.
#[test]
fn at_75e250() {
    for (dir, remaining, reach, n, want) in [
        (
            [0x3f44330a, 0x3f0c05ba, 0x00000000],
            0x00000000,
            0x34800000,
            [0x00000000, 0x00000000, 0x3f800000],
            [0x00000000, 0x00000000, 0x00000000],
        ),
        (
            [0x00000000, 0x00000000, 0x00000000],
            0x3f7d4574,
            0x34800000,
            [0x00000000, 0x00000000, 0x3f800000],
            [0x00000000, 0x00000000, 0x00000000],
        ),
        (
            [0x00000000, 0x00000000, 0x00000000],
            0x00000000,
            0x00000000,
            [0x00000000, 0x00000000, 0x3f800000],
            [0x00000000, 0x00000000, 0x00000000],
        ),
        (
            [0xbf4b0917, 0x3eb418c1, 0x00000000],
            0x3ffd5380,
            0x00000000,
            [0x00000000, 0x00000000, 0x80000000],
            [0x3fc8ea35, 0xbf323735, 0x00000000],
        ),
        (
            [0xbe1da7de, 0x3f7cf29d, 0x00000000],
            0x3e2715d9,
            0x00000000,
            [0x00000000, 0x00000000, 0xbf248dbc],
            [0x00000000, 0x00000000, 0x00000000],
        ),
        (
            [0x00000000, 0x00000000, 0x00000000],
            0x3ee81152,
            0x3ee81152,
            [0x3ee5a450, 0xbf560187, 0x3ea1e89b],
            [0x39f7df91, 0xba66feff, 0x00000000],
        ),
        (
            [0xbef21053, 0x3f619505, 0x00000000],
            0x00000000,
            0x3ee81152,
            [0x3ee5a450, 0xbf560187, 0x3ea1e89b],
            [0x39f7df91, 0xba66feff, 0x00000000],
        ),
        (
            [0xbf7b0756, 0x00000000, 0x00000000],
            0x3e800000,
            0x3fbc07f1,
            [0x00000000, 0x80000000, 0x3f800000],
            [0x00000000, 0x80000000, 0x00000000],
        ),
        (
            [0xbf7b0756, 0x00000000, 0x00000000],
            0x7f800000,
            0x00000000,
            [0x00000000, 0x80000000, 0x3f800000],
            [0xffc00000, 0xffc00000, 0x00000000],
        ),
        (
            [0x3f800000, 0x00000000, 0x00000000],
            0x7f800000,
            0x34800000,
            [0x00000000, 0x80000000, 0x3f800000],
            [0xffc00000, 0xffc00000, 0x00000000],
        ),
        (
            [0x00000000, 0x00000000, 0x00000000],
            0x00000000,
            0x00000000,
            [0xbf800000, 0x00000000, 0x80000000],
            [0x80000000, 0x00000000, 0x00000000],
        ),
        (
            [0x3f800000, 0x00000000, 0x00000000],
            0x80000000,
            0x3e2955e9,
            [0xbf800000, 0x00000000, 0x80000000],
            [0xba83126f, 0x00000000, 0x00000000],
        ),
        (
            [0xbf800000, 0x00000000, 0x00000000],
            0x7fc00000,
            0x34800000,
            [0xbf800000, 0x00000000, 0x80000000],
            [0x7fc00000, 0x7fc00000, 0x00000000],
        ),
        (
            [0x00000000, 0x00000000, 0x00000000],
            0x80000000,
            0x3f749f34,
            [0x00000000, 0x00000000, 0x3f800000],
            [0x00000000, 0x00000000, 0x00000000],
        ),
        (
            [0x00000000, 0x00000000, 0x00000000],
            0x00000000,
            0x00000000,
            [0x3f800000, 0x00000000, 0x00000000],
            [0x00000000, 0x00000000, 0x00000000],
        ),
        (
            [0x00000000, 0x00000000, 0x00000000],
            0x3e7dfd2e,
            0x3e2955e9,
            [0xbf800000, 0x00000000, 0x80000000],
            [0xba83126f, 0x00000000, 0x00000000],
        ),
    ] {
        assert_v3(slide(v3(dir), f(remaining), f(reach), v3(n)), want);
    }
}

/// `0x75e9c0`, the steep face's two-plane push among them.
#[test]
fn at_75e9c0() {
    type Case = (
        [u32; 3],
        u32,
        u32,
        [u32; 3],
        u32,
        u32,
        [u32; 13],
        &'static [u32],
        [u32; 2],
    );
    let cases: &[Case] = &[
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0x3f44330a, 0x3f0c05ba, 0x3eac758d],
            0x40e00000,
            0x40e00000,
            [
                0x00000000, 0x00000000, 0x3f800000, 0xbfa596b0, 0xc0e59e93, 0xc097e517, 0x3fa596b0,
                0x409a616d, 0x3d5a416d, 0x3fa596b0, 0xc03e7059, 0x40e81ae9, 0x3fa596b0,
            ],
            &[],
            [0x3a31ce9c, 0x3a409fd3],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0x3f44330a, 0x3f0c05ba, 0x3eac758d],
            0x80000000,
            0x00000000,
            [
                0x00000000, 0x00000000, 0x3f800000, 0xbfa596b0, 0xc0e59e93, 0xc097e517, 0x3fa596b0,
                0x409a616d, 0x3d5a416d, 0x3fa596b0, 0xc03e7059, 0x40e81ae9, 0x3fa596b0,
            ],
            &[],
            [0x3a31ce9c, 0x3a409fd3],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0xbf4b0917, 0x3eb418c1, 0x3efe96c1],
            0x80000000,
            0x00000000,
            [
                0x00000000, 0x00000000, 0x3f800000, 0xbfa5ad71, 0xc0e59e93, 0xc097e517, 0x3fa5ad71,
                0x409a616d, 0x3d5a416d, 0x3fa5ad71, 0xc03e7059, 0x40e81ae9, 0x3fa5ad71,
            ],
            &[
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
            ],
            [0xba31ce9c, 0xba409fd3],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0xbe1da7de, 0x3f7cf29d, 0x00000000],
            0x3f800000,
            0x3f800000,
            [
                0xbe032d71, 0x3f527718, 0x3f0e00d5, 0xbfe0be13, 0xc0e59e93, 0xc097e517, 0x4108b192,
                0x409a616d, 0x3d5a416d, 0x40866a6a, 0xc03e7059, 0x40e81ae9, 0xc1045a72,
            ],
            &[],
            [0xb9217082, 0x3a81825d],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0xbe1da7de, 0x3f7cf29d, 0x00000000],
            0x80000000,
            0x00000000,
            [
                0xbe032d71, 0x3f527718, 0x3f0e00d5, 0xbfe0be13, 0xc0e59e93, 0xc097e517, 0x4108b192,
                0x409a616d, 0x3d5a416d, 0x40866a6a, 0xc03e7059, 0x40e81ae9, 0xc1045a72,
            ],
            &[],
            [0xb9217082, 0x3a81825d],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0xbef21053, 0x3f619505, 0x00000000],
            0x3d3f7571,
            0x3f000000,
            [
                0x3ee5a450, 0xbf560187, 0x3ea1e89b, 0x3fa9b0e9, 0xc0e59e93, 0xc097e517, 0xc0d2038a,
                0x409a616d, 0x3d5a416d, 0xc12e4e04, 0xc03e7059, 0x40e81ae9, 0x41999ebf,
            ],
            &[
                0xbf613036, 0x00000000, 0xbef386a4, 0xbed641c0, 0x00000000, 0x3f613036, 0xbef386a4,
                0xbef93dbe, 0xbf800000, 0x00000000, 0x00000000, 0xbfaba508, 0x00000000, 0x3f800000,
                0x00000000, 0xbfb59662,
            ],
            [0x3e5beb1c, 0xbeccf1cf],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0xbef21053, 0x3f619505, 0x00000000],
            0x00000000,
            0x3f000000,
            [
                0x3ee5a450, 0xbf560187, 0x3ea1e89b, 0x3fa9b0e9, 0xc0e59e93, 0xc097e517, 0xc0d2038a,
                0x409a616d, 0x3d5a416d, 0xc12e4e04, 0xc03e7059, 0x40e81ae9, 0x41999ebf,
            ],
            &[
                0xbf613036, 0x00000000, 0xbef386a4, 0xbed641c0, 0x00000000, 0x3f613036, 0xbef386a4,
                0xbef93dbe, 0xbf800000, 0x00000000, 0x00000000, 0xbfaba508, 0x00000000, 0x3f800000,
                0x00000000, 0xbfb59662,
            ],
            [0x3e728c43, 0xbee20884],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0xbf7b0756, 0x00000000, 0xbe48d2ab],
            0x00000000,
            0x3e800000,
            [
                0x00000000, 0x80000000, 0x3f800000, 0xbfa5ad71, 0xbf5849a2, 0xc06fca2e, 0x3fa5ad71,
                0xbf5849a2, 0x40c81ae9, 0x3fa5ad71, 0xc10d849a, 0x3fa06ba5, 0x3fa5ad71,
            ],
            &[
                0xbf613036, 0x00000000, 0xbef386a4, 0xbed641c0, 0x00000000, 0x3f613036, 0xbef386a4,
                0xbef93dbe, 0x00000000, 0xbf613036, 0xbef386a4, 0x3fdbea35,
            ],
            [0x3e7a0131, 0x00000000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0x3f800000, 0x00000000, 0x00000000],
            0x3e800000,
            0x3e800000,
            [
                0x00000000, 0x80000000, 0x3f800000, 0xbfa57fee, 0xbf967a4b, 0xc06fca2e, 0x3fa57fee,
                0xbf967a4b, 0x40c81ae9, 0x3fa57fee, 0xc112cf49, 0x3fa06ba5, 0x3fa57fee,
            ],
            &[
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
            ],
            [0x3a83126f, 0x00000000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0x3f800000, 0x00000000, 0x00000000],
            0x3f800000,
            0x3f800000,
            [
                0xbf800000, 0x00000000, 0x80000000, 0xbc27c6f0, 0xbc27c6f0, 0x3fa06ba5, 0x40996b5c,
                0xbc27c6f0, 0x40a81ae9, 0x3e96b5c4, 0xbc27c6f0, 0xc02fca2e, 0x3e96b5c4,
            ],
            &[
                0x3f613036, 0x00000000, 0xbef386a4, 0x3fd32b35, 0x3f800000, 0x00000000, 0x00000000,
                0x3f814f8e,
            ],
            [0xba83126f, 0x00000000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0x3f800000, 0x00000000, 0x00000000],
            0x3f800000,
            0x3f800000,
            [
                0xbf800000, 0x00000000, 0x80000000, 0xbc27c6f0, 0xbc27c6f0, 0x3fa06ba5, 0x40996b5c,
                0xbc27c6f0, 0x40a81ae9, 0x3e96b5c4, 0xbc27c6f0, 0xc02fca2e, 0x3e96b5c4,
            ],
            &[],
            [0xba83126f, 0x00000000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0xbf800000, 0x00000000, 0x00000000],
            0x3f000000,
            0x7f800000,
            [
                0xbf800000, 0x00000000, 0x80000000, 0xbf35d24f, 0xbf35d24f, 0x3fa06ba5, 0x40996b5c,
                0xbf35d24f, 0x40a81ae9, 0x3e96b5c4, 0xbf35d24f, 0xc02fca2e, 0x3e96b5c4,
            ],
            &[
                0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee, 0xeeeeeeee,
                0xeeeeeeee,
            ],
            [0x7fc00000, 0x7fc00000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0x00000000, 0x00000000, 0xbf800000],
            0x00000000,
            0x3e800000,
            [
                0x00000000, 0x00000000, 0x3f800000, 0xbfa596b0, 0xc0e59e93, 0xc097e517, 0x3fa596b0,
                0x409a616d, 0x3d5a416d, 0x3fa596b0, 0xc03e7059, 0x40e81ae9, 0x3fa596b0,
            ],
            &[
                0x3f613036, 0x00000000, 0xbef386a4, 0x3fd32b35, 0xbf613036, 0x00000000, 0xbef386a4,
                0xbed641c0, 0x00000000, 0x3f613036, 0xbef386a4, 0xbef93dbe, 0x00000000, 0xbf613036,
                0xbef386a4, 0x3fdbea35,
            ],
            [0x3a31ce9c, 0x3a409fd3],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0x00000000, 0x00000000, 0xbf800000],
            0x80000000,
            0x00000000,
            [
                0x00000000, 0x00000000, 0x3f800000, 0xbfa596b0, 0xc0e59e93, 0xc097e517, 0x3fa596b0,
                0x409a616d, 0x3d5a416d, 0x3fa596b0, 0xc03e7059, 0x40e81ae9, 0x3fa596b0,
            ],
            &[
                0x3f613036, 0x00000000, 0xbef386a4, 0x3fd32b35, 0xbf613036, 0x00000000, 0xbef386a4,
                0xbed641c0, 0x00000000, 0x3f613036, 0xbef386a4, 0xbef93dbe, 0x00000000, 0xbf613036,
                0xbef386a4, 0x3fdbea35,
            ],
            [0x3a31ce9c, 0x3a409fd3],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0xbf6ad49f, 0xbecbde65, 0x00000000],
            0x3d2bd8ea,
            0x40000000,
            [
                0x3f33e401, 0x3e9c2c2a, 0x3f248dbb, 0xbeb64b32, 0xc0a59e93, 0xc02fca2e, 0x40f07d61,
                0x4034c2da, 0x3ee814fa, 0xc02fecdd, 0xc01809f2, 0x40a81ae9, 0x3f2876f0,
            ],
            &[
                0xbf613036, 0x00000000, 0xbef386a4, 0xbed641c0, 0x00000000, 0xbf613036, 0xbef386a4,
                0x3fdbea35,
            ],
            [0x3fa01b3f, 0x3fa6ebef],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0xbf6ad49f, 0xbecbde65, 0x00000000],
            0x00000000,
            0x40000000,
            [
                0x3f33e401, 0x3e9c2c2a, 0x3f248dbb, 0xbeb64b32, 0xc0a59e93, 0xc02fca2e, 0x40f07d61,
                0x4034c2da, 0x3ee814fa, 0xc02fecdd, 0xc01809f2, 0x40a81ae9, 0x3f2876f0,
            ],
            &[
                0xbf613036, 0x00000000, 0xbef386a4, 0xbed641c0, 0x00000000, 0xbf613036, 0xbef386a4,
                0x3fdbea35,
            ],
            [0x3fa388fe, 0x3faa7f0b],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            [0xbf2534f6, 0xbf438eb1, 0x00000000],
            0x3d2bd90e,
            0x3f000000,
            [
                0x3efd1c93, 0x3f15ce3f, 0xbf248dbb, 0xbf73bb85, 0xc0a59e93, 0xc02fca2e, 0x40feca59,
                0x4034c2da, 0x3ee814fa, 0xbf8d4592, 0xc01809f2, 0x40a81ae9, 0xbfbcb410,
            ],
            &[
                0x00000000, 0xbf613036, 0xbef386a4, 0x3fdbea35, 0xbf613036, 0x00000000, 0xbef386a4,
                0xbed641c0,
            ],
            [0x3e5de37b, 0x3ec9edd5],
        ),
    ];
    for &(pos, r, hgt, dir, moved, total, fw, pw, want) in cases {
        let b = mover(pos, 0, 0, r, hgt, 0);
        let planes: Vec<Plane> = pw.chunks(4).map(plane).collect();
        let got = fall_slide(&b, v3(dir), f(moved), f(total), &facet(&fw), &planes);
        let got = got.map(f32::to_bits);
        assert!(
            same32(got[0], want[0]) && same32(got[1], want[1]),
            "{got:08x?} != {want:08x?}"
        );
    }
}

/// `0x75ee60`.
#[test]
fn at_75ee60() {
    type Case = ([u32; 3], u32, u32, &'static [u32], [u32; 3]);
    let cases: &[Case] = &[
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbfa596b0, 0xc0e59e93, 0xc097e517, 0x3fa596b0,
                0x409a616d, 0x3d5a416d, 0x3fa596b0, 0xc03e7059, 0x40e81ae9, 0x3fa596b0,
            ],
            [0x00000000, 0x00000000, 0x3f800000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            &[
                0xbe032d71, 0x3f527718, 0x3f0e00d5, 0xbfe0be13, 0xc0e59e93, 0xc097e517, 0x4108b192,
                0x409a616d, 0x3d5a416d, 0x40866a6a, 0xc03e7059, 0x40e81ae9, 0xc1045a72,
            ],
            [0xbe032d71, 0x3f527718, 0x3f0e00d5],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            &[
                0x00000000, 0x80000000, 0x3f800000, 0xbfa5ad71, 0xbf5849a2, 0xc06fca2e, 0x3fa5ad71,
                0xbf5849a2, 0x40c81ae9, 0x3fa5ad71, 0xc10d849a, 0x3fa06ba5, 0x3fa5ad71,
            ],
            [0x00000000, 0x00000000, 0x3f800000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            &[
                0xbf800000, 0x00000000, 0x80000000, 0xbc27c6f0, 0xbc27c6f0, 0x3fa06ba5, 0x40996b5c,
                0xbc27c6f0, 0x40a81ae9, 0x3e96b5c4, 0xbc27c6f0, 0xc02fca2e, 0x3e96b5c4,
            ],
            [0x00000000, 0x00000000, 0x3f800000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbfa596b0, 0xc0e59e93, 0xc097e517, 0x3fa596b0,
                0x409a616d, 0x3d5a416d, 0x3fa596b0, 0xc03e7059, 0x40e81ae9, 0x3fa596b0, 0x00000000,
                0x00000000, 0x3f800000, 0xbfa5965c, 0xc0c59e93, 0xc06fca2e, 0x3fa5965c, 0x4074c2da,
                0x3e81ae94, 0x3fa5965c, 0xc02b3d26, 0x40c81ae9, 0x3fa5965c,
            ],
            [0x00000000, 0x00000000, 0x3f800000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbfa57fee, 0xc0e59e93, 0xc097e517, 0x3fa57fee,
                0x409a616d, 0x3d5a416d, 0x3fa57fee, 0xc03e7059, 0x40e81ae9, 0x3fa57fee, 0xbf800000,
                0x00000000, 0x80000000, 0xbf81220b, 0xbf81220b, 0x3fa06ba5, 0x40996b5c, 0xbf81220b,
                0x40a81ae9, 0x3e96b5c4, 0xbf81220b, 0xc02fca2e, 0x3e96b5c4,
            ],
            [0x00000000, 0x00000000, 0x3f800000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            &[
                0x3f800000, 0x00000000, 0x00000000, 0x3f8b8233, 0xbf8b8233, 0xc02fca2e, 0x3e96b5c4,
                0xbf8b8233, 0x40a81ae9, 0x3e96b5c4, 0xbf8b8233, 0x3fa06ba5, 0x40996b5c,
            ],
            [0x00000000, 0x00000000, 0x3f800000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            &[
                0x3f800000, 0x00000000, 0x00000000, 0x401719ef, 0xc01719ef, 0xc02fca2e, 0x3e96b5c4,
                0xc01719ef, 0x40a81ae9, 0x3e96b5c4, 0xc01719ef, 0x3fa06ba5, 0x40996b5c,
            ],
            [0x00000000, 0x00000000, 0x3f800000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbfa5aa2a, 0xc0e59e93, 0xc097e517, 0x3fa5aa2a,
                0x409a616d, 0x3d5a416d, 0x3fa5aa2a, 0xc03e7059, 0x40e81ae9, 0x3fa5aa2a, 0xbf800000,
                0x00000000, 0x80000000, 0xbf814c47, 0xbf814c47, 0x3fa06ba5, 0x40996b5c, 0xbf814c47,
                0x40a81ae9, 0x3e96b5c4, 0xbf814c47, 0xc02fca2e, 0x3e96b5c4,
            ],
            [0x00000000, 0x00000000, 0x3f800000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbfa57fee, 0xc0e59e93, 0xc097e517, 0x3fa57fee,
                0x409a616d, 0x3d5a416d, 0x3fa57fee, 0xc03e7059, 0x40e81ae9, 0x3fa57fee, 0xbf800000,
                0x00000000, 0x80000000, 0xbf81220b, 0xbf81220b, 0x3fa06ba5, 0x40996b5c, 0xbf81220b,
                0x40a81ae9, 0x3e96b5c4, 0xbf81220b, 0xc02fca2e, 0x3e96b5c4,
            ],
            [0x00000000, 0x00000000, 0x3f800000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbfa57fee, 0xc0e59e93, 0xc097e517, 0x3fa57fee,
                0x409a616d, 0x3d5a416d, 0x3fa57fee, 0xc03e7059, 0x40e81ae9, 0x3fa57fee, 0xbf800000,
                0x00000000, 0x80000000, 0xbf81220b, 0xbf81220b, 0x3fa06ba5, 0x40996b5c, 0xbf81220b,
                0x40a81ae9, 0x3e96b5c4, 0xbf81220b, 0xc02fca2e, 0x3e96b5c4,
            ],
            [0x00000000, 0x00000000, 0x3f800000],
        ),
        (
            [0xbf967a4b, 0x3fa06ba5, 0x3fa5ad71],
            0x3e2955e9,
            0x3fc00000,
            &[
                0x00000000, 0x00000000, 0x3f800000, 0xbfa5aa2a, 0xc0e59e93, 0xc097e517, 0x3fa5aa2a,
                0x409a616d, 0x3d5a416d, 0x3fa5aa2a, 0xc03e7059, 0x40e81ae9, 0x3fa5aa2a, 0xbf800000,
                0x00000000, 0x80000000, 0xbf814c47, 0xbf814c47, 0x3fa06ba5, 0x40996b5c, 0xbf814c47,
                0x40a81ae9, 0x3e96b5c4, 0xbf814c47, 0xc02fca2e, 0x3e96b5c4,
            ],
            [0x00000000, 0x00000000, 0x3f800000],
        ),
    ];
    for &(pos, r, hgt, fw, want) in cases {
        let mut b = mover(pos, 0, 0, r, hgt, 0);
        let facets: Vec<Facet> = fw.chunks(13).map(facet).collect();
        settle_floor_normal(&mut b, &facets);
        assert_v3(b.floor_normal, want);
    }
}

/// `0x75e3d0`.
#[test]
fn at_75e3d0() {
    for (flags, flags2, pitch, u, want) in [
        (
            0x10001001,
            0x00004000,
            0xbf25514e,
            [true, false, false],
            0x00100111,
        ),
        (
            0x04200000,
            0x00000000,
            0xbf25514d,
            [false, false, false],
            0x00102111,
        ),
        (
            0x16201000,
            0x00000001,
            0x7fc00000,
            [false, false, false],
            0x00122311,
        ),
        (
            0x10001000,
            0x00000001,
            0x7fc00000,
            [false, true, false],
            0x80102111,
        ),
        (
            0x00001000,
            0x00000200,
            0x3f000000,
            [true, false, false],
            0x00100111,
        ),
        (
            0x06201000,
            0x00000200,
            0x7fc00000,
            [false, true, false],
            0x80122311,
        ),
        (
            0x14001000,
            0x00000200,
            0x80000000,
            [false, false, false],
            0x00112111,
        ),
        (
            0x10200000,
            0x00004000,
            0xbf25514d,
            [false, true, false],
            0x80102111,
        ),
        (
            0x14001001,
            0x00000001,
            0xbf25514e,
            [false, false, false],
            0x00102111,
        ),
        (
            0x00001000,
            0x00004000,
            0x3f000000,
            [false, true, false],
            0x80102111,
        ),
        (
            0x06201000,
            0x00004200,
            0xbf25514d,
            [true, false, false],
            0x00100311,
        ),
        (
            0x14200001,
            0x00000000,
            0xbfc00000,
            [true, true, false],
            0x80100111,
        ),
        (
            0x00000000,
            0x00000200,
            0x3f000000,
            [true, true, true],
            0x80108111,
        ),
        (
            0x06001000,
            0x00000000,
            0x80000000,
            [false, false, false],
            0x00122311,
        ),
        (
            0x10200001,
            0x00004000,
            0xbf25514d,
            [false, false, false],
            0x00102111,
        ),
        (
            0x16000001,
            0x00000001,
            0x3f000000,
            [false, false, false],
            0x00132311,
        ),
        (
            0x06200000,
            0x00000000,
            0x80000000,
            [true, false, true],
            0x00128311,
        ),
        (
            0x06201001,
            0x00004000,
            0x80000000,
            [false, false, false],
            0x00102311,
        ),
        (
            0x02201000,
            0x00004000,
            0xbf25514d,
            [false, true, false],
            0x80102311,
        ),
        (
            0x10000000,
            0x00000200,
            0xbf25514d,
            [false, false, false],
            0x00112111,
        ),
        (
            0x12000000,
            0x00004000,
            0x80000000,
            [false, true, false],
            0x80112311,
        ),
        (
            0x14000001,
            0x00000001,
            0xbf25514c,
            [false, true, false],
            0x80112111,
        ),
        (
            0x10000000,
            0x00004200,
            0xbfc00000,
            [true, false, false],
            0x00110111,
        ),
        (
            0x02200000,
            0x00000200,
            0x00000000,
            [true, true, true],
            0x80128311,
        ),
        (
            0x02001000,
            0x00000000,
            0x00000000,
            [true, true, false],
            0x80120311,
        ),
        (
            0x10001001,
            0x00000001,
            0x7fc00000,
            [true, false, true],
            0x00108111,
        ),
        (
            0x10000000,
            0x00000200,
            0x00000000,
            [true, true, false],
            0x80110111,
        ),
        (
            0x02200001,
            0x00004200,
            0xbf25514e,
            [true, true, true],
            0x80108311,
        ),
        (
            0x10001000,
            0x00004000,
            0x7fc00000,
            [false, false, false],
            0x00102111,
        ),
        (
            0x16000000,
            0x00004000,
            0x3f000000,
            [false, false, false],
            0x00112311,
        ),
        (
            0x04001001,
            0x00004200,
            0x80000000,
            [true, false, true],
            0x00108111,
        ),
        (
            0x10201001,
            0x00000001,
            0xbf25514c,
            [true, true, true],
            0x80108111,
        ),
        (
            0x12001001,
            0x00004000,
            0x7fc00000,
            [false, false, false],
            0x00102311,
        ),
        (
            0x12001000,
            0x00000200,
            0x3f000000,
            [true, true, true],
            0x80138311,
        ),
        (
            0x16000001,
            0x00000000,
            0x80000000,
            [true, false, true],
            0x00138311,
        ),
        (
            0x12200000,
            0x00000000,
            0xbf25514c,
            [false, false, false],
            0x00122311,
        ),
        (
            0x10000001,
            0x00000001,
            0xbf25514e,
            [true, false, true],
            0x00108111,
        ),
        (
            0x12001000,
            0x00000200,
            0x80000000,
            [false, true, false],
            0x80132311,
        ),
        (
            0x06200000,
            0x00004000,
            0xbf25514d,
            [true, false, true],
            0x00108311,
        ),
        (
            0x16001000,
            0x00004000,
            0x00000000,
            [true, true, true],
            0x80118311,
        ),
        (
            0x02000000,
            0x00004200,
            0x00000000,
            [true, true, false],
            0x80100311,
        ),
        (
            0x14201000,
            0x00000200,
            0xbf25514d,
            [true, true, true],
            0x80108111,
        ),
        (
            0x14000000,
            0x00004000,
            0x3f000000,
            [false, true, false],
            0x80112111,
        ),
        (
            0x10000000,
            0x00004200,
            0x80000000,
            [true, true, true],
            0x80118111,
        ),
        (
            0x12001000,
            0x00004000,
            0xbf25514c,
            [true, false, false],
            0x00110311,
        ),
        (
            0x12000000,
            0x00004200,
            0x3f000000,
            [true, false, true],
            0x00118311,
        ),
        (
            0x12001000,
            0x00004200,
            0x7fc00000,
            [false, false, false],
            0x00112311,
        ),
        (
            0x12000000,
            0x00004000,
            0x7fc00000,
            [false, true, false],
            0x80102311,
        ),
    ] {
        let b = MoveBlock {
            flags,
            flags2: flags2 as u16,
            pitch: f(pitch),
            ..MoveBlock::default()
        };
        assert_eq!(collides_with(&b, &unit(u)), want);
    }
}

/// `0x783910`.
#[test]
fn at_783910() {
    let cases: &[FillPin] = &[
        FillPin {
            body: [
                0xc51847da, 0xc4939a5c, 0xc3119901, 0xc5182072, 0xc4934b8e, 0xc30f91e5,
            ],
            query: [
                0xc51847da, 0xc4939a5c, 0xc3119901, 0xc5182072, 0xc4934b8e, 0xc30f91e5,
            ],
            flags: 0x00004000,
            served: (
                &[
                    0x00000000, 0x00000000, 0x3f248dbc, 0x4311e5ce, 0xc5189426, 0xc49432f5,
                    0xc311e5ce, 0xc517d426, 0xc493995b, 0xc311e5ce, 0xc51850f3, 0xc492b2f5,
                    0xc311e5ce, 0xbf800000, 0x00000000, 0xbf800000, 0xc5181ba6, 0xc5181ba6,
                    0xc49372f5, 0xc30d91e5, 0xc5181ba6, 0xc492f2f5, 0xc3129901, 0xc5181ba6,
                    0xc493f2f5, 0xc3129901,
                ],
                &[0x000000eb8f15bad7, 0x000000eb8f15bad8],
                false,
            ),
            ok: false,
            kept: (&[], &[]),
        },
        FillPin {
            body: [
                0x453a76ff, 0x4539ba66, 0x4397108e, 0x453ac6ff, 0x453a0a66, 0x439a688e,
            ],
            query: [
                0x453a46ff, 0x45398a66, 0x4395908e, 0x453af6ff, 0x453a3a66, 0x439be88e,
            ],
            flags: 0x00100311,
            served: (
                &[
                    0xbcedec41, 0xbe925e76, 0x3f753418, 0x4421737b, 0x453a3eff, 0x45398266,
                    0x439700ab, 0x453afeff, 0x4539cf33, 0x4397e69f, 0x453a8232, 0x453a4266,
                    0x4398db69, 0x00000000, 0x00000000, 0x3f248dbc, 0xc3980f46, 0x453a3eff,
                    0x45398266, 0x43980f46, 0x453afeff, 0x4539cf33, 0x43980f46, 0x453a8232,
                    0x453a4266, 0x43980f46, 0xbf800000, 0x00000000, 0x80000000, 0x453aa728,
                    0x453aa728, 0x4539e266, 0x439a688e, 0x453aa728, 0x453a2266, 0x4397908e,
                    0x453aa728, 0x4539a266, 0x4397908e,
                ],
                &[0x000000483f4290b7, 0x000000483f4290b8, 0x000000483f4290b9],
                true,
            ),
            ok: true,
            kept: (
                &[
                    0xbcedec41, 0xbe925e76, 0x3f753418, 0x4421737b, 0x453a3eff, 0x45398266,
                    0x439700ab, 0x453afeff, 0x4539cf33, 0x4397e69f, 0x453a8232, 0x453a4266,
                    0x4398db69, 0x00000000, 0x00000000, 0x3f248dbc, 0xc3980f46, 0x453a3eff,
                    0x45398266, 0x43980f46, 0x453afeff, 0x4539cf33, 0x43980f46, 0x453a8232,
                    0x453a4266, 0x43980f46, 0xbf800000, 0x00000000, 0x80000000, 0x453aa728,
                    0x453aa728, 0x4539e266, 0x439a688e, 0x453aa728, 0x453a2266, 0x4397908e,
                    0x453aa728, 0x4539a266, 0x4397908e,
                ],
                &[0x000000483f4290b7, 0x000000483f4290b8, 0x000000483f4290b9],
            ),
        },
        FillPin {
            body: [
                0x45094c3e, 0xc4ee2d86, 0xc2db09a1, 0x450998b0, 0xc4ed94a2, 0xc2d009a1,
            ],
            query: [
                0x45096c3e, 0xc4eded86, 0xc2d709a1, 0x450978b0, 0xc4edd4a2, 0xc2d409a1,
            ],
            flags: 0x00102111,
            served: (&[], &[], true),
            ok: true,
            kept: (&[], &[]),
        },
        FillPin {
            body: [
                0xc4a52252, 0x451c5c5b, 0xc29f39b0, 0xc4a4896e, 0x451ca8cd, 0xc291d9b0,
            ],
            query: [
                0xc4a58252, 0x451c2c5b, 0xc2a539b0, 0xc4a4296e, 0x451cd8cd, 0xc28bd9b0,
            ],
            flags: 0x00102111,
            served: (&[], &[], false),
            ok: false,
            kept: (&[], &[]),
        },
        FillPin {
            body: [
                0x42decd17, 0x445199fe, 0x42c3ba50, 0x42ec2d79, 0x4453460a, 0x42d403c5,
            ],
            query: [
                0x42e0cd17, 0x4451d9fe, 0x42c5ba50, 0x42ea2d79, 0x4453060a, 0x42d203c5,
            ],
            flags: 0x00020000,
            served: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc2c7b99a, 0x42d97d48, 0x4450f004,
                    0x42c7b99a, 0x42f17d48, 0x44522337, 0x42c7b99a, 0x42e1e3ae, 0x4453f004,
                    0x42c7b99a, 0xbf800000, 0x00000000, 0x80000000, 0x42e82e2f, 0x42e82e2f,
                    0x44527004, 0x42d403c5, 0x42e82e2f, 0x44537004, 0x42c5ba50, 0x42e82e2f,
                    0x44517004, 0x42c5ba50, 0x00000000, 0x80000000, 0x3f800000, 0xc2c720b6,
                    0x42e82cc3, 0x44513004, 0x42c720b6, 0x42e82cc3, 0x4453b004, 0x42c720b6,
                    0x42d82cc3, 0x44527004, 0x42c720b6,
                ],
                &[0x0000000ec916deda, 0x0000000ec916dedb, 0x0000000ec916dedc],
                true,
            ),
            ok: true,
            kept: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc2c7b99a, 0x42d97d48, 0x4450f004,
                    0x42c7b99a, 0x42f17d48, 0x44522337, 0x42c7b99a, 0x42e1e3ae, 0x4453f004,
                    0x42c7b99a, 0xbf800000, 0x00000000, 0x80000000, 0x42e82e2f, 0x42e82e2f,
                    0x44527004, 0x42d403c5, 0x42e82e2f, 0x44537004, 0x42c5ba50, 0x42e82e2f,
                    0x44517004, 0x42c5ba50, 0x00000000, 0x80000000, 0x3f800000, 0xc2c720b6,
                    0x42e82cc3, 0x44513004, 0x42c720b6, 0x42e82cc3, 0x4453b004, 0x42c720b6,
                    0x42d82cc3, 0x44527004, 0x42c720b6,
                ],
                &[0x0000000ec916deda, 0x0000000ec916dedb, 0x0000000ec916dedc],
            ),
        },
        FillPin {
            body: [
                0x44d0976b, 0xc4acf5c1, 0xc315b6a7, 0x44d12cc1, 0xc4ac606b, 0xc30f625f,
            ],
            query: [
                0x44d0b76b, 0xc4acd5c1, 0xc314b6a7, 0x44d10cc1, 0xc4ac806b, 0xc310625f,
            ],
            flags: 0x00004000,
            served: (&[], &[], true),
            ok: true,
            kept: (&[], &[]),
        },
        FillPin {
            body: [
                0x44b32997, 0x4524f2ec, 0xc2a8179d, 0x44b3f961, 0x45255ad2, 0xc294a408,
            ],
            query: [
                0x44b36997, 0x452512ec, 0xc2a4179d, 0x44b3b961, 0x45253ad2, 0xc298a408,
            ],
            flags: 0x00004000,
            served: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x42a617f8, 0x44b2f17c, 0x4524d6df,
                    0xc2a617f8, 0x44b4317c, 0x452516df, 0xc2a617f8, 0x44b3617c, 0x452576df,
                    0xc2a617f8, 0x00000000, 0x00000000, 0x80000000, 0x42a6179d, 0x44b2d17c,
                    0x4524c6df, 0xc2a6179d, 0x44b4517c, 0x452513ac, 0xc2a6179d, 0x44b357e2,
                    0x452586df, 0xc2a6179d, 0x3ec01cc0, 0xbf3e1ddb, 0x3f0e00cc, 0x44b7bd27,
                    0x44b2d17c, 0x4524c6df, 0xc2afc8a9, 0x44b4517c, 0x452513ac, 0xc2b32a5f,
                    0x44b357e2, 0x452586df, 0xc295558b,
                ],
                &[0x000000e05151e155, 0x000000e05151e156, 0x000000e05151e157],
                true,
            ),
            ok: true,
            kept: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x42a617f8, 0x44b2f17c, 0x4524d6df,
                    0xc2a617f8, 0x44b4317c, 0x452516df, 0xc2a617f8, 0x44b3617c, 0x452576df,
                    0xc2a617f8,
                ],
                &[0x000000e05151e155],
            ),
        },
        FillPin {
            body: [
                0x44b36997, 0x452512ec, 0xc2a4179d, 0x44b3b961, 0x45253ad2, 0xc298a408,
            ],
            query: [
                0x44b36997, 0x452512ec, 0xc2a4179d, 0x44b3b961, 0x45253ad2, 0xc298a408,
            ],
            flags: 0x00004000,
            served: (&[], &[], false),
            ok: false,
            kept: (&[], &[]),
        },
        FillPin {
            body: [
                0x453a96ff, 0x4539da66, 0x4398108e, 0x453aa6ff, 0x4539ea66, 0x4399688e,
            ],
            query: [
                0x453a96ff, 0x4539da66, 0x4398108e, 0x453aa6ff, 0x4539ea66, 0x4399688e,
            ],
            flags: 0x00004000,
            served: (
                &[
                    0xbf800000, 0x00000000, 0x3f248dba, 0x453aa728, 0x453aa728, 0x4539e266,
                    0x439a688e, 0x453aa728, 0x453a2266, 0x4397908e, 0x453aa728, 0x4539a266,
                    0x4397908e,
                ],
                &[0x00000081394cf580],
                true,
            ),
            ok: true,
            kept: (&[], &[]),
        },
        FillPin {
            body: [
                0xc4a52252, 0x451c5c5b, 0xc29f39b0, 0xc4a4896e, 0x451ca8cd, 0xc291d9b0,
            ],
            query: [
                0xc4a58252, 0x451c2c5b, 0xc2a539b0, 0xc4a4296e, 0x451cd8cd, 0xc28bd9b0,
            ],
            flags: 0x00104111,
            served: (
                &[
                    0xbf800000, 0x00000000, 0x3f248dbc, 0xc4a4c963, 0xc4a4c963, 0x451c8294,
                    0xc291d9b0, 0xc4a4c963, 0x451cc294, 0xc29d39b0, 0xc4a4c963, 0x451c4294,
                    0xc29d39b0, 0xbf800000, 0x00000000, 0x80000000, 0xc4a4c96e, 0xc4a4c96e,
                    0x451c8294, 0xc291d9b0, 0xc4a4c96e, 0x451cc294, 0xc29d39b0, 0xc4a4c96e,
                    0x451c4294, 0xc29d39b0,
                ],
                &[0x000000205762884a, 0x000000205762884b],
                true,
            ),
            ok: true,
            kept: (
                &[
                    0xbf800000, 0x00000000, 0x3f248dbc, 0xc4a4c963, 0xc4a4c963, 0x451c8294,
                    0xc291d9b0, 0xc4a4c963, 0x451cc294, 0xc29d39b0, 0xc4a4c963, 0x451c4294,
                    0xc29d39b0,
                ],
                &[0x000000205762884a],
            ),
        },
        FillPin {
            body: [
                0xc4d90415, 0xc41eaf6e, 0x439c5025, 0xc4d8eb31, 0xc41e7da6, 0x439d53b3,
            ],
            query: [
                0xc4d90415, 0xc41eaf6e, 0x439c5025, 0xc4d8eb31, 0xc41e7da6, 0x439d53b3,
            ],
            flags: 0x00104111,
            served: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc39c29bf, 0xc4d9b7a3, 0xc420168a,
                    0x439c29bf, 0xc4d837a3, 0xc41ee357, 0x439c29bf, 0xc4d9313d, 0xc41d168a,
                    0x439c29bf, 0xbf800000, 0x00000000, 0x80000000, 0xc4d8e198, 0xc4d8e198,
                    0xc41e968a, 0x439e53b3, 0xc4d8e198, 0xc41d968a, 0x439bd025, 0xc4d8e198,
                    0xc41f968a, 0x439bd025, 0x00000000, 0x00000000, 0x3f800000, 0xc39c4ff8,
                    0xc4d9b7a3, 0xc420168a, 0x439c4ff8, 0xc4d837a3, 0xc41ee357, 0x439c4ff8,
                    0xc4d9313d, 0xc41d168a, 0x439c4ff8, 0xbf800000, 0x00000000, 0x3f800000,
                    0xc4d8eb26, 0xc4d8eb26, 0xc41e968a, 0x439e53b3, 0xc4d8eb26, 0xc41d968a,
                    0x439bd025, 0xc4d8eb26, 0xc41f968a, 0x439bd025,
                ],
                &[
                    0x0000006c7bd6ab15,
                    0x0000006c7bd6ab16,
                    0x0000006c7bd6ab17,
                    0x0000006c7bd6ab18,
                ],
                true,
            ),
            ok: true,
            kept: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc39c29bf, 0xc4d9b7a3, 0xc420168a,
                    0x439c29bf, 0xc4d837a3, 0xc41ee357, 0x439c29bf, 0xc4d9313d, 0xc41d168a,
                    0x439c29bf, 0x00000000, 0x00000000, 0x3f800000, 0xc39c4ff8, 0xc4d9b7a3,
                    0xc420168a, 0x439c4ff8, 0xc4d837a3, 0xc41ee357, 0x439c4ff8, 0xc4d9313d,
                    0xc41d168a, 0x439c4ff8, 0xbf800000, 0x00000000, 0x3f800000, 0xc4d8eb26,
                    0xc4d8eb26, 0xc41e968a, 0x439e53b3, 0xc4d8eb26, 0xc41d968a, 0x439bd025,
                    0xc4d8eb26, 0xc41f968a, 0x439bd025,
                ],
                &[0x0000006c7bd6ab15, 0x0000006c7bd6ab17, 0x0000006c7bd6ab18],
            ),
        },
        FillPin {
            body: [
                0xbf835dca, 0xbf5b8769, 0xbe1a125e, 0x3f406253, 0x3f6b967e, 0x40175ef7,
            ],
            query: [
                0xbf06bb94, 0xbeb70ed1, 0x3eb2f6d1, 0x3e80c4a6, 0x3ed72cfd, 0x3feebdee,
            ],
            flags: 0x00004000,
            served: (
                &[
                    0x00000000, 0x00000000, 0x3f248dbc, 0xbeb24109, 0xc0c46594, 0xc0beff0f,
                    0x3eb24109, 0x40bb9a6c, 0xbf9595d4, 0x3eb24109, 0xbff7fcb7, 0x40c100f1,
                    0x3eb24109, 0xbf800000, 0x00000000, 0x3f248dbc, 0x3e85e35e, 0x3e85e35e,
                    0x3d0078af, 0x40775ef7, 0x3e85e35e, 0x408100f1, 0xbf268498, 0x3e85e35e,
                    0xc07dfe1d, 0xbf268498, 0x00000000, 0x80000000, 0x3f248dba, 0xbeb240c6,
                    0xbf06bb94, 0xc09eff0f, 0x3eb240c6, 0xbf06bb94, 0x40a100f1, 0x3eb240c6,
                    0xc1086bb9, 0x3d0078af, 0x3eb240c6, 0xbf800000, 0x00000000, 0x80000000,
                    0x3fa03129, 0x3fa03129, 0x3d0078af, 0x40775ef7, 0x3fa03129, 0x408100f1,
                    0xbf268498, 0x3fa03129, 0xc07dfe1d, 0xbf268498,
                ],
                &[
                    0x00000078d235c547,
                    0x00000078d235c548,
                    0x00000078d235c549,
                    0x00000078d235c54a,
                ],
                true,
            ),
            ok: true,
            kept: (
                &[
                    0x00000000, 0x00000000, 0x3f248dbc, 0xbeb24109, 0xc0c46594, 0xc0beff0f,
                    0x3eb24109, 0x40bb9a6c, 0xbf9595d4, 0x3eb24109, 0xbff7fcb7, 0x40c100f1,
                    0x3eb24109, 0xbf800000, 0x00000000, 0x3f248dbc, 0x3e85e35e, 0x3e85e35e,
                    0x3d0078af, 0x40775ef7, 0x3e85e35e, 0x408100f1, 0xbf268498, 0x3e85e35e,
                    0xc07dfe1d, 0xbf268498,
                ],
                &[0x00000078d235c547, 0x00000078d235c548],
            ),
        },
        FillPin {
            body: [
                0xc51867da, 0xc493da5c, 0xc3139901, 0xc5180072, 0xc4930b8e, 0xc30d91e5,
            ],
            query: [
                0xc51857da, 0xc493ba5c, 0xc3129901, 0xc5181072, 0xc4932b8e, 0xc30e91e5,
            ],
            flags: 0x00004000,
            served: (&[], &[], true),
            ok: true,
            kept: (&[], &[]),
        },
        FillPin {
            body: [
                0xc4d91415, 0xc41ecf6e, 0x439c1025, 0xc4d8db31, 0xc41e5da6, 0x439d93b3,
            ],
            query: [
                0xc4d9a415, 0xc41fef6e, 0x4399d025, 0xc4d84b31, 0xc41d3da6, 0x439fd3b3,
            ],
            flags: 0x00104111,
            served: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc39c5022, 0xc4d9b7a3, 0xc420168a,
                    0x439c5022, 0xc4d837a3, 0xc41ee357, 0x439c5022, 0xc4d9313d, 0xc41d168a,
                    0x439c5022, 0x00000000, 0x80000000, 0x3f800000, 0xc39c4edd, 0xc4d8eb26,
                    0xc41fd68a, 0x439c4edd, 0xc4d8eb26, 0xc41d568a, 0x439c4edd, 0xc4d9eb26,
                    0xc41e968a, 0x439c4edd,
                ],
                &[0x0000009af360931d, 0x0000009af360931e],
                false,
            ),
            ok: false,
            kept: (&[], &[]),
        },
        FillPin {
            body: [
                0xc51847da, 0xc4939a5c, 0xc3119901, 0xc5182072, 0xc4934b8e, 0xc30f91e5,
            ],
            query: [
                0xc51897da, 0xc4943a5c, 0xc3169901, 0xc517d072, 0xc492ab8e, 0xc30a91e5,
            ],
            flags: 0x00104111,
            served: (
                &[
                    0xbde055e1, 0x3e88035b, 0x3f753419, 0x433a6a9d, 0xc5189426, 0xc49432f5,
                    0xc310fd94, 0xc517d426, 0xc493995b, 0xc310f311, 0xc51850f3, 0xc492b2f5,
                    0xc313d6a1, 0x00000000, 0x00000000, 0x3f800000, 0x43119b90, 0xc5189426,
                    0xc49432f5, 0xc3119b90, 0xc517d426, 0xc493995b, 0xc3119b90, 0xc51850f3,
                    0xc492b2f5, 0xc3119b90, 0xbf800000, 0x00000000, 0x3f248dbb, 0xc518204a,
                    0xc518204a, 0xc49372f5, 0xc30d91e5, 0xc518204a, 0xc492f2f5, 0xc3129901,
                    0xc518204a, 0xc493f2f5, 0xc3129901, 0x00000000, 0x80000000, 0x3f800000,
                    0x4311995c, 0xc5182078, 0xc49412f5, 0xc311995c, 0xc5182078, 0xc492d2f5,
                    0xc311995c, 0xc518a078, 0xc49372f5, 0xc311995c, 0x00000000, 0x80000000,
                    0x3f248dbc, 0x4311992f, 0xc5183426, 0xc49412f5, 0xc311992f, 0xc5183426,
                    0xc492d2f5, 0xc311992f, 0xc518b426, 0xc49372f5, 0xc311992f,
                ],
                &[
                    0x0000008a2ba29f78,
                    0x0000008a2ba29f79,
                    0x0000008a2ba29f7a,
                    0x0000008a2ba29f7b,
                    0x0000008a2ba29f7c,
                ],
                true,
            ),
            ok: true,
            kept: (
                &[
                    0xbde055e1, 0x3e88035b, 0x3f753419, 0x433a6a9d, 0xc5189426, 0xc49432f5,
                    0xc310fd94, 0xc517d426, 0xc493995b, 0xc310f311, 0xc51850f3, 0xc492b2f5,
                    0xc313d6a1, 0x00000000, 0x00000000, 0x3f800000, 0x43119b90, 0xc5189426,
                    0xc49432f5, 0xc3119b90, 0xc517d426, 0xc493995b, 0xc3119b90, 0xc51850f3,
                    0xc492b2f5, 0xc3119b90, 0xbf800000, 0x00000000, 0x3f248dbb, 0xc518204a,
                    0xc518204a, 0xc49372f5, 0xc30d91e5, 0xc518204a, 0xc492f2f5, 0xc3129901,
                    0xc518204a, 0xc493f2f5, 0xc3129901, 0x00000000, 0x80000000, 0x3f800000,
                    0x4311995c, 0xc5182078, 0xc49412f5, 0xc311995c, 0xc5182078, 0xc492d2f5,
                    0xc311995c, 0xc518a078, 0xc49372f5, 0xc311995c, 0x00000000, 0x80000000,
                    0x3f248dbc, 0x4311992f, 0xc5183426, 0xc49412f5, 0xc311992f, 0xc5183426,
                    0xc492d2f5, 0xc311992f, 0xc518b426, 0xc49372f5, 0xc311992f,
                ],
                &[
                    0x0000008a2ba29f78,
                    0x0000008a2ba29f79,
                    0x0000008a2ba29f7a,
                    0x0000008a2ba29f7b,
                    0x0000008a2ba29f7c,
                ],
            ),
        },
        FillPin {
            body: [
                0xc50914f6, 0x449b26a2, 0xc341ed4f, 0xc508f884, 0x449b5f86, 0xc33ddeac,
            ],
            query: [
                0xc5091cf6, 0x449b16a2, 0xc3426d4f, 0xc508f084, 0x449b6f86, 0xc33d5eac,
            ],
            flags: 0x00004000,
            served: (
                &[
                    0x00000000, 0x80000000, 0x7fc00000, 0x43416daa, 0xc508fa4b, 0x449aa314,
                    0xc3416daa, 0xc508fa4b, 0x449be314, 0xc3416daa, 0xc5097a4b, 0x449b4314,
                    0xc3416daa, 0x00000000, 0x00000000, 0x3f800000, 0x43416daa, 0xc50966bd,
                    0x449a8314, 0xc3416daa, 0xc508a6bd, 0x449b1cae, 0xc3416daa, 0xc509238a,
                    0x449c0314, 0xc3416daa, 0xbf800000, 0x00000000, 0x80000000, 0xc509007e,
                    0xc509007e, 0x449b4314, 0xc33c5eac, 0xc509007e, 0x449bc314, 0xc3426d4f,
                    0xc509007e, 0x449ac314, 0xc3426d4f, 0xbeab1e2d, 0xbeee9817, 0x3f51b92d,
                    0x4098974d, 0xc50966bd, 0x449a8314, 0xc3478fb5, 0xc508a6bd, 0x449b1cae,
                    0xc33fef77, 0xc509238a, 0x449c0314, 0xc33f05a0, 0xbe904386, 0xbd66e022,
                    0x3f75341b, 0xc3b52c29, 0xc50966bd, 0x449a8314, 0xc343abf9, 0xc508a6bd,
                    0x449b1cae, 0xc33fdbf7, 0xc509238a, 0x449c0314, 0xc341bae7,
                ],
                &[
                    0x000000e7ebdca7e2,
                    0x000000e7ebdca7e3,
                    0x000000e7ebdca7e4,
                    0x000000e7ebdca7e5,
                    0x000000e7ebdca7e6,
                ],
                true,
            ),
            ok: true,
            kept: (
                &[
                    0x00000000, 0x80000000, 0x7fc00000, 0x43416daa, 0xc508fa4b, 0x449aa314,
                    0xc3416daa, 0xc508fa4b, 0x449be314, 0xc3416daa, 0xc5097a4b, 0x449b4314,
                    0xc3416daa, 0x00000000, 0x00000000, 0x3f800000, 0x43416daa, 0xc50966bd,
                    0x449a8314, 0xc3416daa, 0xc508a6bd, 0x449b1cae, 0xc3416daa, 0xc509238a,
                    0x449c0314, 0xc3416daa, 0xbeab1e2d, 0xbeee9817, 0x3f51b92d, 0x4098974d,
                    0xc50966bd, 0x449a8314, 0xc3478fb5, 0xc508a6bd, 0x449b1cae, 0xc33fef77,
                    0xc509238a, 0x449c0314, 0xc33f05a0, 0xbe904386, 0xbd66e022, 0x3f75341b,
                    0xc3b52c29, 0xc50966bd, 0x449a8314, 0xc343abf9, 0xc508a6bd, 0x449b1cae,
                    0xc33fdbf7, 0xc509238a, 0x449c0314, 0xc341bae7,
                ],
                &[
                    0x000000e7ebdca7e2,
                    0x000000e7ebdca7e3,
                    0x000000e7ebdca7e5,
                    0x000000e7ebdca7e6,
                ],
            ),
        },
    ];
    for pin in cases {
        check_fill(pin, false);
    }
}

/// `0x783a40`.
#[test]
fn at_783a40() {
    let cases: &[FillPin] = &[
        FillPin {
            body: [
                0x4537bfaf, 0xc53b5820, 0x439f4cd9, 0x4537ca59, 0xc53b4d76, 0x43a0a4d9,
            ],
            query: [
                0x4537bfaf, 0xc53b5820, 0x439f4cd9, 0x4537ca59, 0xc53b4d76, 0x43a0a4d9,
            ],
            flags: 0x00004000,
            served: (
                &[
                    0xbf800000, 0x00000000, 0x80000000, 0x4537cf26, 0x4537cf26, 0xc53b52cb,
                    0x43a1a4d9, 0x4537cf26, 0xc53b12cb, 0x439eccd9, 0x4537cf26, 0xc53b92cb,
                    0x439eccd9, 0xbe56d969, 0x3f2cddff, 0xbf800000, 0x4516fbfb, 0x45376504,
                    0xc53bb2cb, 0x43a11bb7, 0x45382504, 0xc53b65fe, 0x43a098be, 0x4537a837,
                    0xc53af2cb, 0x439c0067,
                ],
                &[0x00000007e2eda6ff, 0x00000007e2eda700],
                true,
            ),
            ok: true,
            kept: (&[], &[]),
        },
        FillPin {
            body: [
                0xc50914f6, 0x449b26a2, 0xc341ed4f, 0xc508f884, 0x449b5f86, 0xc33ddeac,
            ],
            query: [
                0xc50914f6, 0x449b26a2, 0xc341ed4f, 0xc508f884, 0x449b5f86, 0xc33ddeac,
            ],
            flags: 0x00100311,
            served: (&[], &[], true),
            ok: true,
            kept: (&[], &[]),
        },
        FillPin {
            body: [
                0x45096c3e, 0xc4eded86, 0xc2d709a1, 0x450978b0, 0xc4edd4a2, 0xc2d409a1,
            ],
            query: [
                0x45096c3e, 0xc4eded86, 0xc2d709a1, 0x450978b0, 0xc4edd4a2, 0xc2d409a1,
            ],
            flags: 0x00020000,
            served: (
                &[
                    0x00000000, 0x00000000, 0xbf800000, 0x42d909a1, 0x45092277, 0xc4ee8114,
                    0xc2d909a1, 0x4509c277, 0xc4ee0114, 0xc2d909a1, 0x45095a77, 0xc4ed4114,
                    0xc2d909a1, 0x00000000, 0x00000000, 0x3f800000, 0x42d909a1, 0x45091277,
                    0xc4eea114, 0xc2d909a1, 0x4509d277, 0xc4ee077a, 0xc2d909a1, 0x450955aa,
                    0xc4ed2114, 0xc2d909a1, 0xbe80dfbc, 0xbe0def59, 0x3f75341c, 0x43c46e5d,
                    0x45091277, 0xc4eea114, 0xc2dc2942, 0x4509d277, 0xc4ee077a, 0xc2d47708,
                    0x450955aa, 0xc4ed2114, 0xc2d67b0e,
                ],
                &[0x000000efd8a60c75, 0x000000efd8a60c76, 0x000000efd8a60c77],
                true,
            ),
            ok: true,
            kept: (
                &[
                    0x00000000, 0x00000000, 0xbf800000, 0x42d909a1, 0x45092277, 0xc4ee8114,
                    0xc2d909a1, 0x4509c277, 0xc4ee0114, 0xc2d909a1, 0x45095a77, 0xc4ed4114,
                    0xc2d909a1, 0x00000000, 0x00000000, 0x3f800000, 0x42d909a1, 0x45091277,
                    0xc4eea114, 0xc2d909a1, 0x4509d277, 0xc4ee077a, 0xc2d909a1, 0x450955aa,
                    0xc4ed2114, 0xc2d909a1, 0xbe80dfbc, 0xbe0def59, 0x3f75341c, 0x43c46e5d,
                    0x45091277, 0xc4eea114, 0xc2dc2942, 0x4509d277, 0xc4ee077a, 0xc2d47708,
                    0x450955aa, 0xc4ed2114, 0xc2d67b0e,
                ],
                &[0x000000efd8a60c75, 0x000000efd8a60c76, 0x000000efd8a60c77],
            ),
        },
        FillPin {
            body: [
                0x44d0d76b, 0xc4acb5c1, 0xc313b6a7, 0x44d0ecc1, 0xc4aca06b, 0xc311625f,
            ],
            query: [
                0x44d0d76b, 0xc4acb5c1, 0xc313b6a7, 0x44d0ecc1, 0xc4aca06b, 0xc311625f,
            ],
            flags: 0x00104111,
            served: (
                &[
                    0x00000000, 0x00000000, 0x3f248dba, 0x4313b6d5, 0x44d02216, 0xc4ad6b16,
                    0xc313b6d5, 0x44d1a216, 0xc4acd17c, 0xc313b6d5, 0x44d0a87c, 0xc4abeb16,
                    0xc313b6d5, 0xbf800000, 0x00000000, 0x80000000, 0x44d0ecc1, 0x44d0ecc1,
                    0xc4acab16, 0xc30f625f, 0x44d0ecc1, 0xc4ac2b16, 0xc314b6a7, 0x44d0ecc1,
                    0xc4ad2b16, 0xc314b6a7, 0x00000000, 0x00000000, 0x00000000, 0x4313b75d,
                    0x44d04216, 0xc4ad4b16, 0xc313b75d, 0x44d18216, 0xc4accb16, 0xc313b75d,
                    0x44d0b216, 0xc4ac0b16, 0xc313b75d, 0x00000000, 0x00000000, 0x3f800000,
                    0x4313b702, 0x44d02216, 0xc4ad6b16, 0xc313b702, 0x44d1a216, 0xc4acd17c,
                    0xc313b702, 0x44d0a87c, 0xc4abeb16, 0xc313b702, 0x00000000, 0x80000000,
                    0x3f800000, 0x4313b702, 0x44d0ecb5, 0xc4ad4b16, 0xc313b702, 0x44d0ecb5,
                    0xc4ac0b16, 0xc313b702, 0x44cfecb5, 0xc4acab16, 0xc313b702,
                ],
                &[
                    0x000000e31f98207a,
                    0x000000e31f98207b,
                    0x000000e31f98207c,
                    0x000000e31f98207d,
                    0x000000e31f98207e,
                ],
                true,
            ),
            ok: true,
            kept: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x4313b702, 0x44d02216, 0xc4ad6b16,
                    0xc313b702, 0x44d1a216, 0xc4acd17c, 0xc313b702, 0x44d0a87c, 0xc4abeb16,
                    0xc313b702, 0x00000000, 0x80000000, 0x3f800000, 0x4313b702, 0x44d0ecb5,
                    0xc4ad4b16, 0xc313b702, 0x44d0ecb5, 0xc4ac0b16, 0xc313b702, 0x44cfecb5,
                    0xc4acab16, 0xc313b702,
                ],
                &[0x000000e31f98207d, 0x000000e31f98207e],
            ),
        },
        FillPin {
            body: [
                0xc5253151, 0xc4e86475, 0xc25b5636, 0xc52524df, 0xc4e84b91, 0xc258acc9,
            ],
            query: [
                0xc5253151, 0xc4e86475, 0xc25b5636, 0xc52524df, 0xc4e84b91, 0xc258acc9,
            ],
            flags: 0x00104111,
            served: (
                &[
                    0x00000000, 0x00000000, 0x3f248dbc, 0x425b57a2, 0xc5258b18, 0xc4e91803,
                    0xc25b57a2, 0xc524cb18, 0xc4e87e69, 0xc25b57a2, 0xc52547e5, 0xc4e79803,
                    0xc25b57a2, 0xbf800000, 0x00000000, 0x80000000, 0xc52524d9, 0xc52524d9,
                    0xc4e85803, 0xc250acc9, 0xc52524d9, 0xc4e7d803, 0xc25f5636, 0xc52524d9,
                    0xc4e8d803, 0xc25f5636,
                ],
                &[0x000000547e9d12d2, 0x000000547e9d12d3],
                true,
            ),
            ok: true,
            kept: (
                &[
                    0x00000000, 0x00000000, 0x3f248dbc, 0x425b57a2, 0xc5258b18, 0xc4e91803,
                    0xc25b57a2, 0xc524cb18, 0xc4e87e69, 0xc25b57a2, 0xc52547e5, 0xc4e79803,
                    0xc25b57a2,
                ],
                &[0x000000547e9d12d2],
            ),
        },
        FillPin {
            body: [
                0xc529c2dd, 0xc512a4e0, 0x42d6d3b6, 0xc529b009, 0xc512920c, 0x42daa24b,
            ],
            query: [
                0xc529c2dd, 0xc512a4e0, 0x42d6d3b6, 0xc529b009, 0xc512920c, 0x42daa24b,
            ],
            flags: 0x00104111,
            served: (&[], &[], false),
            ok: false,
            kept: (&[], &[]),
        },
        FillPin {
            body: [
                0x453a96ff, 0x4539da66, 0x4398108e, 0x453aa6ff, 0x4539ea66, 0x4399688e,
            ],
            query: [
                0x453a96ff, 0x4539da66, 0x4398108e, 0x453aa6ff, 0x4539ea66, 0x4399688e,
            ],
            flags: 0x00104111,
            served: (
                &[
                    0x00000000, 0x80000000, 0x3f800000, 0xc398108b, 0x453aa705, 0x45399266,
                    0x4398108b, 0x453aa705, 0x453a3266, 0x4398108b, 0x453a2705, 0x4539e266,
                    0x4398108b, 0x00000000, 0x80000000, 0x7fc00000, 0xc397ea28, 0x453aa6ff,
                    0x45399266, 0x4397ea28, 0x453aa6ff, 0x453a3266, 0x4397ea28, 0x453a26ff,
                    0x4539e266, 0x4397ea28,
                ],
                &[0x000000feaff06502, 0x000000feaff06503],
                false,
            ),
            ok: false,
            kept: (&[], &[]),
        },
        FillPin {
            body: [
                0xc529c2dd, 0xc512a4e0, 0x42d6d3b6, 0xc529b009, 0xc512920c, 0x42daa24b,
            ],
            query: [
                0xc529c2dd, 0xc512a4e0, 0x42d6d3b6, 0xc529b009, 0xc512920c, 0x42daa24b,
            ],
            flags: 0x00104111,
            served: (
                &[
                    0x00000000, 0x00000000, 0x3f248dbb, 0xc2d4d3b6, 0xc52a1973, 0xc512fb76,
                    0x42d4d3b6, 0xc5295973, 0xc512aea9, 0x42d4d3b6, 0xc529d640, 0xc5123b76,
                    0x42d4d3b6, 0xbf800000, 0x00000000, 0xbf800000, 0xc529a009, 0xc529a009,
                    0xc5129b76, 0x42dea24b, 0xc529a009, 0xc5125b76, 0x42d4d3b6, 0xc529a009,
                    0xc512db76, 0x42d4d3b6, 0x00000000, 0x00000000, 0x3f800000, 0xc2d6ce97,
                    0xc52a1973, 0xc512fb76, 0x42d6ce97, 0xc5295973, 0xc512aea9, 0x42d6ce97,
                    0xc529d640, 0xc5123b76, 0x42d6ce97, 0xbf800000, 0x00000000, 0x80000000,
                    0xc529afe1, 0xc529afe1, 0xc5129b76, 0x42dea24b, 0xc529afe1, 0xc5125b76,
                    0x42d4d3b6, 0xc529afe1, 0xc512db76, 0x42d4d3b6,
                ],
                &[
                    0x00000057ec52f6e8,
                    0x00000057ec52f6e9,
                    0x00000057ec52f6ea,
                    0x00000057ec52f6eb,
                ],
                true,
            ),
            ok: true,
            kept: (
                &[
                    0x00000000, 0x00000000, 0x3f248dbb, 0xc2d4d3b6, 0xc52a1973, 0xc512fb76,
                    0x42d4d3b6, 0xc5295973, 0xc512aea9, 0x42d4d3b6, 0xc529d640, 0xc5123b76,
                    0x42d4d3b6, 0x00000000, 0x00000000, 0x3f800000, 0xc2d6ce97, 0xc52a1973,
                    0xc512fb76, 0x42d6ce97, 0xc5295973, 0xc512aea9, 0x42d6ce97, 0xc529d640,
                    0xc5123b76, 0x42d6ce97,
                ],
                &[0x00000057ec52f6e8, 0x00000057ec52f6ea],
            ),
        },
    ];
    for pin in cases {
        check_fill(pin, true);
    }
}

/// `0x75f0a0`.
#[test]
fn at_75f0a0() {
    let cases: &[GatherPin] = &[
        GatherPin {
            block: [
                0x3fd20f2a, 0xbdf5dd3e, 0x3ff5f19b, 0x10200000, 0x00000200, 0x00000000, 0x3ec71de7,
                0x4001c71c, 0x3f800000, 0x00000000, 0x409d7c67, 0xc0a00000,
            ],
            unit: [false, false, false],
            args: &[0x40000000, 0x00000000, 0x7f800000],
            cached: [
                0xc06fdc28, 0xc0b04953, 0xc0450732, 0x40e0f5a9, 0x40a89a69, 0x410f2ffa,
            ],
            movement: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xbff5c418, 0xc08b7c36, 0xc0c3d775,
                    0x3ff5c418, 0x40f483ca, 0xbfa8f76d, 0x3ff5c418, 0xbe22b9e3, 0x40bc288b,
                    0x3ff5c418, 0x00000000, 0x00000000, 0x3f800000, 0xbff5ad57, 0xc056f86b,
                    0xc0a3d775, 0x3ff5ad57, 0x40d483ca, 0xbf8f5dd4, 0x3ff5ad57, 0x3e107950,
                    0x409c288b, 0x3ff5ad57,
                ],
                &[0x00000051664b5766, 0x00000051664b5767],
            ),
            liquid: (
                &[
                    0x00000000, 0x80000000, 0x3f248dbc, 0xbff5c418, 0x3fa047b0, 0xc0a3d775,
                    0x3ff5c418, 0x3fa047b0, 0x409c288b, 0x3ff5c418, 0xc0d7ee14, 0xbdf5dd3e,
                    0x3ff5c418,
                ],
                &[0x000000561575afb2],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0xbfcf8b35, 0xc08b7c36, 0xc0c3d775,
                            0x3fcf8b35, 0x40f483ca, 0xbfa8f76d, 0x3fcf8b35, 0xbe22b9e3, 0x40bc288b,
                            0x3fcf8b35, 0xbf800000, 0x00000000, 0x7fc00000, 0x40151e85, 0x40151e85,
                            0xbdf5dd3e, 0x40be5ff5, 0x40151e85, 0x40785116, 0x3f6be336, 0x40151e85,
                            0xc083d775, 0x3f6be336, 0xbf800000, 0x00000000, 0x80000000, 0x4001ecf5,
                            0x4001ecf5, 0xbdf5dd3e, 0x40be5ff5, 0x4001ecf5, 0x40785116, 0x3f6be336,
                            0x4001ecf5, 0xc083d775, 0x3f6be336,
                        ],
                        &[0x0000007db1050854, 0x0000007db1050855, 0x0000007db1050856],
                        true,
                    ),
                ),
                (0x00020000, (&[], &[], true)),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[
                (
                    [
                        0x3fa047b0, 0xbf024a9b, 0x3ff5f19b, 0x4001eb52, 0x3e89a698, 0x407cbfea,
                    ],
                    [
                        0xc06fdc28, 0xc0b04953, 0xc0450732, 0x40e0f5a9, 0x40a89a69, 0x7f800000,
                    ],
                    0x00102111,
                ),
                (
                    [
                        0x3fa047b0, 0xbf024a9b, 0x3ff5f19b, 0x4001eb52, 0x3e89a698, 0x407cbfea,
                    ],
                    [
                        0xc06fdc28, 0xc0b04953, 0xc0450732, 0x40e0f5a9, 0x40a89a69, 0x7f800000,
                    ],
                    0x00020000,
                ),
            ],
            movement_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xbfcf8b35, 0xc08b7c36, 0xc0c3d775,
                    0x3fcf8b35, 0x40f483ca, 0xbfa8f76d, 0x3fcf8b35, 0xbe22b9e3, 0x40bc288b,
                    0x3fcf8b35, 0xbf800000, 0x00000000, 0x7fc00000, 0x40151e85, 0x40151e85,
                    0xbdf5dd3e, 0x40be5ff5, 0x40151e85, 0x40785116, 0x3f6be336, 0x40151e85,
                    0xc083d775, 0x3f6be336, 0xbf800000, 0x00000000, 0x80000000, 0x4001ecf5,
                    0x4001ecf5, 0xbdf5dd3e, 0x40be5ff5, 0x4001ecf5, 0x40785116, 0x3f6be336,
                    0x4001ecf5, 0xc083d775, 0x3f6be336,
                ],
                &[0x0000007db1050854, 0x0000007db1050855, 0x0000007db1050856],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0xc06fdc28, 0xc0b04953, 0xc0450732, 0x40e0f5a9, 0x40a89a69, 0x7f800000,
            ],
        },
        GatherPin {
            block: [
                0x4537c504, 0xc53b52cb, 0x439f4cd9, 0x00000001, 0x00000000, 0x00000000, 0x3eaaaaab,
                0x402c0000, 0x3f000000, 0x00000000, 0x43ae4cd9, 0xc0a00000,
            ],
            unit: [true, false, true],
            args: &[0xbfccc9b5, 0x3ec98bf7, 0x80000000],
            cached: [
                0x45367faf, 0xc53c9820, 0x43954cd9, 0x45390a59, 0xc53a0d76, 0x43aaa4d9,
            ],
            movement: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc39f2673, 0x45377504, 0xc53ba2cb,
                    0x439f2673, 0x45381504, 0xc53b62cb, 0x439f2673, 0x4537ad04, 0xc53b02cb,
                    0x439f2673, 0x00000000, 0x00000000, 0xbf800000, 0xc39f2673, 0x45376504,
                    0xc53bb2cb, 0x439f2673, 0x45382504, 0xc53b65fe, 0x439f2673, 0x4537a837,
                    0xc53af2cb, 0x439f2673,
                ],
                &[0x000000faaeb9e66b, 0x000000faaeb9e66c],
            ),
            liquid: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc39f4cab, 0x45376504, 0xc53bb2cb,
                    0x439f4cab, 0x45382504, 0xc53b65fe, 0x439f4cab, 0x4537a837, 0xc53af2cb,
                    0x439f4cab, 0xbf800000, 0x00000000, 0x80000000, 0x4537ca5f, 0x4537ca5f,
                    0xc53b52cb, 0x43a1a4d9, 0x4537ca5f, 0xc53b12cb, 0x439eccd9, 0x4537ca5f,
                    0xc53b92cb, 0x439eccd9,
                ],
                &[0x000000809f5032bd, 0x000000809f5032be],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0xbf800000, 0xc39f4cc2, 0x45376504, 0xc53bb2cb,
                            0x439f4cc2, 0x45382504, 0xc53b65fe, 0x439f4cc2, 0x4537a837, 0xc53af2cb,
                            0x439f4cc2, 0xbf800000, 0x00000000, 0x80000000, 0x4537ca5c, 0x4537ca5c,
                            0xc53b52cb, 0x43a1a4d9, 0x4537ca5c, 0xc53b12cb, 0x439eccd9, 0x4537ca5c,
                            0xc53b92cb, 0x439eccd9, 0x00000000, 0x00000000, 0x00000000, 0xc39f4cab,
                            0x45376504, 0xc53bb2cb, 0x439f4cab, 0x45382504, 0xc53b65fe, 0x439f4cab,
                            0x4537a837, 0xc53af2cb, 0x439f4cab, 0xbf800000, 0x00000000, 0x00000000,
                            0x4537ca5f, 0x4537ca5f, 0xc53b52cb, 0x43a1a4d9, 0x4537ca5f, 0xc53b12cb,
                            0x439eccd9, 0x4537ca5f, 0xc53b92cb, 0x439eccd9,
                        ],
                        &[
                            0x00000054ea1f7d07,
                            0x00000054ea1f7d08,
                            0x00000054ea1f7d09,
                            0x00000054ea1f7d0a,
                        ],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0xc39f4cd9, 0x45376504, 0xc53bb2cb,
                            0x439f4cd9, 0x45382504, 0xc53b65fe, 0x439f4cd9, 0x4537a837, 0xc53af2cb,
                            0x439f4cd9, 0x00000000, 0x00000000, 0x3f800000, 0xc39f4cac, 0x45377504,
                            0xc53ba2cb, 0x439f4cac, 0x45381504, 0xc53b62cb, 0x439f4cac, 0x4537ad04,
                            0xc53b02cb, 0x439f4cac,
                        ],
                        &[0x000000fdb094c2a5, 0x000000fdb094c2a6],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[],
            movement_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc39f2673, 0x45377504, 0xc53ba2cb,
                    0x439f2673, 0x45381504, 0xc53b62cb, 0x439f2673, 0x4537ad04, 0xc53b02cb,
                    0x439f2673, 0x00000000, 0x00000000, 0xbf800000, 0xc39f2673, 0x45376504,
                    0xc53bb2cb, 0x439f2673, 0x45382504, 0xc53b65fe, 0x439f2673, 0x4537a837,
                    0xc53af2cb, 0x439f2673,
                ],
                &[0x000000faaeb9e66b, 0x000000faaeb9e66c],
            ),
            liquid_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc39f4cab, 0x45376504, 0xc53bb2cb,
                    0x439f4cab, 0x45382504, 0xc53b65fe, 0x439f4cab, 0x4537a837, 0xc53af2cb,
                    0x439f4cab, 0xbf800000, 0x00000000, 0x80000000, 0x4537ca5f, 0x4537ca5f,
                    0xc53b52cb, 0x43a1a4d9, 0x4537ca5f, 0xc53b12cb, 0x439eccd9, 0x4537ca5f,
                    0xc53b92cb, 0x439eccd9,
                ],
                &[0x000000809f5032bd, 0x000000809f5032be],
            ),
            cached_after: [
                0x45367faf, 0xc53c9820, 0x43954cd9, 0x45390a59, 0xc53a0d76, 0x43aaa4d9,
            ],
        },
        GatherPin {
            block: [
                0xc39db9b2, 0xc4e7fc98, 0x436f22f4, 0x00001000, 0x00004000, 0x00000000, 0x3ea489fa,
                0x3f9c3369, 0x3f800000, 0x0000012c, 0x436f22f4, 0x41a00000,
            ],
            unit: [true, false, true],
            args: &[0x7fc00000, 0x80000000, 0xbe06b821],
            cached: [
                0xc38662d4, 0xc4e226e1, 0x438f117a, 0xc3831090, 0xc4e1524f, 0x4392adae,
            ],
            movement: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc36f200a, 0xc3a039b2, 0xc4e89c98,
                    0x436f200a, 0xc39b39b2, 0xc4e81c98, 0x436f200a, 0xc39e79b2, 0xc4e75c98,
                    0x436f200a, 0x00000000, 0x00000000, 0x3f800000, 0xc36f2065, 0xc3a0b9b2,
                    0xc4e8bc98, 0x436f2065, 0xc39ab9b2, 0xc4e822fe, 0x436f2065, 0xc39ea018,
                    0xc4e73c98, 0x436f2065,
                ],
                &[0x000000b825a24ed0, 0x000000b825a24ed1],
            ),
            liquid: (
                &[
                    0xbde013ab, 0xbf101c0c, 0x3f51b930, 0xc49f5f1f, 0xc3a0b9b2, 0xc4e8bc98,
                    0x4369fcbf, 0xc39ab9b2, 0xc4e822fe, 0x436ee365, 0xc39ea018, 0xc4e73c98,
                    0x4372cb3e,
                ],
                &[0x00000080e4e32b96],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x3f24bd16, 0xbe960ea2, 0x3f3504e1, 0xc3fee60e, 0xc3a0b9b2, 0xc4e8bc98,
                            0x4371c9b9, 0xc39ab9b2, 0xc4e822fe, 0x4368db54, 0xc39ea018, 0xc4e73c98,
                            0x4372f080,
                        ],
                        &[0x00000047d5eeee7d],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0xc36f2299, 0xc3a0b9b2, 0xc4e8bc98,
                            0x436f2299, 0xc39ab9b2, 0xc4e822fe, 0x436f2299, 0xc39ea018, 0xc4e73c98,
                            0x436f2299, 0xbf800000, 0x00000000, 0x80000000, 0xc39d9062, 0xc39d9062,
                            0xc4e7fc98, 0x43725b5b, 0xc39d9062, 0xc4e77c98, 0x436e22f4, 0xc39d9062,
                            0xc4e87c98, 0x436e22f4,
                        ],
                        &[0x000000c3653c3f7d, 0x000000c3653c3f7e],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[(
                [
                    0xc39de2d4, 0xc4e806e1, 0x436f22f4, 0xc39d9090, 0xc4e7f24f, 0x43705b5b,
                ],
                [
                    0xc38662d4, 0xc4e80c36, 0x436ed69b, 0xc3831090, 0xc4e1524f, 0x4392adae,
                ],
                0x00108111,
            )],
            movement_after: (
                &[
                    0x3f24bd16, 0xbe960ea2, 0x3f3504e1, 0xc3fee60e, 0xc3a0b9b2, 0xc4e8bc98,
                    0x4371c9b9, 0xc39ab9b2, 0xc4e822fe, 0x4368db54, 0xc39ea018, 0xc4e73c98,
                    0x4372f080,
                ],
                &[0x00000047d5eeee7d],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0xc38662d4, 0xc4e80c36, 0x436ed69b, 0xc3831090, 0xc4e1524f, 0x4392adae,
            ],
        },
        GatherPin {
            block: [
                0xc529b973, 0xc5129b76, 0x42d6d3b6, 0x00000000, 0x00000000, 0x00000000, 0x3f169883,
                0x3ff3a551, 0x3f800000, 0x0000012c, 0x430969db, 0x00000000,
            ],
            unit: [true, false, true],
            args: &[0xbeaf648e, 0xc03780be, 0x7fc00000],
            cached: [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            movement: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc2d63a1c, 0xc52a1973, 0xc512fb76,
                    0x42d63a1c, 0xc5295973, 0xc512aea9, 0x42d63a1c, 0xc529d640, 0xc5123b76,
                    0x42d63a1c,
                ],
                &[0x000000cd35616c9e],
            ),
            liquid: (
                &[
                    0x00000000, 0x80000000, 0x3f800000, 0xc2d6ce97, 0xc529c2dd, 0xc512eb76,
                    0x42d6ce97, 0xc529c2dd, 0xc5124b76, 0x42d6ce97, 0xc52a42dd, 0xc5129b76,
                    0x42d6ce97,
                ],
                &[0x000000fdafa2756a],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0xbf800000, 0x00000000, 0xbf800000, 0xc529afe1, 0xc529afe1, 0xc5129b76,
                            0x42dea24b, 0xc529afe1, 0xc5125b76, 0x42d4d3b6, 0xc529afe1, 0xc512db76,
                            0x42d4d3b6,
                        ],
                        &[0x0000002a78c0e840],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0xbf800000, 0x00000000, 0x80000000, 0xc529b009, 0xc529b009, 0xc5129b76,
                            0x42dea24b, 0xc529b009, 0xc5125b76, 0x42d4d3b6, 0xc529b009, 0xc512db76,
                            0x42d4d3b6,
                        ],
                        &[0x0000000c538a51f6],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[(
                [
                    0xc529c2dd, 0xc512a4e0, 0x42d6d3b6, 0xc529b009, 0xc512920c, 0x42daa24b,
                ],
                [
                    0xc529cb03, 0xc512d56b, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
                ],
                0x00108111,
            )],
            movement_after: (
                &[
                    0xbf800000, 0x00000000, 0xbf800000, 0xc529afe1, 0xc529afe1, 0xc5129b76,
                    0x42dea24b, 0xc529afe1, 0xc5125b76, 0x42d4d3b6, 0xc529afe1, 0xc512db76,
                    0x42d4d3b6,
                ],
                &[0x0000002a78c0e840],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0xc529cb03, 0xc512d56b, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
        },
        GatherPin {
            block: [
                0xc53057d1, 0x43bd6d42, 0xc3073e6d, 0x10200000, 0x00004000, 0xbf4ccccd, 0x3eaaaaab,
                0x402c0000, 0x3f000000, 0x00000000, 0xc3043e6d, 0x41a00000,
            ],
            unit: [true, false, true],
            args: &[0x00000000, 0x00000000, 0xc0e00000],
            cached: [
                0xc530ad26, 0x43bac297, 0xc30c3e6d, 0xc530027c, 0x43c017ed, 0xc2ff1cda,
            ],
            movement: (&[], &[]),
            liquid: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x43073e74, 0xc530b7d1, 0x43ba6d42,
                    0xc3073e74, 0xc52ff7d1, 0x43bcd3a8, 0xc3073e74, 0xc530749e, 0x43c06d42,
                    0xc3073e74, 0xbf800000, 0x00000000, 0x80000000, 0xc530527b, 0xc530527b,
                    0x43bd6d42, 0xc3028e6d, 0xc530527b, 0x43bf6d42, 0xc3083e6d, 0xc530527b,
                    0x43bb6d42, 0xc3083e6d,
                ],
                &[0x000000d0360d0354, 0x000000d0360d0355],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0x43073e74, 0xc530b7d1, 0x43ba6d42,
                            0xc3073e74, 0xc52ff7d1, 0x43bcd3a8, 0xc3073e74, 0xc530749e, 0x43c06d42,
                            0xc3073e74, 0x00000000, 0x00000000, 0x3f800000, 0x43073ecf, 0xc530a7d1,
                            0x43baed42, 0xc3073ecf, 0xc53007d1, 0x43bced42, 0xc3073ecf, 0xc5306fd1,
                            0x43bfed42, 0xc3073ecf, 0xbed41c03, 0xbf12b2da, 0x3f3504e3, 0xc455fa22,
                            0xc530b7d1, 0x43ba6d42, 0xc30ff4cc, 0xc52ff7d1, 0x43bcd3a8, 0xc305092a,
                            0xc530749e, 0x43c06d42, 0xc303c54f, 0x00000000, 0x00000000, 0x3f800000,
                            0x43073e74, 0xc530b7d1, 0x43ba6d42, 0xc3073e74, 0xc52ff7d1, 0x43bcd3a8,
                            0xc3073e74, 0xc530749e, 0x43c06d42, 0xc3073e74, 0x00000000, 0x00000000,
                            0x3f800000, 0x43073e74, 0xc530a7d1, 0x43baed42, 0xc3073e74, 0xc53007d1,
                            0x43bced42, 0xc3073e74, 0xc5306fd1, 0x43bfed42, 0xc3073e74,
                        ],
                        &[
                            0x000000cb33ebda6a,
                            0x000000cb33ebda6b,
                            0x000000cb33ebda6c,
                            0x000000cb33ebda6d,
                            0x000000cb33ebda6e,
                        ],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0xbf800000, 0x00000000, 0x80000000, 0xc530427c, 0xc530427c, 0x43bd6d42,
                            0xc3028e6d, 0xc530427c, 0x43bf6d42, 0xc3083e6d, 0xc530427c, 0x43bb6d42,
                            0xc3083e6d,
                        ],
                        &[0x000000cbd52092c1],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[
                (
                    [
                        0xc5305d26, 0x43bd4297, 0xc3073e6d, 0xc530527c, 0x43bd97ed, 0xc3048e6d,
                    ],
                    [
                        0xc530ad26, 0x43bac297, 0xc30e6918, 0xc530027c, 0x43c017ed, 0xc2ff1cda,
                    ],
                    0x00108111,
                ),
                (
                    [
                        0xc5305d26, 0x43bd4297, 0xc3073e6d, 0xc530527c, 0x43bd97ed, 0xc3048e6d,
                    ],
                    [
                        0xc530ad26, 0x43bac297, 0xc30e6918, 0xc530027c, 0x43c017ed, 0xc2ff1cda,
                    ],
                    0x00020000,
                ),
            ],
            movement_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x43073e74, 0xc530b7d1, 0x43ba6d42,
                    0xc3073e74, 0xc52ff7d1, 0x43bcd3a8, 0xc3073e74, 0xc530749e, 0x43c06d42,
                    0xc3073e74, 0x00000000, 0x00000000, 0x3f800000, 0x43073ecf, 0xc530a7d1,
                    0x43baed42, 0xc3073ecf, 0xc53007d1, 0x43bced42, 0xc3073ecf, 0xc5306fd1,
                    0x43bfed42, 0xc3073ecf, 0xbed41c03, 0xbf12b2da, 0x3f3504e3, 0xc455fa22,
                    0xc530b7d1, 0x43ba6d42, 0xc30ff4cc, 0xc52ff7d1, 0x43bcd3a8, 0xc305092a,
                    0xc530749e, 0x43c06d42, 0xc303c54f, 0x00000000, 0x00000000, 0x3f800000,
                    0x43073e74, 0xc530b7d1, 0x43ba6d42, 0xc3073e74, 0xc52ff7d1, 0x43bcd3a8,
                    0xc3073e74, 0xc530749e, 0x43c06d42, 0xc3073e74, 0x00000000, 0x00000000,
                    0x3f800000, 0x43073e74, 0xc530a7d1, 0x43baed42, 0xc3073e74, 0xc53007d1,
                    0x43bced42, 0xc3073e74, 0xc5306fd1, 0x43bfed42, 0xc3073e74,
                ],
                &[
                    0x000000cb33ebda6a,
                    0x000000cb33ebda6b,
                    0x000000cb33ebda6c,
                    0x000000cb33ebda6d,
                    0x000000cb33ebda6e,
                ],
            ),
            liquid_after: (
                &[
                    0x3f800000, 0x80000000, 0x00000000, 0x4530427c, 0xc530427c, 0x43bd6d42,
                    0xc3028e6d, 0xc530427c, 0x43bf6d42, 0xc3083e6d, 0xc530427c, 0x43bb6d42,
                    0xc3083e6d,
                ],
                &[0x000000cbd52092c1],
            ),
            cached_after: [
                0xc530ad26, 0x43bac297, 0xc30e6918, 0xc530027c, 0x43c017ed, 0xc2ff1cda,
            ],
        },
        GatherPin {
            block: [
                0xc5183426, 0xc49372f5, 0xc3119901, 0x02000000, 0x00004000, 0xbf4ccccd, 0x3f9d9c33,
                0x4001c71c, 0x3f800000, 0x000005dc, 0xc3119901, 0xc0a00000,
            ],
            unit: [true, false, true],
            args: &[0x3f5b8658, 0x00000000, 0xc057ff74],
            cached: [
                0xc51897da, 0xc4943a5c, 0xc3169901, 0xc517d072, 0xc492ab8e, 0xc30a91e5,
            ],
            movement: (&[], &[]),
            liquid: (&[], &[]),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f248dba, 0x4311995c, 0xc5189426, 0xc49432f5,
                            0xc311995c, 0xc517d426, 0xc493995b, 0xc311995c, 0xc51850f3, 0xc492b2f5,
                            0xc311995c,
                        ],
                        &[0x000000c2b25969b0],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0x4311995c, 0xc5189426, 0xc49432f5,
                            0xc311995c, 0xc517d426, 0xc493995b, 0xc311995c, 0xc51850f3, 0xc492b2f5,
                            0xc311995c, 0x00000000, 0x00000000, 0x3f800000, 0x4311995d, 0xc5188426,
                            0xc49412f5, 0xc311995d, 0xc517e426, 0xc49392f5, 0xc311995d, 0xc5184c26,
                            0xc492d2f5, 0xc311995d,
                        ],
                        &[0x000000a59f8742d9, 0x000000a59f8742da],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[],
            movement_after: (&[], &[]),
            liquid_after: (&[], &[]),
            cached_after: [
                0xc51897da, 0xc4943a5c, 0xc3169901, 0xc517d072, 0xc492ab8e, 0xc30a91e5,
            ],
        },
        GatherPin {
            block: [
                0x3fd20f2a, 0xbdf5dd3e, 0x3ff5f19b, 0x10000000, 0x00000200, 0x00000000, 0x3ec71de7,
                0x4001c71c, 0x3f000000, 0x00000000, 0x3ff5f19b, 0xc0a00000,
            ],
            unit: [false, false, false],
            args: &[0x00000000, 0x00000000, 0x00000000],
            cached: [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            movement: (
                &[
                    0xbf800000, 0x00000000, 0x80000000, 0x4001ecf5, 0x4001ecf5, 0xbdf5dd3e,
                    0x40be5ff5, 0x4001ecf5, 0x40785116, 0x3f6be336, 0x4001ecf5, 0xc083d775,
                    0x3f6be336,
                ],
                &[0x000000173074b447],
            ),
            liquid: (
                &[
                    0x00000000, 0x80000000, 0x3f800000, 0xbff5f19b, 0x3fa047b0, 0xc0a3d775,
                    0x3ff5f19b, 0x3fa047b0, 0x409c288b, 0x3ff5f19b, 0xc0d7ee14, 0xbdf5dd3e,
                    0x3ff5f19b,
                ],
                &[0x00000058579141fc],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x80000000, 0x3f800000, 0xbf6be336, 0x3fd20f2a, 0xc0a3d775,
                            0x3f6be336, 0x3fd20f2a, 0x409c288b, 0x3f6be336, 0xc0cb7c36, 0xbdf5dd3e,
                            0x3f6be336, 0x00000000, 0x00000000, 0x3f800000, 0xbff5f19b, 0xc08b7c36,
                            0xc0c3d775, 0x3ff5f19b, 0x40f483ca, 0xbfa8f76d, 0x3ff5f19b, 0xbe22b9e3,
                            0x40bc288b, 0x3ff5f19b, 0xbf800000, 0x00000000, 0x80000000, 0x4001eb52,
                            0x4001eb52, 0xbdf5dd3e, 0x40be5ff5, 0x4001eb52, 0x40785116, 0x3f6be336,
                            0x4001eb52, 0xc083d775, 0x3f6be336, 0x00000000, 0x00000000, 0x3f800000,
                            0xbff5c407, 0xc08b7c36, 0xc0c3d775, 0x3ff5c407, 0x40f483ca, 0xbfa8f76d,
                            0x3ff5c407, 0xbe22b9e3, 0x40bc288b, 0x3ff5c407, 0xbf800000, 0x00000000,
                            0x80000000, 0x4002021c, 0x4002021c, 0xbdf5dd3e, 0x40be5ff5, 0x4002021c,
                            0x40785116, 0x3f6be336, 0x4002021c, 0xc083d775, 0x3f6be336,
                        ],
                        &[
                            0x000000168c5569a8,
                            0x000000168c5569a9,
                            0x000000168c5569aa,
                            0x000000168c5569ab,
                            0x000000168c5569ac,
                        ],
                        false,
                    ),
                ),
                (0x00020000, (&[], &[], true)),
            ],
            default: (&[], &[], true),
            ok: false,
            calls: &[(
                [
                    0x3fa047b0, 0xbf024a9b, 0x3ff5f19b, 0x4001eb52, 0x3e89a698, 0x407cbfea,
                ],
                [
                    0x00000000, 0xbf2cf546, 0x00000000, 0x400c95fd, 0x3edefbee, 0x4083b54a,
                ],
                0x00112111,
            )],
            movement_after: (
                &[
                    0x00000000, 0x80000000, 0x3f800000, 0xbf6be336, 0x3fd20f2a, 0xc0a3d775,
                    0x3f6be336, 0x3fd20f2a, 0x409c288b, 0x3f6be336, 0xc0cb7c36, 0xbdf5dd3e,
                    0x3f6be336, 0x00000000, 0x00000000, 0x3f800000, 0xbff5f19b, 0xc08b7c36,
                    0xc0c3d775, 0x3ff5f19b, 0x40f483ca, 0xbfa8f76d, 0x3ff5f19b, 0xbe22b9e3,
                    0x40bc288b, 0x3ff5f19b, 0xbf800000, 0x00000000, 0x80000000, 0x4001eb52,
                    0x4001eb52, 0xbdf5dd3e, 0x40be5ff5, 0x4001eb52, 0x40785116, 0x3f6be336,
                    0x4001eb52, 0xc083d775, 0x3f6be336, 0x00000000, 0x00000000, 0x3f800000,
                    0xbff5c407, 0xc08b7c36, 0xc0c3d775, 0x3ff5c407, 0x40f483ca, 0xbfa8f76d,
                    0x3ff5c407, 0xbe22b9e3, 0x40bc288b, 0x3ff5c407, 0xbf800000, 0x00000000,
                    0x80000000, 0x4002021c, 0x4002021c, 0xbdf5dd3e, 0x40be5ff5, 0x4002021c,
                    0x40785116, 0x3f6be336, 0x4002021c, 0xc083d775, 0x3f6be336,
                ],
                &[
                    0x000000168c5569a8,
                    0x000000168c5569a9,
                    0x000000168c5569aa,
                    0x000000168c5569ab,
                    0x000000168c5569ac,
                ],
            ),
            liquid_after: (
                &[
                    0x00000000, 0x80000000, 0x3f800000, 0xbff5f19b, 0x3fa047b0, 0xc0a3d775,
                    0x3ff5f19b, 0x3fa047b0, 0x409c288b, 0x3ff5f19b, 0xc0d7ee14, 0xbdf5dd3e,
                    0x3ff5f19b,
                ],
                &[0x00000058579141fc],
            ),
            cached_after: [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
        },
        GatherPin {
            block: [
                0xc39db9b2, 0xc4e7fc98, 0x436f22f4, 0x02200000, 0x00000000, 0x00000000, 0x3ea489fa,
                0x3f9c3369, 0x3f000000, 0x0000012c, 0x437222f4, 0xc0a00000,
            ],
            unit: [true, false, true],
            args: &[0xc0d7400a, 0x80000000, 0x3efcf4d7],
            cached: [
                0xc39dfc6e, 0xc4e80d47, 0x436eefc1, 0xc39d76f6, 0xc4e7ebe9, 0x43708e8e,
            ],
            movement: (
                &[
                    0xbf2e9626, 0xbe3f4fcf, 0x3f3504f9, 0xc436aebc, 0xc3a0b9b2, 0xc4e8bc98,
                    0x43677114, 0xc39ab9b2, 0xc4e822fe, 0x43744894, 0xc39ea018, 0xc4e73c98,
                    0x436ea9bd,
                ],
                &[0x000000bcc5cbf763],
            ),
            liquid: (&[], &[]),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0xc36f2299, 0xc3a0b9b2, 0xc4e8bc98,
                            0x436f2299, 0xc39ab9b2, 0xc4e822fe, 0x436f2299, 0xc39ea018, 0xc4e73c98,
                            0x436f2299,
                        ],
                        &[0x000000ab83ae4cc5],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0xbf800000, 0x00000000, 0x80000000, 0xc39d908c, 0xc39d908c, 0xc4e7fc98,
                            0x43725b5b, 0xc39d908c, 0xc4e77c98, 0x436e22f4, 0xc39d908c, 0xc4e87c98,
                            0x436e22f4,
                        ],
                        &[0x000000fbace3572c],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[
                (
                    [
                        0xc39de2d4, 0xc4e806e1, 0x436f22f4, 0xc39d9090, 0xc4e7f24f, 0x43705b5b,
                    ],
                    [
                        0xc3a15529, 0xc4e80d47, 0x436eefc1, 0xc39d76f6, 0xc4e7ebe9, 0x43710480,
                    ],
                    0x00128311,
                ),
                (
                    [
                        0xc39de2d4, 0xc4e806e1, 0x436f22f4, 0xc39d9090, 0xc4e7f24f, 0x43705b5b,
                    ],
                    [
                        0xc3a15529, 0xc4e80d47, 0x436eefc1, 0xc39d76f6, 0xc4e7ebe9, 0x43710480,
                    ],
                    0x00020000,
                ),
            ],
            movement_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc36f2299, 0xc3a0b9b2, 0xc4e8bc98,
                    0x436f2299, 0xc39ab9b2, 0xc4e822fe, 0x436f2299, 0xc39ea018, 0xc4e73c98,
                    0x436f2299,
                ],
                &[0x000000ab83ae4cc5],
            ),
            liquid_after: (
                &[
                    0x3f800000, 0x80000000, 0x00000000, 0x439d908c, 0xc39d908c, 0xc4e7fc98,
                    0x43725b5b, 0xc39d908c, 0xc4e77c98, 0x436e22f4, 0xc39d908c, 0xc4e87c98,
                    0x436e22f4,
                ],
                &[0x000000fbace3572c],
            ),
            cached_after: [
                0xc3a15529, 0xc4e80d47, 0x436eefc1, 0xc39d76f6, 0xc4e7ebe9, 0x43710480,
            ],
        },
        GatherPin {
            block: [
                0x44b3917c, 0x452526df, 0xc2a4179d, 0x00000000, 0x00000000, 0xbf4ccccd, 0x3f9f945b,
                0x40b73952, 0x3f800000, 0x000005dc, 0xc2502f3a, 0x00000000,
            ],
            unit: [true, false, true],
            args: &[0x40000000, 0x00000000, 0x00000000],
            cached: [
                0x44b36331, 0x45250fb9, 0xc2a47e03, 0x44b3bfc7, 0x45253e05, 0xc2983da1,
            ],
            movement: (
                &[
                    0x00000000, 0x80000000, 0x3f800000, 0x42a41cbc, 0x44b3b961, 0x4524d6df,
                    0xc2a41cbc, 0x44b3b961, 0x452576df, 0xc2a41cbc, 0x44b2b961, 0x452526df,
                    0xc2a41cbc,
                ],
                &[0x000000d4ab2fbbcd],
            ),
            liquid: (
                &[
                    0xbf34f4dc, 0xbc9878e1, 0x3f248dba, 0x448c7092, 0x44b2d17c, 0x4524c6df,
                    0xc2b2e5c4, 0x44b4517c, 0x452513ac, 0xc29aa737, 0x44b357e2, 0x452586df,
                    0xc2a9de6b,
                ],
                &[0x000000782bc5a1f9],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0x42a41853, 0x44b2d17c, 0x4524c6df,
                            0xc2a41853, 0x44b4517c, 0x452513ac, 0xc2a41853, 0x44b357e2, 0x452586df,
                            0xc2a41853, 0xbf800000, 0x00000000, 0x80000000, 0x44b3b96c, 0x44b3b96c,
                            0x452526df, 0xc294a408, 0x44b3b96c, 0x452566df, 0xc2a6179d, 0x44b3b96c,
                            0x4524e6df, 0xc2a6179d, 0x00000000, 0x00000000, 0x3f800000, 0x42a6179d,
                            0x44b2d17c, 0x4524c6df, 0xc2a6179d, 0x44b4517c, 0x452513ac, 0xc2a6179d,
                            0x44b357e2, 0x452586df, 0xc2a6179d, 0xbf800000, 0x00000000, 0x80000000,
                            0x44b3d961, 0x44b3d961, 0x452526df, 0xc294a408, 0x44b3d961, 0x452566df,
                            0xc2a6179d, 0x44b3d961, 0x4524e6df, 0xc2a6179d, 0x3dc8cd18, 0x3e8a4afd,
                            0x3f753418, 0xc441e89e, 0x44b2d17c, 0x4524c6df, 0xc2a03a5a, 0x44b4517c,
                            0x452513ac, 0xc2a56452, 0x44b357e2, 0x452586df, 0xc2a7db0f,
                        ],
                        &[
                            0x00000022b84a30d4,
                            0x00000022b84a30d5,
                            0x00000022b84a30d6,
                            0x00000022b84a30d7,
                            0x00000022b84a30d8,
                        ],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x00000000, 0x42a41805, 0x44b2f17c, 0x4524d6df,
                            0xc2a41805, 0x44b4317c, 0x452516df, 0xc2a41805, 0x44b3617c, 0x452576df,
                            0xc2a41805, 0x00000000, 0x00000000, 0xbf800000, 0x42a417aa, 0x44b2d17c,
                            0x4524c6df, 0xc2a417aa, 0x44b4517c, 0x452513ac, 0xc2a417aa, 0x44b357e2,
                            0x452586df, 0xc2a417aa,
                        ],
                        &[0x000000c48aaf4eeb, 0x000000c48aaf4eec],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[(
                [
                    0x44b36997, 0x452512ec, 0xc2a4179d, 0x44b3b961, 0x45253ad2, 0xc298a408,
                ],
                [
                    0x44b36331, 0x45250fb9, 0xc2a47e03, 0x44b3feb6, 0x45253e05, 0xc2983da1,
                ],
                0x00108111,
            )],
            movement_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x42a41853, 0x44b2d17c, 0x4524c6df,
                    0xc2a41853, 0x44b4517c, 0x452513ac, 0xc2a41853, 0x44b357e2, 0x452586df,
                    0xc2a41853, 0xbf800000, 0x00000000, 0x80000000, 0x44b3b96c, 0x44b3b96c,
                    0x452526df, 0xc294a408, 0x44b3b96c, 0x452566df, 0xc2a6179d, 0x44b3b96c,
                    0x4524e6df, 0xc2a6179d, 0x00000000, 0x00000000, 0x3f800000, 0x42a6179d,
                    0x44b2d17c, 0x4524c6df, 0xc2a6179d, 0x44b4517c, 0x452513ac, 0xc2a6179d,
                    0x44b357e2, 0x452586df, 0xc2a6179d, 0xbf800000, 0x00000000, 0x80000000,
                    0x44b3d961, 0x44b3d961, 0x452526df, 0xc294a408, 0x44b3d961, 0x452566df,
                    0xc2a6179d, 0x44b3d961, 0x4524e6df, 0xc2a6179d, 0x3dc8cd18, 0x3e8a4afd,
                    0x3f753418, 0xc441e89e, 0x44b2d17c, 0x4524c6df, 0xc2a03a5a, 0x44b4517c,
                    0x452513ac, 0xc2a56452, 0x44b357e2, 0x452586df, 0xc2a7db0f,
                ],
                &[
                    0x00000022b84a30d4,
                    0x00000022b84a30d5,
                    0x00000022b84a30d6,
                    0x00000022b84a30d7,
                    0x00000022b84a30d8,
                ],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0x44b36331, 0x45250fb9, 0xc2a47e03, 0x44b3feb6, 0x45253e05, 0xc2983da1,
            ],
        },
        GatherPin {
            block: [
                0xc5252b18, 0xc4e85803, 0xc25b5636, 0x02200000, 0x00004000, 0x00000000, 0x3ec71de7,
                0x3f2a5b36, 0x3f000000, 0x00000000, 0xc24f5636, 0xc0a00000,
            ],
            unit: [true, false, true],
            args: &[0xc0171680, 0x3f933472, 0x3ebed24c],
            cached: [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            movement: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x425b56ec, 0xc5258b18, 0xc4e91803,
                    0xc25b56ec, 0xc524cb18, 0xc4e87e69, 0xc25b56ec, 0xc52547e5, 0xc4e79803,
                    0xc25b56ec, 0xbf800000, 0x00000000, 0x80000000, 0xc52524dc, 0xc52524dc,
                    0xc4e85803, 0xc250acc9, 0xc52524dc, 0xc4e7d803, 0xc25f5636, 0xc52524dc,
                    0xc4e8d803, 0xc25f5636,
                ],
                &[0x00000037252cb279, 0x00000037252cb27a],
            ),
            liquid: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x425b590d, 0xc5257b18, 0xc4e8f803,
                    0xc25b590d, 0xc524db18, 0xc4e87803, 0xc25b590d, 0xc5254318, 0xc4e7b803,
                    0xc25b590d, 0x00000000, 0x00000000, 0x3f800000, 0x425b57a2, 0xc5258b18,
                    0xc4e91803, 0xc25b57a2, 0xc524cb18, 0xc4e87e69, 0xc25b57a2, 0xc52547e5,
                    0xc4e79803, 0xc25b57a2,
                ],
                &[0x0000002657cc64de, 0x0000002657cc64df],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x80000000, 0x3f800000, 0x425f5636, 0xc5251ea6, 0xc4e8f803,
                            0xc25f5636, 0xc5251ea6, 0xc4e7b803, 0xc25f5636, 0xc5259ea6, 0xc4e85803,
                            0xc25f5636, 0x00000000, 0x80000000, 0x3f800000, 0x425b57a2, 0xc52524d9,
                            0xc4e8f803, 0xc25b57a2, 0xc52524d9, 0xc4e7b803, 0xc25b57a2, 0xc525a4d9,
                            0xc4e85803, 0xc25b57a2,
                        ],
                        &[0x00000043b2c3b834, 0x00000043b2c3b835],
                        false,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x3f717573, 0xbdd09eb2, 0x3ea1e8ac, 0x45110f38, 0xc5258b18, 0xc4e91803,
                            0xc22026b5, 0xc524cb18, 0xc4e87e69, 0xc2949118, 0xc52547e5, 0xc4e79803,
                            0xc242cc10,
                        ],
                        &[0x00000077133952a3],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: false,
            calls: &[(
                [
                    0xc5253151, 0xc4e86475, 0xc25b5636, 0xc52524df, 0xc4e84b91, 0xc258acc9,
                ],
                [
                    0xc52559c2, 0xc4e844fd, 0xc25a833c, 0x00000000, 0x00000000, 0x00000000,
                ],
                0x00108311,
            )],
            movement_after: (
                &[
                    0x00000000, 0x80000000, 0x3f800000, 0x425f5636, 0xc5251ea6, 0xc4e8f803,
                    0xc25f5636, 0xc5251ea6, 0xc4e7b803, 0xc25f5636, 0xc5259ea6, 0xc4e85803,
                    0xc25f5636, 0x00000000, 0x80000000, 0x3f800000, 0x425b57a2, 0xc52524d9,
                    0xc4e8f803, 0xc25b57a2, 0xc52524d9, 0xc4e7b803, 0xc25b57a2, 0xc525a4d9,
                    0xc4e85803, 0xc25b57a2,
                ],
                &[0x00000043b2c3b834, 0x00000043b2c3b835],
            ),
            liquid_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x425b590d, 0xc5257b18, 0xc4e8f803,
                    0xc25b590d, 0xc524db18, 0xc4e87803, 0xc25b590d, 0xc5254318, 0xc4e7b803,
                    0xc25b590d, 0x00000000, 0x00000000, 0x3f800000, 0x425b57a2, 0xc5258b18,
                    0xc4e91803, 0xc25b57a2, 0xc524cb18, 0xc4e87e69, 0xc25b57a2, 0xc52547e5,
                    0xc4e79803, 0xc25b57a2,
                ],
                &[0x0000002657cc64de, 0x0000002657cc64df],
            ),
            cached_after: [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
        },
        GatherPin {
            block: [
                0xc49aec6a, 0xc4f36cca, 0x43683645, 0x00000001, 0x00000200, 0xbf4ccccd, 0x3eaaaaab,
                0x3fc00000, 0x3f800000, 0x0000012c, 0x43683645, 0x00000000,
            ],
            unit: [true, false, true],
            args: &[0x3e8348f6, 0x3f9496f7, 0x408db056],
            cached: [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            movement: (
                &[
                    0xbe1f061c, 0xbf514313, 0x3f0e00c9, 0xc4ef1bb4, 0xc49bac6a, 0xc4f42cca,
                    0x435d30b8, 0xc49a2c6a, 0xc4f39330, 0x43679f9b, 0xc49b2604, 0xc4f2acca,
                    0x43700cc5,
                ],
                &[0x00000027c7dc52cf],
            ),
            liquid: (
                &[
                    0x3f72d055, 0x3c9c4031, 0x3ea1e8ab, 0x448e7290, 0xc49bac6a, 0xc4f42cca,
                    0x43798f67, 0xc49a2c6a, 0xc4f39330, 0x4355472a, 0xc49b2604, 0xc4f2acca,
                    0x436c3d35,
                ],
                &[0x000000396c6349d4],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f248dbb, 0xc36835ea, 0xc49bac6a, 0xc4f42cca,
                            0x436835ea, 0xc49a2c6a, 0xc4f39330, 0x436835ea, 0xc49b2604, 0xc4f2acca,
                            0x436835ea, 0x00000000, 0x00000000, 0x3f800000, 0xc368358f, 0xc49b8c6a,
                            0xc4f40cca, 0x4368358f, 0xc49a4c6a, 0xc4f38cca, 0x4368358f, 0xc49b1c6a,
                            0xc4f2ccca, 0x4368358f, 0x3eea3d3d, 0xbeb10847, 0x3f248dbb, 0xc3942e7c,
                            0xc49bac6a, 0xc4f42cca, 0x4368c976, 0xc49a2c6a, 0xc4f39330, 0x43641c8b,
                            0xc49b2604, 0xc4f2acca, 0x436b8199,
                        ],
                        &[0x0000006f8eb1cac6, 0x0000006f8eb1cac7, 0x0000006f8eb1cac8],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0xc36835ea, 0xc49bac6a, 0xc4f42cca,
                            0x436835ea, 0xc49a2c6a, 0xc4f39330, 0x436835ea, 0xc49b2604, 0xc4f2acca,
                            0x436835ea, 0xbf800000, 0x00000000, 0x80000000, 0xc49ae1b4, 0xc49ae1b4,
                            0xc4f36cca, 0x436bb645, 0xc49ae1b4, 0xc4f2ecca, 0x43673645, 0xc49ae1b4,
                            0xc4f3ecca, 0x43673645,
                        ],
                        &[0x000000e4d6f411c7, 0x000000e4d6f411c8],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[(
                [
                    0xc49af715, 0xc4f37775, 0x43683645, 0xc49ae1bf, 0xc4f3621f, 0x4369b645,
                ],
                [
                    0xc49af435, 0xc4f357a4, 0x00000000, 0x00000000, 0x00000000, 0x436e4e73,
                ],
                0x00108111,
            )],
            movement_after: (
                &[
                    0x00000000, 0x00000000, 0x3f248dbb, 0xc36835ea, 0xc49bac6a, 0xc4f42cca,
                    0x436835ea, 0xc49a2c6a, 0xc4f39330, 0x436835ea, 0xc49b2604, 0xc4f2acca,
                    0x436835ea, 0x00000000, 0x00000000, 0x3f800000, 0xc368358f, 0xc49b8c6a,
                    0xc4f40cca, 0x4368358f, 0xc49a4c6a, 0xc4f38cca, 0x4368358f, 0xc49b1c6a,
                    0xc4f2ccca, 0x4368358f, 0x3eea3d3d, 0xbeb10847, 0x3f248dbb, 0xc3942e7c,
                    0xc49bac6a, 0xc4f42cca, 0x4368c976, 0xc49a2c6a, 0xc4f39330, 0x43641c8b,
                    0xc49b2604, 0xc4f2acca, 0x436b8199,
                ],
                &[0x0000006f8eb1cac6, 0x0000006f8eb1cac7, 0x0000006f8eb1cac8],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0xc49af435, 0xc4f357a4, 0x00000000, 0x00000000, 0x00000000, 0x436e4e73,
            ],
        },
        GatherPin {
            block: [
                0x452e48bf, 0x4466e241, 0x4329566e, 0x10200000, 0x00000000, 0xbf4ccccd, 0x3eaaaaab,
                0x4001c71c, 0x3f800000, 0x0000012c, 0x4329566e, 0xc0a00000,
            ],
            unit: [false, false, false],
            args: &[0xbe170471, 0xbe8fde33, 0x80000000],
            cached: [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            movement: (&[], &[]),
            liquid: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc32909a1, 0x452de8bf, 0x44656241,
                    0x432909a1, 0x452ea8bf, 0x44669574, 0x432909a1, 0x452e2bf2, 0x44686241,
                    0x432909a1, 0x00000000, 0x00000000, 0x3f800000, 0xc3290946, 0x452df8bf,
                    0x4465a241, 0x43290946, 0x452e98bf, 0x4466a241, 0x43290946, 0x452e30bf,
                    0x44682241, 0x43290946,
                ],
                &[0x000000f59da86dd1, 0x000000f59da86dd2],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x3f0dd841, 0x3e176073, 0x3f51b92e, 0xc4e38444, 0x452de8bf, 0x44656241,
                            0x432e3c2a, 0x452ea8bf, 0x44669574, 0x432540b5, 0x452e2bf2, 0x44686241,
                            0x43293aa2, 0xbf800000, 0x00000000, 0x80000000, 0x452e4e1a, 0x452e4e1a,
                            0x4466e241, 0x432d5d8a, 0x452e4e1a, 0x4467e241, 0x4328566e, 0x452e4e1a,
                            0x4465e241, 0x4328566e,
                        ],
                        &[0x0000008b9bbab824, 0x0000008b9bbab825],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x80000000, 0x3f800000, 0xc3295613, 0x452e4e1a, 0x4465a241,
                            0x43295613, 0x452e4e1a, 0x44682241, 0x43295613, 0x452dce1a, 0x4466e241,
                            0x43295613,
                        ],
                        &[0x0000003e545ae491],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[
                (
                    [
                        0x452e436a, 0x4466ccec, 0x4329566e, 0x452e4e14, 0x4466f796, 0x432b5d8a,
                    ],
                    [
                        0x00000000, 0x00000000, 0x00000000, 0x452e4e63, 0x4466f045, 0x432b8835,
                    ],
                    0x00102111,
                ),
                (
                    [
                        0x452e436a, 0x4466ccec, 0x4329566e, 0x452e4e14, 0x4466f796, 0x432b5d8a,
                    ],
                    [
                        0x00000000, 0x00000000, 0x00000000, 0x452e4e63, 0x4466f045, 0x432b8835,
                    ],
                    0x00020000,
                ),
            ],
            movement_after: (
                &[
                    0x3f0dd841, 0x3e176073, 0x3f51b92e, 0xc4e38444, 0x452de8bf, 0x44656241,
                    0x432e3c2a, 0x452ea8bf, 0x44669574, 0x432540b5, 0x452e2bf2, 0x44686241,
                    0x43293aa2, 0xbf800000, 0x00000000, 0x80000000, 0x452e4e1a, 0x452e4e1a,
                    0x4466e241, 0x432d5d8a, 0x452e4e1a, 0x4467e241, 0x4328566e, 0x452e4e1a,
                    0x4465e241, 0x4328566e,
                ],
                &[0x0000008b9bbab824, 0x0000008b9bbab825],
            ),
            liquid_after: (
                &[
                    0x80000000, 0x00000000, 0xbf800000, 0x43295613, 0x452e4e1a, 0x4465a241,
                    0x43295613, 0x452e4e1a, 0x44682241, 0x43295613, 0x452dce1a, 0x4466e241,
                    0x43295613,
                ],
                &[0x0000003e545ae491],
            ),
            cached_after: [
                0x00000000, 0x00000000, 0x00000000, 0x452e4e63, 0x4466f045, 0x432b8835,
            ],
        },
    ];
    for pin in cases {
        check_gather(pin, false);
    }
}

/// `0x75ff90`.
#[test]
fn at_75ff90() {
    let cases: &[GatherPin] = &[
        GatherPin {
            block: [
                0xbe0cb283, 0x3d0078af, 0x3eb2f6d1, 0x02000000, 0x00004000, 0x00000000, 0x3ec71de7,
                0x3fc2003a, 0x3f000000, 0x0000012c, 0x40565eda, 0x40e00000,
            ],
            unit: [true, false, true],
            args: &[0x40000000, 0x000001f4, 0x3ef8f66c, 0xbd7469fe, 0x3f5f2cc9],
            cached: [
                0x4239e512, 0x423a91e2, 0x423d65ee, 0x42550189, 0x4255ae5a, 0x425b75f0,
            ],
            movement: (&[], &[]),
            liquid: (
                &[
                    0xbf800000, 0x00000000, 0x80000000, 0x3e811fab, 0x3e811fab, 0x3d0078af,
                    0x40775ef7, 0x3e811fab, 0x408100f1, 0xbf268498, 0x3e811fab, 0xc07dfe1d,
                    0xbf268498,
                ],
                &[0x0000001fff36f9fc],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0xbeb24109, 0xc0c46594, 0xc0beff0f,
                            0x3eb24109, 0x40bb9a6c, 0xbf9595d4, 0x3eb24109, 0xbff7fcb7, 0x40c100f1,
                            0x3eb24109,
                        ],
                        &[0x0000009572d1a729],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f248dbb, 0xbead222f, 0xc0a46594, 0xc09eff0f,
                            0x3ead222f, 0x409b9a6c, 0xbf77f875, 0x3ead222f, 0xbfd19650, 0x40a100f1,
                            0x3ead222f, 0x00000000, 0x00000000, 0x3f800000, 0xbeadd819, 0xc0c46594,
                            0xc0beff0f, 0x3eadd819, 0x40bb9a6c, 0xbf9595d4, 0x3eadd819, 0xbff7fcb7,
                            0x40c100f1, 0x3eadd819,
                        ],
                        &[0x0000003f6f9fa526, 0x0000003f6f9fa527],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[(
                [
                    0xbf06bb94, 0xbeb70ed1, 0x3eb2f6d1, 0x3e80c4a6, 0x3ed72cfd, 0x3feebdee,
                ],
                [
                    0xbf99ec37, 0xbfca330c, 0x3e6134b1, 0x3ff33acd, 0x3fc2f3f7, 0x406f40eb,
                ],
                0x00108311,
            )],
            movement_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xbeb24109, 0xc0c46594, 0xc0beff0f,
                    0x3eb24109, 0x40bb9a6c, 0xbf9595d4, 0x3eb24109, 0xbff7fcb7, 0x40c100f1,
                    0x3eb24109,
                ],
                &[0x0000009572d1a729],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0xbf99ec37, 0xbfca330c, 0x3e6134b1, 0x3ff33acd, 0x3fc2f3f7, 0x406f40eb,
            ],
        },
        GatherPin {
            block: [
                0xc39db9b2, 0xc4e7fc98, 0x436f22f4, 0x00000001, 0x00000000, 0x00000000, 0x3ea489fa,
                0x3f9c3369, 0x3f000000, 0x000005dc, 0x4386917a, 0xc0a00000,
            ],
            unit: [true, false, true],
            args: &[0x3f800000, 0x00000010, 0xbead9587, 0xbca7a95e, 0xbf70c80b],
            cached: [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            movement: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc36f2299, 0xc3a0b9b2, 0xc4e8bc98,
                    0x436f2299, 0xc39ab9b2, 0xc4e822fe, 0x436f2299, 0xc39ea018, 0xc4e73c98,
                    0x436f2299,
                ],
                &[0x000000638bdab95b],
            ),
            liquid: (
                &[
                    0xbf800000, 0x00000000, 0x80000000, 0xc39d6a29, 0xc39d6a29, 0xc4e7fc98,
                    0x43725b5b, 0xc39d6a29, 0xc4e77c98, 0x436e22f4, 0xc39d6a29, 0xc4e87c98,
                    0x436e22f4,
                ],
                &[0x00000023cd0d60c3],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0xc36f223e, 0xc3a039b2, 0xc4e89c98,
                            0x436f223e, 0xc39b39b2, 0xc4e81c98, 0x436f223e, 0xc39e79b2, 0xc4e75c98,
                            0x436f223e, 0x00000000, 0x00000000, 0x3f800000, 0xc36f2299, 0xc3a0b9b2,
                            0xc4e8bc98, 0x436f2299, 0xc39ab9b2, 0xc4e822fe, 0x436f2299, 0xc39ea018,
                            0xc4e73c98, 0x436f2299,
                        ],
                        &[0x0000008198103718, 0x0000008198103719],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0xc36f22c6, 0xc3a0b9b2, 0xc4e8bc98,
                            0x436f22c6, 0xc39ab9b2, 0xc4e822fe, 0x436f22c6, 0xc39ea018, 0xc4e73c98,
                            0x436f22c6, 0xbf800000, 0x00000000, 0x3f248dba, 0xc39d9079, 0xc39d9079,
                            0xc4e7fc98, 0x43725b5b, 0xc39d9079, 0xc4e77c98, 0x436e22f4, 0xc39d9079,
                            0xc4e87c98, 0x436e22f4,
                        ],
                        &[0x000000935a81ef8c, 0x000000935a81ef8d],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[(
                [
                    0xc39de2d4, 0xc4e806e1, 0x436f22f4, 0xc39d9090, 0xc4e7f24f, 0x43705b5b,
                ],
                [
                    0xc39e49bf, 0xc4e81b82, 0x436bf140, 0xc39d550a, 0xc4e7de56, 0x43715bb6,
                ],
                0x00108111,
            )],
            movement_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc36f223e, 0xc3a039b2, 0xc4e89c98,
                    0x436f223e, 0xc39b39b2, 0xc4e81c98, 0x436f223e, 0xc39e79b2, 0xc4e75c98,
                    0x436f223e, 0x00000000, 0x00000000, 0x3f800000, 0xc36f2299, 0xc3a0b9b2,
                    0xc4e8bc98, 0x436f2299, 0xc39ab9b2, 0xc4e822fe, 0x436f2299, 0xc39ea018,
                    0xc4e73c98, 0x436f2299,
                ],
                &[0x0000008198103718, 0x0000008198103719],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0xc39e49bf, 0xc4e81b82, 0x436bf140, 0xc39d550a, 0xc4e7de56, 0x43715bb6,
            ],
        },
        GatherPin {
            block: [
                0xc5183426, 0xc49372f5, 0xc3119901, 0x00200000, 0x00004000, 0xbf4ccccd, 0x3f9d9c33,
                0x4001c71c, 0x3f000000, 0x000005dc, 0xc2e73202, 0x41a00000,
            ],
            unit: [true, false, true],
            args: &[0x40000000, 0x00000010, 0x00000000, 0x00000000, 0x00000000],
            cached: [
                0xc51987da, 0xc4961a5c, 0xc3259901, 0xc516e072, 0xc490cb8e, 0xc2f723c9,
            ],
            movement: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x4311e5ce, 0xc5189426, 0xc49432f5,
                    0xc311e5ce, 0xc517d426, 0xc493995b, 0xc311e5ce, 0xc51850f3, 0xc492b2f5,
                    0xc311e5ce, 0x00000000, 0x00000000, 0x3f800000, 0x4311e629, 0xc5188426,
                    0xc49412f5, 0xc311e629, 0xc517e426, 0xc49392f5, 0xc311e629, 0xc5184c26,
                    0xc492d2f5, 0xc311e629,
                ],
                &[0x000000ff5ba2f65c, 0x000000ff5ba2f65d],
            ),
            liquid: (&[], &[]),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x80000000, 0xbf800000, 0x4311e5ce, 0xc5182078, 0xc49412f5,
                            0xc311e5ce, 0xc5182078, 0xc492d2f5, 0xc311e5ce, 0xc518a078, 0xc49372f5,
                            0xc311e5ce, 0x00000000, 0x00000000, 0x3f248dba, 0x4311992f, 0xc5189426,
                            0xc49432f5, 0xc311992f, 0xc517d426, 0xc493995b, 0xc311992f, 0xc51850f3,
                            0xc492b2f5, 0xc311992f, 0x00000000, 0x00000000, 0x3f800000, 0x4311995c,
                            0xc5189426, 0xc49432f5, 0xc311995c, 0xc517d426, 0xc493995b, 0xc311995c,
                            0xc51850f3, 0xc492b2f5, 0xc311995c, 0x00000000, 0x00000000, 0x3f800000,
                            0x4311995c, 0xc5188426, 0xc49412f5, 0xc311995c, 0xc517e426, 0xc49392f5,
                            0xc311995c, 0xc5184c26, 0xc492d2f5, 0xc311995c,
                        ],
                        &[
                            0x00000010225225d1,
                            0x00000010225225d2,
                            0x00000010225225d3,
                            0x00000010225225d4,
                        ],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0x43119908, 0xc5189426, 0xc49432f5,
                            0xc3119908, 0xc517d426, 0xc493995b, 0xc3119908, 0xc51850f3, 0xc492b2f5,
                            0xc3119908, 0x00000000, 0x00000000, 0x3f800000, 0x43119908, 0xc5188426,
                            0xc49412f5, 0xc3119908, 0xc517e426, 0xc49392f5, 0xc3119908, 0xc5184c26,
                            0xc492d2f5, 0xc3119908,
                        ],
                        &[0x000000065f8c01a5, 0x000000065f8c01a6],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[
                (
                    [
                        0xc51847da, 0xc4939a5c, 0xc3119901, 0xc5182072, 0xc4934b8e, 0xc30f91e5,
                    ],
                    [
                        0xc5186009, 0xc493cab9, 0xc312995c, 0xc5180843, 0xc4931b31, 0xc30e918a,
                    ],
                    0x00108111,
                ),
                (
                    [
                        0xc51847da, 0xc4939a5c, 0xc3119901, 0xc5182072, 0xc4934b8e, 0xc30f91e5,
                    ],
                    [
                        0xc5186009, 0xc493cab9, 0xc312995c, 0xc5180843, 0xc4931b31, 0xc30e918a,
                    ],
                    0x00020000,
                ),
            ],
            movement_after: (
                &[
                    0x00000000, 0x80000000, 0xbf800000, 0x4311e5ce, 0xc5182078, 0xc49412f5,
                    0xc311e5ce, 0xc5182078, 0xc492d2f5, 0xc311e5ce, 0xc518a078, 0xc49372f5,
                    0xc311e5ce, 0x00000000, 0x00000000, 0x3f248dba, 0x4311992f, 0xc5189426,
                    0xc49432f5, 0xc311992f, 0xc517d426, 0xc493995b, 0xc311992f, 0xc51850f3,
                    0xc492b2f5, 0xc311992f, 0x00000000, 0x00000000, 0x3f800000, 0x4311995c,
                    0xc5189426, 0xc49432f5, 0xc311995c, 0xc517d426, 0xc493995b, 0xc311995c,
                    0xc51850f3, 0xc492b2f5, 0xc311995c, 0x00000000, 0x00000000, 0x3f800000,
                    0x4311995c, 0xc5188426, 0xc49412f5, 0xc311995c, 0xc517e426, 0xc49392f5,
                    0xc311995c, 0xc5184c26, 0xc492d2f5, 0xc311995c,
                ],
                &[
                    0x00000010225225d1,
                    0x00000010225225d2,
                    0x00000010225225d3,
                    0x00000010225225d4,
                ],
            ),
            liquid_after: (
                &[
                    0x80000000, 0x80000000, 0xbf800000, 0xc3119908, 0xc5189426, 0xc49432f5,
                    0xc3119908, 0xc517d426, 0xc493995b, 0xc3119908, 0xc51850f3, 0xc492b2f5,
                    0xc3119908, 0x80000000, 0x80000000, 0xbf800000, 0xc3119908, 0xc5188426,
                    0xc49412f5, 0xc3119908, 0xc517e426, 0xc49392f5, 0xc3119908, 0xc5184c26,
                    0xc492d2f5, 0xc3119908,
                ],
                &[0x000000065f8c01a5, 0x000000065f8c01a6],
            ),
            cached_after: [
                0xc5186009, 0xc493cab9, 0xc312995c, 0xc5180843, 0xc4931b31, 0xc30e918a,
            ],
        },
        GatherPin {
            block: [
                0x3ecf6de7, 0xbf036004, 0xbe3fa8dc, 0x10200000, 0x00004000, 0x00000000, 0x3ec71de7,
                0x40b8cec6, 0x3f000000, 0x0000012c, 0xbe3fa8dc, 0xc0a00000,
            ],
            unit: [false, false, false],
            args: &[0x00000000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000],
            cached: [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            movement: (&[], &[]),
            liquid: (&[], &[]),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x3e5873e4, 0x3e47518f, 0x3f75341a, 0x3f17b635, 0xc0b30922, 0xc0d06c00,
                            0x3ff8446b, 0x40ccf6de, 0xbfdb499c, 0xbfd7907f, 0xbfb28aed, 0x40af9400,
                            0xbfb6841a, 0xbf2c8334, 0xbe5b5c3c, 0x3f3504f3, 0x3f122726, 0xc0b30922,
                            0xc0d06c00, 0xc101ccd4, 0x40ccf6de, 0xbfdb499c, 0x4098e32e, 0xbfb28aed,
                            0x40af9400, 0xbef2ecf1,
                        ],
                        &[0x0000003972099286, 0x0000003972099287],
                        false,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0x3e405ee7, 0xc0b30922, 0xc0d06c00,
                            0xbe405ee7, 0x40ccf6de, 0xbfdb499c, 0xbe405ee7, 0xbfb28aed, 0x40af9400,
                            0xbe405ee7, 0xbf800000, 0x00000000, 0x80000000, 0x3f4b736a, 0x3f4b736a,
                            0xbf036004, 0x40f2d17f, 0x3f4b736a, 0x405f27ff, 0xbf97f51c, 0x3f4b736a,
                            0xc0906c00, 0xbf97f51c,
                        ],
                        &[0x0000007a2bfcae9d, 0x0000007a2bfcae9e],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: false,
            calls: &[(
                [
                    0x3c850000, 0xbf66eef8, 0xbe3fa8dc, 0x3f4b45e7, 0xbdfe8884, 0x40b2d17f,
                ],
                [
                    0xbe15c040, 0xbf884384, 0xbe4114f3, 0x3f74ddf7, 0x3d1c6ff8, 0x40b2dce0,
                ],
                0x00102111,
            )],
            movement_after: (
                &[
                    0x3e5873e4, 0x3e47518f, 0x3f75341a, 0x3f17b635, 0xc0b30922, 0xc0d06c00,
                    0x3ff8446b, 0x40ccf6de, 0xbfdb499c, 0xbfd7907f, 0xbfb28aed, 0x40af9400,
                    0xbfb6841a, 0xbf2c8334, 0xbe5b5c3c, 0x3f3504f3, 0x3f122726, 0xc0b30922,
                    0xc0d06c00, 0xc101ccd4, 0x40ccf6de, 0xbfdb499c, 0x4098e32e, 0xbfb28aed,
                    0x40af9400, 0xbef2ecf1,
                ],
                &[0x0000003972099286, 0x0000003972099287],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0xbe15c040, 0xbf884384, 0xbe4114f3, 0x3f74ddf7, 0x3d1c6ff8, 0x40b2dce0,
            ],
        },
        GatherPin {
            block: [
                0xc5183426, 0xc49372f5, 0xc3119901, 0x00200000, 0x00004000, 0xbf4ccccd, 0x3f9d9c33,
                0x4001c71c, 0x3f800000, 0x0000012c, 0xc30e9901, 0x00000000,
            ],
            unit: [true, false, true],
            args: &[0x40000000, 0x00000064, 0x3e8a7300, 0x3f431c59, 0xbf1695b0],
            cached: [
                0xc51557da, 0xc48dba5c, 0xc2c53202, 0xc514d072, 0xc48cab8e, 0xc2b523ca,
            ],
            movement: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x4311e5ce, 0xc5189426, 0xc49432f5,
                    0xc311e5ce, 0xc517d426, 0xc493995b, 0xc311e5ce, 0xc51850f3, 0xc492b2f5,
                    0xc311e5ce, 0xbf800000, 0x00000000, 0x80000000, 0xc5181ba6, 0xc5181ba6,
                    0xc49372f5, 0xc30d91e5, 0xc5181ba6, 0xc492f2f5, 0xc3129901, 0xc5181ba6,
                    0xc493f2f5, 0xc3129901,
                ],
                &[0x00000074ede90dfc, 0x00000074ede90dfd],
            ),
            liquid: (&[], &[]),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x7fc00000, 0x43119beb, 0xc5188426, 0xc49412f5,
                            0xc3119beb, 0xc517e426, 0xc49392f5, 0xc3119beb, 0xc5184c26, 0xc492d2f5,
                            0xc3119beb, 0x00000000, 0x00000000, 0x3f800000, 0x43119b90, 0xc5189426,
                            0xc49432f5, 0xc3119b90, 0xc517d426, 0xc493995b, 0xc3119b90, 0xc51850f3,
                            0xc492b2f5, 0xc3119b90, 0x00000000, 0x00000000, 0x3f800000, 0x4311e5ce,
                            0xc5189426, 0xc49432f5, 0xc311e5ce, 0xc517d426, 0xc493995b, 0xc311e5ce,
                            0xc51850f3, 0xc492b2f5, 0xc311e5ce, 0xbf800000, 0x00000000, 0x80000000,
                            0xc5181ba6, 0xc5181ba6, 0xc49372f5, 0xc30d91e5, 0xc5181ba6, 0xc492f2f5,
                            0xc3129901, 0xc5181ba6, 0xc493f2f5, 0xc3129901, 0xbf800000, 0x00000000,
                            0x80000000, 0xc5182072, 0xc5182072, 0xc49372f5, 0xc30d91e5, 0xc5182072,
                            0xc492f2f5, 0xc3129901, 0xc5182072, 0xc493f2f5, 0xc3129901,
                        ],
                        &[
                            0x000000d880dd982d,
                            0x000000d880dd982e,
                            0x000000d880dd982f,
                            0x000000d880dd9830,
                            0x000000d880dd9831,
                        ],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x80000000, 0x3f800000, 0x4311995c, 0xc5182078, 0xc49412f5,
                            0xc311995c, 0xc5182078, 0xc492d2f5, 0xc311995c, 0xc518a078, 0xc49372f5,
                            0xc311995c,
                        ],
                        &[0x00000040b844acce],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[
                (
                    [
                        0xc51847da, 0xc4939a5c, 0xc3119901, 0xc5182072, 0xc4934b8e, 0xc30f91e5,
                    ],
                    [
                        0xc5185bb5, 0xc493b255, 0xc3132ff2, 0xc51803f0, 0xc49302cd, 0xc30f2820,
                    ],
                    0x00108111,
                ),
                (
                    [
                        0xc51847da, 0xc4939a5c, 0xc3119901, 0xc5182072, 0xc4934b8e, 0xc30f91e5,
                    ],
                    [
                        0xc5185bb5, 0xc493b255, 0xc3132ff2, 0xc51803f0, 0xc49302cd, 0xc30f2820,
                    ],
                    0x00020000,
                ),
            ],
            movement_after: (
                &[
                    0x00000000, 0x00000000, 0x7fc00000, 0x43119beb, 0xc5188426, 0xc49412f5,
                    0xc3119beb, 0xc517e426, 0xc49392f5, 0xc3119beb, 0xc5184c26, 0xc492d2f5,
                    0xc3119beb, 0x00000000, 0x00000000, 0x3f800000, 0x43119b90, 0xc5189426,
                    0xc49432f5, 0xc3119b90, 0xc517d426, 0xc493995b, 0xc3119b90, 0xc51850f3,
                    0xc492b2f5, 0xc3119b90, 0x00000000, 0x00000000, 0x3f800000, 0x4311e5ce,
                    0xc5189426, 0xc49432f5, 0xc311e5ce, 0xc517d426, 0xc493995b, 0xc311e5ce,
                    0xc51850f3, 0xc492b2f5, 0xc311e5ce, 0xbf800000, 0x00000000, 0x80000000,
                    0xc5181ba6, 0xc5181ba6, 0xc49372f5, 0xc30d91e5, 0xc5181ba6, 0xc492f2f5,
                    0xc3129901, 0xc5181ba6, 0xc493f2f5, 0xc3129901, 0xbf800000, 0x00000000,
                    0x80000000, 0xc5182072, 0xc5182072, 0xc49372f5, 0xc30d91e5, 0xc5182072,
                    0xc492f2f5, 0xc3129901, 0xc5182072, 0xc493f2f5, 0xc3129901,
                ],
                &[
                    0x000000d880dd982d,
                    0x000000d880dd982e,
                    0x000000d880dd982f,
                    0x000000d880dd9830,
                    0x000000d880dd9831,
                ],
            ),
            liquid_after: (
                &[
                    0x80000000, 0x00000000, 0xbf800000, 0xc311995c, 0xc5182078, 0xc49412f5,
                    0xc311995c, 0xc5182078, 0xc492d2f5, 0xc311995c, 0xc518a078, 0xc49372f5,
                    0xc311995c,
                ],
                &[0x00000040b844acce],
            ),
            cached_after: [
                0xc5185bb5, 0xc493b255, 0xc3132ff2, 0xc51803f0, 0xc49302cd, 0xc30f2820,
            ],
        },
        GatherPin {
            block: [
                0x44d0e216, 0xc4acab16, 0xc313b6a7, 0x02000000, 0x00000200, 0x00000000, 0x3eaaaaab,
                0x401511f5, 0x3f800000, 0x00000000, 0xc313b6a7, 0x00000000,
            ],
            unit: [false, false, false],
            args: &[0x3e800000, 0x00000000, 0x3f800000, 0x00000000, 0x00000000],
            cached: [
                0x44ce576b, 0xc4af35c1, 0xc327b6a7, 0x44d36cc1, 0xc4aa206b, 0xc2fac4be,
            ],
            movement: (
                &[
                    0x00000000, 0x80000000, 0x3f800000, 0x4313b702, 0x44d0eccc, 0xc4ad4b16,
                    0xc313b702, 0x44d0eccc, 0xc4ac0b16, 0xc313b702, 0x44cfeccc, 0xc4acab16,
                    0xc313b702,
                ],
                &[0x0000007297baa0e6],
            ),
            liquid: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x4313b6a7, 0x44d02216, 0xc4ad6b16,
                    0xc313b6a7, 0x44d1a216, 0xc4acd17c, 0xc313b6a7, 0x44d0a87c, 0xc4abeb16,
                    0xc313b6a7, 0x00000000, 0x00000000, 0x3f800000, 0x4313b6d5, 0x44d04216,
                    0xc4ad4b16, 0xc313b6d5, 0x44d18216, 0xc4accb16, 0xc313b6d5, 0x44d0b216,
                    0xc4ac0b16, 0xc313b6d5,
                ],
                &[0x000000d552467c31, 0x000000d552467c32],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x80000000, 0x3f248dbc, 0x4313b702, 0x44d0d76b, 0xc4ad4b16,
                            0xc313b702, 0x44d0d76b, 0xc4ac0b16, 0xc313b702, 0x44cfd76b, 0xc4acab16,
                            0xc313b702,
                        ],
                        &[0x0000009b9f651c02],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x80000000, 0x3f800000, 0x4313b6a7, 0x44d0eccc, 0xc4ad4b16,
                            0xc313b6a7, 0x44d0eccc, 0xc4ac0b16, 0xc313b6a7, 0x44cfeccc, 0xc4acab16,
                            0xc313b6a7,
                        ],
                        &[0x0000001a85dff168],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[(
                [
                    0x44d0d76b, 0xc4acb5c1, 0xc313b6a7, 0x44d0ecc1, 0xc4aca06b, 0xc311625f,
                ],
                [
                    0x44d0d2f5, 0xc4acbe37, 0xc313d702, 0x44d0f937, 0xc4ac97f5, 0xc3114204,
                ],
                0x00122311,
            )],
            movement_after: (
                &[
                    0x00000000, 0x80000000, 0x3f248dbc, 0x4313b702, 0x44d0d76b, 0xc4ad4b16,
                    0xc313b702, 0x44d0d76b, 0xc4ac0b16, 0xc313b702, 0x44cfd76b, 0xc4acab16,
                    0xc313b702,
                ],
                &[0x0000009b9f651c02],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0x44d0d2f5, 0xc4acbe37, 0xc313d702, 0x44d0f937, 0xc4ac97f5, 0xc3114204,
            ],
        },
        GatherPin {
            block: [
                0x3fd20f2a, 0xbdf5dd3e, 0x3ff5f19b, 0x00000001, 0x00004000, 0xbf4ccccd, 0x3ec71de7,
                0x4001c71c, 0x3f000000, 0x00000000, 0x409d7c67, 0x41a00000,
            ],
            unit: [true, false, true],
            args: &[0x00000000, 0x00000064, 0x3f3ff07b, 0x3effa50c, 0x3ede5253],
            cached: [
                0x3f86ae17, 0xbf357dce, 0x3fdc5801, 0x400eb81f, 0x3ef00cfe, 0x4084c65b,
            ],
            movement: (&[], &[]),
            liquid: (
                &[
                    0x00000000, 0x00000000, 0x7fc00000, 0xbff5ee54, 0xc08b7c36, 0xc0c3d775,
                    0x3ff5ee54, 0x40f483ca, 0xbfa8f76d, 0x3ff5ee54, 0xbe22b9e3, 0x40bc288b,
                    0x3ff5ee54, 0xbf800000, 0x00000000, 0x80000000, 0x4001ecf5, 0x4001ecf5,
                    0xbdf5dd3e, 0x40be5ff5, 0x4001ecf5, 0x40785116, 0x3f6be336, 0x4001ecf5,
                    0xc083d775, 0x3f6be336,
                ],
                &[0x000000890d2a4410, 0x000000890d2a4411],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x80000000, 0x3f800000, 0xbff5ee54, 0x40020213, 0xc0a3d775,
                            0x3ff5ee54, 0x40020213, 0x409c288b, 0x3ff5ee54, 0xc0befef6, 0xbdf5dd3e,
                            0x3ff5ee54, 0xbf800000, 0x00000000, 0x80000000, 0x4001ecf5, 0x4001ecf5,
                            0xbdf5dd3e, 0x40be5ff5, 0x4001ecf5, 0x40785116, 0x3f6be336, 0x4001ecf5,
                            0xc083d775, 0x3f6be336, 0x00000000, 0x00000000, 0x3f800000, 0xbff4a9ed,
                            0xc08b7c36, 0xc0c3d775, 0x3ff4a9ed, 0x40f483ca, 0xbfa8f76d, 0x3ff4a9ed,
                            0xbe22b9e3, 0x40bc288b, 0x3ff4a9ed, 0x00000000, 0x00000000, 0x3f800000,
                            0xbff4a9ed, 0xc056f86b, 0xc0a3d775, 0x3ff4a9ed, 0x40d483ca, 0xbf8f5dd4,
                            0x3ff4a9ed, 0x3e107950, 0x409c288b, 0x3ff4a9ed,
                        ],
                        &[
                            0x000000773eaf748c,
                            0x000000773eaf748d,
                            0x000000773eaf748e,
                            0x000000773eaf748f,
                        ],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0xbff5c418, 0xc08b7c36, 0xc0c3d775,
                            0x3ff5c418, 0x40f483ca, 0xbfa8f76d, 0x3ff5c418, 0xbe22b9e3, 0x40bc288b,
                            0x3ff5c418,
                        ],
                        &[0x0000004a073cea1e],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[(
                [
                    0x3fa047b0, 0xbf024a9b, 0x3ff5f19b, 0x4001eb52, 0x3e89a698, 0x407cbfea,
                ],
                [
                    0x3f8b7ba8, 0xbf2be2ac, 0x3fb5c418, 0x401e99e6, 0x3f1158ea, 0x40a6b2f5,
                ],
                0x00108111,
            )],
            movement_after: (
                &[
                    0x00000000, 0x80000000, 0x3f800000, 0xbff5ee54, 0x40020213, 0xc0a3d775,
                    0x3ff5ee54, 0x40020213, 0x409c288b, 0x3ff5ee54, 0xc0befef6, 0xbdf5dd3e,
                    0x3ff5ee54, 0xbf800000, 0x00000000, 0x80000000, 0x4001ecf5, 0x4001ecf5,
                    0xbdf5dd3e, 0x40be5ff5, 0x4001ecf5, 0x40785116, 0x3f6be336, 0x4001ecf5,
                    0xc083d775, 0x3f6be336, 0x00000000, 0x00000000, 0x3f800000, 0xbff4a9ed,
                    0xc08b7c36, 0xc0c3d775, 0x3ff4a9ed, 0x40f483ca, 0xbfa8f76d, 0x3ff4a9ed,
                    0xbe22b9e3, 0x40bc288b, 0x3ff4a9ed, 0x00000000, 0x00000000, 0x3f800000,
                    0xbff4a9ed, 0xc056f86b, 0xc0a3d775, 0x3ff4a9ed, 0x40d483ca, 0xbf8f5dd4,
                    0x3ff4a9ed, 0x3e107950, 0x409c288b, 0x3ff4a9ed,
                ],
                &[
                    0x000000773eaf748c,
                    0x000000773eaf748d,
                    0x000000773eaf748e,
                    0x000000773eaf748f,
                ],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0x3f8b7ba8, 0xbf2be2ac, 0x3fb5c418, 0x401e99e6, 0x3f1158ea, 0x40a6b2f5,
            ],
        },
        GatherPin {
            block: [
                0xc49aec6a, 0xc4f36cca, 0x43683645, 0x10000000, 0x00004000, 0x00000000, 0x3eaaaaab,
                0x3fc00000, 0x3f800000, 0x000005dc, 0x436b3645, 0xc0a00000,
            ],
            unit: [true, false, true],
            args: &[0x40e00000, 0x00000010, 0x3f800000, 0x00000000, 0x00000000],
            cached: [
                0xc49b9715, 0xc4f41775, 0x43633645, 0xc49a41bf, 0xc4f2c21f, 0x436eb645,
            ],
            movement: (
                &[
                    0x00000000, 0x00000000, 0x3f248dbc, 0xc3683611, 0xc49b8c6a, 0xc4f40cca,
                    0x43683611, 0xc49a4c6a, 0xc4f38cca, 0x43683611, 0xc49b1c6a, 0xc4f2ccca,
                    0x43683611, 0x00000000, 0x00000000, 0x3f800000, 0xc368363e, 0xc49bac6a,
                    0xc4f42cca, 0x4368363e, 0xc49a2c6a, 0xc4f39330, 0x4368363e, 0xc49b2604,
                    0xc4f2acca, 0x4368363e,
                ],
                &[0x0000001cf837a6a3, 0x0000001cf837a6a4],
            ),
            liquid: (
                &[
                    0x00000000, 0x00000000, 0x7fc00000, 0xc368363e, 0xc49bac6a, 0xc4f42cca,
                    0x4368363e, 0xc49a2c6a, 0xc4f39330, 0x4368363e, 0xc49b2604, 0xc4f2acca,
                    0x4368363e, 0xbf800000, 0x00000000, 0x80000000, 0xc49ae1bf, 0xc49ae1bf,
                    0xc4f36cca, 0x436bb645, 0xc49ae1bf, 0xc4f2ecca, 0x43673645, 0xc49ae1bf,
                    0xc4f3ecca, 0x43673645,
                ],
                &[0x000000a91e3e49f0, 0x000000a91e3e49f1],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0xc3673645, 0xc49bac6a, 0xc4f42cca,
                            0x43673645, 0xc49a2c6a, 0xc4f39330, 0x43673645, 0xc49b2604, 0xc4f2acca,
                            0x43673645, 0x00000000, 0x00000000, 0x3f800000, 0xc3673644, 0xc49b8c6a,
                            0xc4f40cca, 0x43673644, 0xc49a4c6a, 0xc4f38cca, 0x43673644, 0xc49b1c6a,
                            0xc4f2ccca, 0x43673644, 0xbf800000, 0x00000000, 0x80000000, 0xc49ae1ba,
                            0xc49ae1ba, 0xc4f36cca, 0x436bb645, 0xc49ae1ba, 0xc4f2ecca, 0x43673645,
                            0xc49ae1ba, 0xc4f3ecca, 0x43673645,
                        ],
                        &[0x000000d97aee0090, 0x000000d97aee0091, 0x000000d97aee0092],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0xbf800000, 0x00000000, 0x80000000, 0xc49ae1ba, 0xc49ae1ba, 0xc4f36cca,
                            0x436bb645, 0xc49ae1ba, 0xc4f2ecca, 0x43673645, 0xc49ae1ba, 0xc4f3ecca,
                            0x43673645,
                        ],
                        &[0x000000b2e050d8de],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[(
                [
                    0xc49af715, 0xc4f37775, 0x43683645, 0xc49ae1bf, 0xc4f3621f, 0x4369b645,
                ],
                [
                    0xc49afb8b, 0xc4f3ebeb, 0x435ede4b, 0xc499db91, 0xc4f2eda9, 0x4370b6a0,
                ],
                0x00118111,
            )],
            movement_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc3673645, 0xc49bac6a, 0xc4f42cca,
                    0x43673645, 0xc49a2c6a, 0xc4f39330, 0x43673645, 0xc49b2604, 0xc4f2acca,
                    0x43673645, 0x00000000, 0x00000000, 0x3f800000, 0xc3673644, 0xc49b8c6a,
                    0xc4f40cca, 0x43673644, 0xc49a4c6a, 0xc4f38cca, 0x43673644, 0xc49b1c6a,
                    0xc4f2ccca, 0x43673644, 0xbf800000, 0x00000000, 0x80000000, 0xc49ae1ba,
                    0xc49ae1ba, 0xc4f36cca, 0x436bb645, 0xc49ae1ba, 0xc4f2ecca, 0x43673645,
                    0xc49ae1ba, 0xc4f3ecca, 0x43673645,
                ],
                &[0x000000d97aee0090, 0x000000d97aee0091, 0x000000d97aee0092],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0xc49afb8b, 0xc4f3ebeb, 0x435ede4b, 0xc499db91, 0xc4f2eda9, 0x4370b6a0,
            ],
        },
        GatherPin {
            block: [
                0xc529b973, 0xc5129b76, 0x42d6d3b6, 0x00001001, 0x00004000, 0xbf4ccccd, 0x3f169883,
                0x3ff3a551, 0x3f000000, 0x0000012c, 0x42dcd3b6, 0xc0a00000,
            ],
            unit: [true, false, true],
            args: &[0x00000000, 0x00000010, 0xbf36b039, 0xbe93efd0, 0x3f235ea0],
            cached: [
                0xc526d2dd, 0xc50fb4e0, 0x431a69db, 0xc5266009, 0xc50f420c, 0x43225126,
            ],
            movement: (
                &[
                    0xbf800000, 0x00000000, 0x80000000, 0xc529afe1, 0xc529afe1, 0xc5129b76,
                    0x42dea24b, 0xc529afe1, 0xc5125b76, 0x42d4d3b6, 0xc529afe1, 0xc512db76,
                    0x42d4d3b6,
                ],
                &[0x000000c5910f7f47],
            ),
            liquid: (
                &[
                    0x00000000, 0x00000000, 0x3f248dbb, 0xc2d6d3b6, 0xc52a1973, 0xc512fb76,
                    0x42d6d3b6, 0xc5295973, 0xc512aea9, 0x42d6d3b6, 0xc529d640, 0xc5123b76,
                    0x42d6d3b6, 0xbf800000, 0x00000000, 0x80000000, 0xc529b009, 0xc529b009,
                    0xc5129b76, 0x42dea24b, 0xc529b009, 0xc5125b76, 0x42d4d3b6, 0xc529b009,
                    0xc512db76, 0x42d4d3b6,
                ],
                &[0x000000bda48d3964, 0x000000bda48d3965],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x80000000, 0xc2d6ce97, 0xc52a1973, 0xc512fb76,
                            0x42d6ce97, 0xc5295973, 0xc512aea9, 0x42d6ce97, 0xc529d640, 0xc5123b76,
                            0x42d6ce97, 0xbf800000, 0x00000000, 0x3f248dbb, 0xc529afe1, 0xc529afe1,
                            0xc5129b76, 0x42dea24b, 0xc529afe1, 0xc5125b76, 0x42d4d3b6, 0xc529afe1,
                            0xc512db76, 0x42d4d3b6, 0x00000000, 0x00000000, 0x3f800000, 0xc2d4d300,
                            0xc52a0973, 0xc512eb76, 0x42d4d300, 0xc5296973, 0xc512ab76, 0x42d4d300,
                            0xc529d173, 0xc5124b76, 0x42d4d300, 0x00000000, 0x00000000, 0x3f800000,
                            0xc2d4d3b6, 0xc52a1973, 0xc512fb76, 0x42d4d3b6, 0xc5295973, 0xc512aea9,
                            0x42d4d3b6, 0xc529d640, 0xc5123b76, 0x42d4d3b6,
                        ],
                        &[
                            0x000000596c682122,
                            0x000000596c682123,
                            0x000000596c682124,
                            0x000000596c682125,
                        ],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0xc2d6d3b6, 0xc52a1973, 0xc512fb76,
                            0x42d6d3b6, 0xc5295973, 0xc512aea9, 0x42d6d3b6, 0xc529d640, 0xc5123b76,
                            0x42d6d3b6,
                        ],
                        &[0x000000ea1fc63e0b],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[(
                [
                    0xc529c2dd, 0xc512a4e0, 0x42d6d3b6, 0xc529b009, 0xc512920c, 0x42daa24b,
                ],
                [
                    0xc529c2e3, 0xc512a4e6, 0x42d6d300, 0xc529b003, 0xc5129206, 0x42e1ded3,
                ],
                0x00108111,
            )],
            movement_after: (
                &[
                    0x00000000, 0x00000000, 0x80000000, 0xc2d6ce97, 0xc52a1973, 0xc512fb76,
                    0x42d6ce97, 0xc5295973, 0xc512aea9, 0x42d6ce97, 0xc529d640, 0xc5123b76,
                    0x42d6ce97, 0xbf800000, 0x00000000, 0x3f248dbb, 0xc529afe1, 0xc529afe1,
                    0xc5129b76, 0x42dea24b, 0xc529afe1, 0xc5125b76, 0x42d4d3b6, 0xc529afe1,
                    0xc512db76, 0x42d4d3b6, 0x00000000, 0x00000000, 0x3f800000, 0xc2d4d300,
                    0xc52a0973, 0xc512eb76, 0x42d4d300, 0xc5296973, 0xc512ab76, 0x42d4d300,
                    0xc529d173, 0xc5124b76, 0x42d4d300, 0x00000000, 0x00000000, 0x3f800000,
                    0xc2d4d3b6, 0xc52a1973, 0xc512fb76, 0x42d4d3b6, 0xc5295973, 0xc512aea9,
                    0x42d4d3b6, 0xc529d640, 0xc5123b76, 0x42d4d3b6,
                ],
                &[
                    0x000000596c682122,
                    0x000000596c682123,
                    0x000000596c682124,
                    0x000000596c682125,
                ],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0xc529c2e3, 0xc512a4e6, 0x42d6d300, 0xc529b003, 0xc5129206, 0x42e1ded3,
            ],
        },
        GatherPin {
            block: [
                0x453a9eff, 0x4539e266, 0x4398108e, 0x02200000, 0x00004000, 0x00000000, 0x3f000000,
                0x402c0000, 0x3f800000, 0x00000000, 0x4398108e, 0x40e00000,
            ],
            unit: [false, false, false],
            args: &[0x40e00000, 0x00000010, 0xbf3f903b, 0xbf2108ac, 0x3e57afd9],
            cached: [
                0x453a93cc, 0x4539d733, 0x4397f6f4, 0x453aaa32, 0x4539ed99, 0x43998228,
            ],
            movement: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc398108b, 0x453a3eff, 0x45398266,
                    0x4398108b, 0x453afeff, 0x4539cf33, 0x4398108b, 0x453a8232, 0x453a4266,
                    0x4398108b,
                ],
                &[0x00000039dc50dd5a],
            ),
            liquid: (&[], &[]),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0xbec361c1, 0x3f3d481f, 0x3f0e00d2, 0xc4997b95, 0x453a3eff, 0x45398266,
                            0x43999ea2, 0x453afeff, 0x4539cf33, 0x439a8c5b, 0x453a8232, 0x453a4266,
                            0x43931113, 0x00000000, 0x00000000, 0x3f800000, 0xc3981060, 0x453a3eff,
                            0x45398266, 0x43981060, 0x453afeff, 0x4539cf33, 0x43981060, 0x453a8232,
                            0x453a4266, 0x43981060, 0x00000000, 0x00000000, 0x3f800000, 0xc3981060,
                            0x453a4eff, 0x45399266, 0x43981060, 0x453aeeff, 0x4539d266, 0x43981060,
                            0x453a86ff, 0x453a3266, 0x43981060,
                        ],
                        &[0x000000b4c57affac, 0x000000b4c57affad, 0x000000b4c57affae],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0xbf800000, 0x00000000, 0x80000000, 0x453aa705, 0x453aa705, 0x4539e266,
                            0x439a688e, 0x453aa705, 0x453a2266, 0x4397908e, 0x453aa705, 0x4539a266,
                            0x4397908e,
                        ],
                        &[0x000000963697dc7a],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[
                (
                    [
                        0x453a96ff, 0x4539da66, 0x4398108e, 0x453aa6ff, 0x4539ea66, 0x4399688e,
                    ],
                    [
                        0x453a31c1, 0x45397bd6, 0x4396aebd, 0x453ab86e, 0x453a0282, 0x439b8719,
                    ],
                    0x00102311,
                ),
                (
                    [
                        0x453a96ff, 0x4539da66, 0x4398108e, 0x453aa6ff, 0x4539ea66, 0x4399688e,
                    ],
                    [
                        0x453a31c1, 0x45397bd6, 0x4396aebd, 0x453ab86e, 0x453a0282, 0x439b8719,
                    ],
                    0x00020000,
                ),
            ],
            movement_after: (
                &[
                    0xbec361c1, 0x3f3d481f, 0x3f0e00d2, 0xc4997b95, 0x453a3eff, 0x45398266,
                    0x43999ea2, 0x453afeff, 0x4539cf33, 0x439a8c5b, 0x453a8232, 0x453a4266,
                    0x43931113, 0x00000000, 0x00000000, 0x3f800000, 0xc3981060, 0x453a3eff,
                    0x45398266, 0x43981060, 0x453afeff, 0x4539cf33, 0x43981060, 0x453a8232,
                    0x453a4266, 0x43981060, 0x00000000, 0x00000000, 0x3f800000, 0xc3981060,
                    0x453a4eff, 0x45399266, 0x43981060, 0x453aeeff, 0x4539d266, 0x43981060,
                    0x453a86ff, 0x453a3266, 0x43981060,
                ],
                &[0x000000b4c57affac, 0x000000b4c57affad, 0x000000b4c57affae],
            ),
            liquid_after: (
                &[
                    0x3f800000, 0x80000000, 0x00000000, 0xc53aa705, 0x453aa705, 0x4539e266,
                    0x439a688e, 0x453aa705, 0x453a2266, 0x4397908e, 0x453aa705, 0x4539a266,
                    0x4397908e,
                ],
                &[0x000000963697dc7a],
            ),
            cached_after: [
                0x453a31c1, 0x45397bd6, 0x4396aebd, 0x453ab86e, 0x453a0282, 0x439b8719,
            ],
        },
        GatherPin {
            block: [
                0x45097277, 0xc4ede114, 0xc2d709a1, 0x00001001, 0x00000000, 0xbf4ccccd, 0x3ec71de7,
                0x3fc00000, 0x3f000000, 0x0000012c, 0xc29b09a1, 0x41a00000,
            ],
            unit: [true, false, true],
            args: &[0x40e00000, 0x000003e8, 0x3f800000, 0x00000000, 0xbf800000],
            cached: [
                0x45091c3e, 0xc4ee8d86, 0xc2e109a1, 0x4509c8b0, 0xc4ed34a2, 0xc2ca09a1,
            ],
            movement: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x42d7a33b, 0x45091277, 0xc4eea114,
                    0xc2d7a33b, 0x4509d277, 0xc4ee077a, 0xc2d7a33b, 0x450955aa, 0xc4ed2114,
                    0xc2d7a33b,
                ],
                &[0x00000061d10091ae],
            ),
            liquid: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x42d70ec0, 0x45091277, 0xc4eea114,
                    0xc2d70ec0, 0x4509d277, 0xc4ee077a, 0xc2d70ec0, 0x450955aa, 0xc4ed2114,
                    0xc2d70ec0, 0xbf800000, 0x00000000, 0x80000000, 0x450978d9, 0x450978d9,
                    0xc4ede114, 0xc2d009a1, 0x450978d9, 0xc4ed6114, 0xc2d909a1, 0x450978d9,
                    0xc4ee6114, 0xc2d909a1,
                ],
                &[0x000000848cb96633, 0x000000848cb96634],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x80000000, 0x3f800000, 0x42d709ae, 0x450978aa, 0xc4ee8114,
                            0xc2d709ae, 0x450978aa, 0xc4ed4114, 0xc2d709ae, 0x4508f8aa, 0xc4ede114,
                            0xc2d709ae,
                        ],
                        &[0x000000413b96370b],
                        true,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0x42d70a57, 0x45091277, 0xc4eea114,
                            0xc2d70a57, 0x4509d277, 0xc4ee077a, 0xc2d70a57, 0x450955aa, 0xc4ed2114,
                            0xc2d70a57, 0x00000000, 0x00000000, 0x3f248dba, 0x42d70ab2, 0x45092277,
                            0xc4ee8114, 0xc2d70ab2, 0x4509c277, 0xc4ee0114, 0xc2d70ab2, 0x45095a77,
                            0xc4ed4114, 0xc2d70ab2,
                        ],
                        &[0x0000002548295788, 0x0000002548295789],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[(
                [
                    0x45096c3e, 0xc4eded86, 0xc2d709a1, 0x450978b0, 0xc4edd4a2, 0xc2d409a1,
                ],
                [
                    0x4507fdc2, 0xc4f0ca7d, 0xc2fda472, 0x450b572c, 0xc4eaf7ab, 0xc2d408eb,
                ],
                0x00108111,
            )],
            movement_after: (
                &[
                    0x00000000, 0x80000000, 0x3f800000, 0x42d709ae, 0x450978aa, 0xc4ee8114,
                    0xc2d709ae, 0x450978aa, 0xc4ed4114, 0xc2d709ae, 0x4508f8aa, 0xc4ede114,
                    0xc2d709ae,
                ],
                &[0x000000413b96370b],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0x4507fdc2, 0xc4f0ca7d, 0xc2fda472, 0x450b572c, 0xc4eaf7ab, 0xc2d408eb,
            ],
        },
        GatherPin {
            block: [
                0x4537c504, 0xc53b52cb, 0x439f4cd9, 0x00001000, 0x00000000, 0x00000000, 0x3eaaaaab,
                0x402c0000, 0x3f800000, 0x000005dc, 0x439f4cd9, 0x41a00000,
            ],
            unit: [false, false, false],
            args: &[0x40000000, 0x00000064, 0xbf49bc69, 0x3f080e65, 0x3e9f16b1],
            cached: [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            movement: (&[], &[]),
            liquid: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc39f4cab, 0x45376504, 0xc53bb2cb,
                    0x439f4cab, 0x45382504, 0xc53b65fe, 0x439f4cab, 0x4537a837, 0xc53af2cb,
                    0x439f4cab, 0xbf800000, 0x00000000, 0x80000000, 0x4537ca5f, 0x4537ca5f,
                    0xc53b52cb, 0x43a1a4d9, 0x4537ca5f, 0xc53b12cb, 0x439eccd9, 0x4537ca5f,
                    0xc53b92cb, 0x439eccd9,
                ],
                &[0x00000087cbdc2634, 0x00000087cbdc2635],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0xc39f4cab, 0x45376504, 0xc53bb2cb,
                            0x439f4cab, 0x45382504, 0xc53b65fe, 0x439f4cab, 0x4537a837, 0xc53af2cb,
                            0x439f4cab, 0xbf800000, 0x00000000, 0xbf800000, 0x4537ca5f, 0x4537ca5f,
                            0xc53b52cb, 0x43a1a4d9, 0x4537ca5f, 0xc53b12cb, 0x439eccd9, 0x4537ca5f,
                            0xc53b92cb, 0x439eccd9, 0x00000000, 0x00000000, 0x3f248dbb, 0xc39f4cd9,
                            0x45376504, 0xc53bb2cb, 0x439f4cd9, 0x45382504, 0xc53b65fe, 0x439f4cd9,
                            0x4537a837, 0xc53af2cb, 0x439f4cd9, 0x00000000, 0x00000000, 0x3f800000,
                            0xc39f4cd6, 0x45376504, 0xc53bb2cb, 0x439f4cd6, 0x45382504, 0xc53b65fe,
                            0x439f4cd6, 0x4537a837, 0xc53af2cb, 0x439f4cd6, 0x00000000, 0x00000000,
                            0x3f248dba, 0xc39f4ca8, 0x45377504, 0xc53ba2cb, 0x439f4ca8, 0x45381504,
                            0xc53b62cb, 0x439f4ca8, 0x4537ad04, 0xc53b02cb, 0x439f4ca8,
                        ],
                        &[
                            0x0000002678b4129d,
                            0x0000002678b4129e,
                            0x0000002678b4129f,
                            0x0000002678b412a0,
                            0x0000002678b412a1,
                        ],
                        false,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x00000000, 0xc39f4b91, 0x45376504, 0xc53bb2cb,
                            0x439f4b91, 0x45382504, 0xc53b65fe, 0x439f4b91, 0x4537a837, 0xc53af2cb,
                            0x439f4b91, 0xbf800000, 0x00000000, 0x80000000, 0x4537ca82, 0x4537ca82,
                            0xc53b52cb, 0x43a1a4d9, 0x4537ca82, 0xc53b12cb, 0x439eccd9, 0x4537ca82,
                            0xc53b92cb, 0x439eccd9,
                        ],
                        &[0x00000006f71c31e9, 0x00000006f71c31ea],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: false,
            calls: &[(
                [
                    0x4537bfaf, 0xc53b5820, 0x439f4cd9, 0x4537ca59, 0xc53b4d76, 0x43a0a4d9,
                ],
                [
                    0x45337dd6, 0xc53f80c1, 0x4383438f, 0x453bf2fa, 0xc53713d3, 0x43a0a507,
                ],
                0x00102111,
            )],
            movement_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc39f4cab, 0x45376504, 0xc53bb2cb,
                    0x439f4cab, 0x45382504, 0xc53b65fe, 0x439f4cab, 0x4537a837, 0xc53af2cb,
                    0x439f4cab, 0xbf800000, 0x00000000, 0xbf800000, 0x4537ca5f, 0x4537ca5f,
                    0xc53b52cb, 0x43a1a4d9, 0x4537ca5f, 0xc53b12cb, 0x439eccd9, 0x4537ca5f,
                    0xc53b92cb, 0x439eccd9, 0x00000000, 0x00000000, 0x3f248dbb, 0xc39f4cd9,
                    0x45376504, 0xc53bb2cb, 0x439f4cd9, 0x45382504, 0xc53b65fe, 0x439f4cd9,
                    0x4537a837, 0xc53af2cb, 0x439f4cd9, 0x00000000, 0x00000000, 0x3f800000,
                    0xc39f4cd6, 0x45376504, 0xc53bb2cb, 0x439f4cd6, 0x45382504, 0xc53b65fe,
                    0x439f4cd6, 0x4537a837, 0xc53af2cb, 0x439f4cd6, 0x00000000, 0x00000000,
                    0x3f248dba, 0xc39f4ca8, 0x45377504, 0xc53ba2cb, 0x439f4ca8, 0x45381504,
                    0xc53b62cb, 0x439f4ca8, 0x4537ad04, 0xc53b02cb, 0x439f4ca8,
                ],
                &[
                    0x0000002678b4129d,
                    0x0000002678b4129e,
                    0x0000002678b4129f,
                    0x0000002678b412a0,
                    0x0000002678b412a1,
                ],
            ),
            liquid_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc39f4cab, 0x45376504, 0xc53bb2cb,
                    0x439f4cab, 0x45382504, 0xc53b65fe, 0x439f4cab, 0x4537a837, 0xc53af2cb,
                    0x439f4cab, 0xbf800000, 0x00000000, 0x80000000, 0x4537ca5f, 0x4537ca5f,
                    0xc53b52cb, 0x43a1a4d9, 0x4537ca5f, 0xc53b12cb, 0x439eccd9, 0x4537ca5f,
                    0xc53b92cb, 0x439eccd9,
                ],
                &[0x00000087cbdc2634, 0x00000087cbdc2635],
            ),
            cached_after: [
                0x45337dd6, 0xc53f80c1, 0x4383438f, 0x453bf2fa, 0xc53713d3, 0x43a0a507,
            ],
        },
        GatherPin {
            block: [
                0xc39db9b2, 0xc4e7fc98, 0x436f22f4, 0x00001000, 0x00004000, 0xbf4ccccd, 0x3ea489fa,
                0x3f9c3369, 0x3f000000, 0x000005dc, 0x437222f4, 0x40e00000,
            ],
            unit: [false, false, false],
            args: &[0x3f800000, 0x00000000, 0xbf671d58, 0x3e8d0f0b, 0xbea9165e],
            cached: [
                0xc39dfc6e, 0xc4e80d47, 0x436eefc1, 0xc39d76f6, 0xc4e7ebe9, 0x43708e8e,
            ],
            movement: (
                &[
                    0xbf13751d, 0x3ed1feaa, 0x3f3504d6, 0x43cd4f4d, 0xc3a0b9b2, 0xc4e8bc98,
                    0x436d680b, 0xc39ab9b2, 0xc4e822fe, 0x437465bb, 0xc39ea018, 0xc4e73c98,
                    0x4369de08,
                ],
                &[0x000000000b54a183],
            ),
            liquid: (&[], &[]),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0xc36f22ed, 0xc3a0b9b2, 0xc4e8bc98,
                            0x436f22ed, 0xc39ab9b2, 0xc4e822fe, 0x436f22ed, 0xc39ea018, 0xc4e73c98,
                            0x436f22ed, 0x3f29b004, 0x3e7c296d, 0x3f248dbb, 0x43f89f31, 0xc3a0b9b2,
                            0xc4e8bc98, 0x43768745, 0xc39ab9b2, 0xc4e822fe, 0x43699ba4, 0xc39ea018,
                            0xc4e73c98, 0x436e698b,
                        ],
                        &[0x000000558ee879d4, 0x000000558ee879d5],
                        true,
                    ),
                ),
                (0x00020000, (&[], &[], true)),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[(
                [
                    0xc39de2d4, 0xc4e806e1, 0x436f22f4, 0xc39d9090, 0xc4e7f24f, 0x43705b5b,
                ],
                [
                    0xc3afdc64, 0xc4ec6861, 0x43519a37, 0xc38c0a8f, 0xc4e387fe, 0x43705bb6,
                ],
                0x00102111,
            )],
            movement_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc36f22ed, 0xc3a0b9b2, 0xc4e8bc98,
                    0x436f22ed, 0xc39ab9b2, 0xc4e822fe, 0x436f22ed, 0xc39ea018, 0xc4e73c98,
                    0x436f22ed, 0x3f29b004, 0x3e7c296d, 0x3f248dbb, 0x43f89f31, 0xc3a0b9b2,
                    0xc4e8bc98, 0x43768745, 0xc39ab9b2, 0xc4e822fe, 0x43699ba4, 0xc39ea018,
                    0xc4e73c98, 0x436e698b,
                ],
                &[0x000000558ee879d4, 0x000000558ee879d5],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0xc3afdc64, 0xc4ec6861, 0x43519a37, 0xc38c0a8f, 0xc4e387fe, 0x43705bb6,
            ],
        },
        GatherPin {
            block: [
                0x45097277, 0xc4ede114, 0xc2d709a1, 0x10000000, 0x00004000, 0xbf4ccccd, 0x3ec71de7,
                0x3fc00000, 0x3f800000, 0x0000012c, 0xc2d109a1, 0xc0a00000,
            ],
            unit: [false, false, false],
            args: &[0x00000000, 0x00000064, 0xbf4e38bf, 0xbf0fe754, 0x3e3fd948],
            cached: [
                0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
            ],
            movement: (&[], &[]),
            liquid: (
                &[
                    0xbf800000, 0x00000000, 0x80000000, 0x450978b0, 0x450978b0, 0xc4ede114,
                    0xc2d009a1, 0x450978b0, 0xc4ed6114, 0xc2d909a1, 0x450978b0, 0xc4ee6114,
                    0xc2d909a1,
                ],
                &[0x00000082793f0e75],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0x3ef7b082, 0x3f040645, 0x3f248dba, 0xc0c4a753, 0x45091277, 0xc4eea114,
                            0xc2c6da80, 0x4509d277, 0xc4ee077a, 0xc2de465f, 0x450955aa, 0xc4ed2114,
                            0xc2de1abe, 0x00000000, 0x00000000, 0x3f800000, 0x42d70a57, 0x45091277,
                            0xc4eea114, 0xc2d70a57, 0x4509d277, 0xc4ee077a, 0xc2d70a57, 0x450955aa,
                            0xc4ed2114, 0xc2d70a57, 0xbf800000, 0x00000000, 0x80000000, 0x450978b6,
                            0x450978b6, 0xc4ede114, 0xc2d009a1, 0x450978b6, 0xc4ed6114, 0xc2d909a1,
                            0x450978b6, 0xc4ee6114, 0xc2d909a1,
                        ],
                        &[0x0000002c6e9698c2, 0x0000002c6e9698c3, 0x0000002c6e9698c4],
                        false,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x80000000, 0x42d70a57, 0x45091277, 0xc4eea114,
                            0xc2d70a57, 0x4509d277, 0xc4ee077a, 0xc2d70a57, 0x450955aa, 0xc4ed2114,
                            0xc2d70a57,
                        ],
                        &[0x000000c44cf79b9c],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: false,
            calls: &[(
                [
                    0x45096c3e, 0xc4eded86, 0xc2d709a1, 0x450978b0, 0xc4edd4a2, 0xc2d409a1,
                ],
                [
                    0x45094d80, 0xc4ee1871, 0xc2db0a57, 0x45097b4a, 0xc4edcf70, 0xc2cb2448,
                ],
                0x00102111,
            )],
            movement_after: (
                &[
                    0x3ef7b082, 0x3f040645, 0x3f248dba, 0xc0c4a753, 0x45091277, 0xc4eea114,
                    0xc2c6da80, 0x4509d277, 0xc4ee077a, 0xc2de465f, 0x450955aa, 0xc4ed2114,
                    0xc2de1abe, 0x00000000, 0x00000000, 0x3f800000, 0x42d70a57, 0x45091277,
                    0xc4eea114, 0xc2d70a57, 0x4509d277, 0xc4ee077a, 0xc2d70a57, 0x450955aa,
                    0xc4ed2114, 0xc2d70a57, 0xbf800000, 0x00000000, 0x80000000, 0x450978b6,
                    0x450978b6, 0xc4ede114, 0xc2d009a1, 0x450978b6, 0xc4ed6114, 0xc2d909a1,
                    0x450978b6, 0xc4ee6114, 0xc2d909a1,
                ],
                &[0x0000002c6e9698c2, 0x0000002c6e9698c3, 0x0000002c6e9698c4],
            ),
            liquid_after: (
                &[
                    0xbf800000, 0x00000000, 0x80000000, 0x450978b0, 0x450978b0, 0xc4ede114,
                    0xc2d009a1, 0x450978b0, 0xc4ed6114, 0xc2d909a1, 0x450978b0, 0xc4ee6114,
                    0xc2d909a1,
                ],
                &[0x00000082793f0e75],
            ),
            cached_after: [
                0x45094d80, 0xc4ee1871, 0xc2db0a57, 0x45097b4a, 0xc4edcf70, 0xc2cb2448,
            ],
        },
        GatherPin {
            block: [
                0xc5252b18, 0xc4e85803, 0xc25b5636, 0x02000000, 0x00000000, 0x00000000, 0x3ec71de7,
                0x3f2a5b36, 0x3f800000, 0x000005dc, 0xc1c6ac6c, 0xc0a00000,
            ],
            unit: [true, false, true],
            args: &[0x3e800000, 0x00000000, 0xbf50e239, 0xbda98c55, 0x3f12792d],
            cached: [
                0xc5224151, 0xc4e28475, 0xc0fab1b0, 0xc521d4df, 0xc4e1ab91, 0xbf959920,
            ],
            movement: (&[], &[]),
            liquid: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x425c8969, 0xc5258b18, 0xc4e91803,
                    0xc25c8969, 0xc524cb18, 0xc4e87e69, 0xc25c8969, 0xc52547e5, 0xc4e79803,
                    0xc25c8969, 0xbf800000, 0x00000000, 0x80000000, 0xc5252012, 0xc5252012,
                    0xc4e85803, 0xc250acc9, 0xc5252012, 0xc4e7d803, 0xc25f5636, 0xc5252012,
                    0xc4e8d803, 0xc25f5636,
                ],
                &[0x00000025097ec4a2, 0x00000025097ec4a3],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0xbf800000, 0x00000000, 0xbf800000, 0xc52524df, 0xc52524df, 0xc4e85803,
                            0xc250acc9, 0xc52524df, 0xc4e7d803, 0xc25f5636, 0xc52524df, 0xc4e8d803,
                            0xc25f5636,
                        ],
                        &[0x000000ff2e26dfa9],
                        false,
                    ),
                ),
                (
                    0x00020000,
                    (
                        &[
                            0x00000000, 0x00000000, 0x3f800000, 0x425c8969, 0xc5258b18, 0xc4e91803,
                            0xc25c8969, 0xc524cb18, 0xc4e87e69, 0xc25c8969, 0xc52547e5, 0xc4e79803,
                            0xc25c8969,
                        ],
                        &[0x000000438b26c14a],
                        true,
                    ),
                ),
            ],
            default: (&[], &[], true),
            ok: false,
            calls: &[(
                [
                    0xc5253151, 0xc4e86475, 0xc25b5636, 0xc52524df, 0xc4e84b91, 0xc258acc9,
                ],
                [
                    0xc525378d, 0xc4e86dfc, 0xc25b8e65, 0xc52521e7, 0xc4e842b4, 0xc257e220,
                ],
                0x00128311,
            )],
            movement_after: (
                &[
                    0xbf800000, 0x00000000, 0xbf800000, 0xc52524df, 0xc52524df, 0xc4e85803,
                    0xc250acc9, 0xc52524df, 0xc4e7d803, 0xc25f5636, 0xc52524df, 0xc4e8d803,
                    0xc25f5636,
                ],
                &[0x000000ff2e26dfa9],
            ),
            liquid_after: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x425c8969, 0xc5258b18, 0xc4e91803,
                    0xc25c8969, 0xc524cb18, 0xc4e87e69, 0xc25c8969, 0xc52547e5, 0xc4e79803,
                    0xc25c8969, 0xbf800000, 0x00000000, 0x80000000, 0xc5252012, 0xc5252012,
                    0xc4e85803, 0xc250acc9, 0xc5252012, 0xc4e7d803, 0xc25f5636, 0xc5252012,
                    0xc4e8d803, 0xc25f5636,
                ],
                &[0x00000025097ec4a2, 0x00000025097ec4a3],
            ),
            cached_after: [
                0xc525378d, 0xc4e86dfc, 0xc25b8e65, 0xc52521e7, 0xc4e842b4, 0xc257e220,
            ],
        },
        GatherPin {
            block: [
                0xc4d8f7a3, 0xc41e968a, 0x439c5025, 0x02000000, 0x00000000, 0x00000000, 0x3ec71de7,
                0x4001c71c, 0x3f800000, 0x0000012c, 0x43ab5025, 0x40e00000,
            ],
            unit: [true, false, true],
            args: &[0x3f800000, 0x00000064, 0x00000000, 0x00000000, 0xbf800000],
            cached: [
                0xc4d90a7b, 0xc41ebc3b, 0x439c368b, 0xc4d8e4cb, 0xc41e70d9, 0x439d6d4d,
            ],
            movement: (
                &[
                    0x00000000, 0x80000000, 0x3f800000, 0xc39c4ff8, 0xc4d8f7a3, 0xc41fd68a,
                    0x439c4ff8, 0xc4d8f7a3, 0xc41d568a, 0x439c4ff8, 0xc4d9f7a3, 0xc41e968a,
                    0x439c4ff8,
                ],
                &[0x0000008e55c28a6d],
            ),
            liquid: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0xc39bd025, 0xc4d9b7a3, 0xc420168a,
                    0x439bd025, 0xc4d837a3, 0xc41ee357, 0x439bd025, 0xc4d9313d, 0xc41d168a,
                    0x439bd025, 0x00000000, 0x00000000, 0x3f800000, 0xc39bcff8, 0xc4d997a3,
                    0xc41fd68a, 0x439bcff8, 0xc4d857a3, 0xc41ed68a, 0x439bcff8, 0xc4d927a3,
                    0xc41d568a, 0x439bcff8,
                ],
                &[0x000000cc23fdfa0d, 0x000000cc23fdfa0e],
            ),
            rules: &[
                (
                    0x00100000,
                    (
                        &[
                            0xbf800000, 0x00000000, 0x80000000, 0xc4d8eb26, 0xc4d8eb26, 0xc41e968a,
                            0x439e53b3, 0xc4d8eb26, 0xc41d968a, 0x439bd025, 0xc4d8eb26, 0xc41f968a,
                            0x439bd025, 0x00000000, 0x00000000, 0x3f800000, 0xc39c4ff7, 0xc4d9b7a3,
                            0xc420168a, 0x439c4ff7, 0xc4d837a3, 0xc41ee357, 0x439c4ff7, 0xc4d9313d,
                            0xc41d168a, 0x439c4ff7,
                        ],
                        &[0x000000028c17744d, 0x000000028c17744e],
                        true,
                    ),
                ),
                (0x00020000, (&[], &[], true)),
            ],
            default: (&[], &[], true),
            ok: true,
            calls: &[(
                [
                    0xc4d90415, 0xc41eaf6e, 0x439c5025, 0xc4d8eb31, 0xc41e7da6, 0x439d53b3,
                ],
                [
                    0xc4d91947, 0xc41ed9d4, 0x439bcff7, 0xc4d8d5ff, 0xc41e5340, 0x439d53e1,
                ],
                0x00128311,
            )],
            movement_after: (
                &[
                    0xbf800000, 0x00000000, 0x80000000, 0xc4d8eb26, 0xc4d8eb26, 0xc41e968a,
                    0x439e53b3, 0xc4d8eb26, 0xc41d968a, 0x439bd025, 0xc4d8eb26, 0xc41f968a,
                    0x439bd025, 0x00000000, 0x00000000, 0x3f800000, 0xc39c4ff7, 0xc4d9b7a3,
                    0xc420168a, 0x439c4ff7, 0xc4d837a3, 0xc41ee357, 0x439c4ff7, 0xc4d9313d,
                    0xc41d168a, 0x439c4ff7,
                ],
                &[0x000000028c17744d, 0x000000028c17744e],
            ),
            liquid_after: (&[], &[]),
            cached_after: [
                0xc4d91947, 0xc41ed9d4, 0x439bcff7, 0xc4d8d5ff, 0xc41e5340, 0x439d53e1,
            ],
        },
    ];
    for pin in cases {
        check_gather(pin, true);
    }
}
