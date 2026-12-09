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
use benilla_movement::ground::settle_floor_normal;
use benilla_movement::lists::{FacetLists, List};
use benilla_movement::math::{Facet, Plane, Vec3};
use benilla_movement::push::{bevel_normal, climb, fall_slide, slide};
use benilla_movement::sweep::{first_contact, sweep_face, trim_to_plane, Polygon};
use benilla_movement::walkable::follows_facet;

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
