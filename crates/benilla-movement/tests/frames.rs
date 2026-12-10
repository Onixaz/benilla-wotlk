//! The 12340 move functions' results over whole moves, bit for bit: the walk over the ground, and
//! the frame's move run frame after frame, each over a scene of facets. The block's words after
//! the move are the answers the client's own code gives. A NaN word matches any NaN; every other
//! word, signed zeros included, matches by its bits.

use benilla_movement::block::MoveBlock;
use benilla_movement::gather::Gather;
use benilla_movement::lists::FacetLists;
use benilla_movement::math::{Bounds, Facet, Plane, Vec2, Vec3};
use benilla_movement::query::Mover;
use benilla_movement::resolve::{Resolve, StepEvents, Unit};
use benilla_movement::world::FacetSource;

fn f(b: u32) -> f32 {
    f32::from_bits(b)
}

fn v3(w: [u32; 3]) -> Vec3 {
    Vec3::new(f(w[0]), f(w[1]), f(w[2]))
}

/// A facet from its 13 words: the plane, then the three vertices.
fn facet(w: &[u32]) -> Facet {
    Facet {
        plane: Plane::new(v3([w[0], w[1], w[2]]), f(w[3])),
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

/// The unit's three answers: locally controlled, the active mover, a ghost.
fn unit(u: [bool; 3]) -> Mover {
    Mover {
        locally_controlled: u[0],
        active_mover: u[1],
        ghost: u[2],
    }
}

fn bounds(w: [u32; 6]) -> Bounds {
    Bounds::new(v3([w[0], w[1], w[2]]), v3([w[3], w[4], w[5]]))
}

/// A facet list as words, and its ids.
type Words = (&'static [u32], &'static [u64]);

fn list(w: Words) -> (Vec<Facet>, Vec<u64>) {
    (w.0.chunks(13).map(facet).collect(), w.1.to_vec())
}

/// A world that serves the same facets to every query, and succeeds.
struct Serves(Words);

impl FacetSource for Serves {
    fn query_facets(
        &mut self,
        _: &Bounds,
        _: &Bounds,
        _: u32,
        facets: &mut Vec<Facet>,
        ids: &mut Vec<u64>,
    ) -> bool {
        let (f, i) = list(self.0);
        facets.extend(f);
        ids.extend(i);
        true
    }
}

/// A unit with no object behind any facet: nothing attaches, and no move waits for a fall.
struct Alone;

impl Unit for Alone {
    fn set_transport(&mut self, _: &mut MoveBlock, _: u64) -> bool {
        false
    }
    fn skip_time(&mut self, _: &MoveBlock, _: u32) {}
    fn fall_reset(&mut self, _: &MoveBlock, _: u32) {}
    fn pending_actions(&mut self, _: &mut MoveBlock) -> bool {
        false
    }
    fn step_events(&mut self, _: &MoveBlock, _: &StepEvents) {}
}

/// The block's words by offset, every field it holds but the spline.
fn block_words(b: &MoveBlock) -> Vec<(u32, u32)> {
    let mut w = vec![
        (0x08, b.transport as u32),
        (0x0c, (b.transport >> 32) as u32),
        (0x10, b.position.x.to_bits()),
        (0x14, b.position.y.to_bits()),
        (0x18, b.position.z.to_bits()),
        (0x20, b.facing.to_bits()),
        (0x24, b.pitch.to_bits()),
        (0x38, b.floor_normal.x.to_bits()),
        (0x3c, b.floor_normal.y.to_bits()),
        (0x40, b.floor_normal.z.to_bits()),
        (0x44, b.flags),
        (0x4c, b.anchor_position.x.to_bits()),
        (0x50, b.anchor_position.y.to_bits()),
        (0x54, b.anchor_position.z.to_bits()),
        (0x58, b.anchor_facing.to_bits()),
        (0x5c, b.anchor_pitch.to_bits()),
        (0x60, b.anchor_elapsed_ms),
        (0x64, b.move_dir.x.to_bits()),
        (0x68, b.move_dir.y.to_bits()),
        (0x6c, b.move_dir.z.to_bits()),
        (0x70, b.move_dir_2d.x.to_bits()),
        (0x74, b.move_dir_2d.y.to_bits()),
        (0x78, b.pitch_cos.to_bits()),
        (0x7c, b.pitch_sin.to_bits()),
        (0x80, b.fall_time_ms),
        (0x84, b.fall_start_z.to_bits()),
        (0x88, b.climb_start_z.to_bits()),
        (0x8c, b.current_speed.to_bits()),
    ];
    let speeds = [
        b.walk_speed,
        b.run_speed,
        b.run_back_speed,
        b.swim_speed,
        b.swim_back_speed,
        b.flight_speed,
        b.flight_back_speed,
    ];
    w.extend((0x90..).step_by(4).zip(speeds.map(f32::to_bits)));
    w.extend([
        (0xb4, b.hover_height.to_bits()),
        (0xb8, b.fall_velocity.to_bits()),
        (0xc8, b.collision_radius.to_bits()),
        (0xcc, b.collision_height.to_bits()),
        (0xd0, b.step_height.to_bits()),
    ]);
    w
}

/// That `after` is `before` with exactly the words `writes` names changed to their values.
fn assert_writes(before: &MoveBlock, after: &MoveBlock, writes: &[(u32, u32)]) {
    let mut want = block_words(before);
    for &(off, v) in writes {
        let slot = want.iter_mut().find(|w| w.0 == off);
        slot.unwrap_or_else(|| panic!("+{off:#x} is no block word"))
            .1 = v;
    }
    for (g, w) in block_words(after).iter().zip(&want) {
        assert!(
            same32(g.1, w.1),
            "+{:#x}: {:#010x} != {:#010x}",
            g.0,
            g.1,
            w.1
        );
    }
}

/// One walk over the ground: the block's words, the unit, the movement list, what the world
/// serves when asked and the box it was last asked over, the call's arguments (ms, distance, the
/// ground direction), the result and the block words the walk wrote.
struct WalkPin {
    /// Position, `+0x44`, radius, height, step height.
    block: [u32; 7],
    unit: [bool; 3],
    facets: Words,
    served: Option<Words>,
    cached: [u32; 6],
    args: [u32; 4],
    eax: u32,
    writes: &'static [(u32, u32)],
}

fn check_walk(p: &WalkPin) {
    let w = p.block;
    let before = MoveBlock {
        position: v3([w[0], w[1], w[2]]),
        flags: w[3],
        collision_radius: f(w[4]),
        collision_height: f(w[5]),
        step_height: f(w[6]),
        ..MoveBlock::default()
    };
    let mut b = before;
    let (movement, movement_ids) = list(p.facets);
    let mut lists = FacetLists {
        movement,
        movement_ids,
        query_box: bounds(p.cached),
        ..FacetLists::default()
    };
    let mut world = Serves(p.served.unwrap_or((&[], &[])));
    let mut alone = Alone;
    let mut r = Resolve {
        block: &mut b,
        lists: &mut lists,
        gather: Gather {
            mover: unit(p.unit),
            transport: None,
            world: &mut world,
        },
        unit: &mut alone,
    };
    let a = p.args;
    let eax = r.walk(a[0], f(a[1]), Vec2::new(f(a[2]), f(a[3])));
    assert_eq!(eax, p.eax);
    assert_writes(&before, &b, p.writes);
}

/// `0x7620f0`.
#[test]
fn at_7620f0() {
    let cases: &[WalkPin] = &[
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x42480000, 0xc2480000, 0x00000000, 0x42480000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x42480000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000,
                ],
                &[0x0000000000000000, 0x0000000000000000],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x42480000, 0xc2480000, 0x00000000, 0x42480000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x42480000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000,
                ],
                &[0x0000000000000000, 0x0000000000000000],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[(0x14, 0x3f333333)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x42480000, 0xc2480000, 0x00000000, 0x42480000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x42480000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000,
                ],
                &[0x0000000000000000, 0x0000000000000000],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f3504f3, 0x3f3504f3],
            eax: 0x00000064,
            writes: &[(0x10, 0x3efd6d54), (0x14, 0x3efd6d54)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x42480000, 0xc2480000, 0x00000000, 0x42480000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x42480000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0xbf800000, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f800000, 0x42480000, 0xc1200000, 0x3f800000, 0xc2480000, 0xc1200000,
                    0x3f800000, 0x42480000, 0x41200000, 0xbf800000, 0x00000000, 0x00000000,
                    0x3f800000, 0x3f800000, 0x42480000, 0x41200000, 0x3f800000, 0xc2480000,
                    0xc1200000, 0x3f800000, 0xc2480000, 0x41200000,
                ],
                &[
                    0x0000000000000000,
                    0x0000000000000000,
                    0x0000000000000000,
                    0x0000000000000000,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f2aaaaa),
                (0x4c, 0x3f2aaaaa),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x42480000, 0xc2480000, 0x00000000, 0x42480000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x42480000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0xbf800000, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f800000, 0x42480000, 0xc1200000, 0x3f800000, 0xc2480000, 0xc1200000,
                    0x3f800000, 0x42480000, 0x41200000, 0xbf800000, 0x00000000, 0x00000000,
                    0x3f800000, 0x3f800000, 0x42480000, 0x41200000, 0x3f800000, 0xc2480000,
                    0xc1200000, 0x3f800000, 0xc2480000, 0x41200000,
                ],
                &[
                    0x0000000000000000,
                    0x0000000000000000,
                    0x0000000000000000,
                    0x0000000000000000,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3fb33333, 0x3f5db3d7, 0x3f000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f2a6922),
                (0x14, 0x3f333333),
                (0x4c, 0x3f2a6922),
                (0x50, 0x3f333333),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf000000, 0x00000000, 0x3f5db3d7, 0x80000000, 0xc2480000, 0xc2480000,
                    0xc1e6f0ab, 0x42480000, 0xc2480000, 0x41e6f0ab, 0x42480000, 0x42480000,
                    0x41e6f0ab, 0xbf000000, 0x00000000, 0x3f5db3d7, 0x80000000, 0xc2480000,
                    0xc2480000, 0xc1e6f0ab, 0x42480000, 0x42480000, 0x41e6f0ab, 0xc2480000,
                    0x42480000, 0xc1e6f0ab,
                ],
                &[0x0000000000000000, 0x0000000000000000],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0x3eceec1e)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf000000, 0x00000000, 0x3f5db3d7, 0x80000000, 0xc2480000, 0xc2480000,
                    0xc1e6f0ab, 0x42480000, 0xc2480000, 0x41e6f0ab, 0x42480000, 0x42480000,
                    0x41e6f0ab, 0xbf000000, 0x00000000, 0x3f5db3d7, 0x80000000, 0xc2480000,
                    0xc2480000, 0xc1e6f0ab, 0x42480000, 0x42480000, 0x41e6f0ab, 0xc2480000,
                    0x42480000, 0xc1e6f0ab,
                ],
                &[0x0000000000000000, 0x0000000000000000],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0xbf333333), (0x18, 0xbeceeb8f)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf000000, 0x00000000, 0x3f5db3d7, 0x80000000, 0xc2480000, 0xc2480000,
                    0xc1e6f0ab, 0x42480000, 0xc2480000, 0x41e6f0ab, 0x42480000, 0x42480000,
                    0x41e6f0ab, 0xbf000000, 0x00000000, 0x3f5db3d7, 0x80000000, 0xc2480000,
                    0xc2480000, 0xc1e6f0ab, 0x42480000, 0x42480000, 0x41e6f0ab, 0xc2480000,
                    0x42480000, 0xc1e6f0ab,
                ],
                &[0x0000000000000000, 0x0000000000000000],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[(0x14, 0x3f333333)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3e99999a, 0xc2480000, 0x00000000, 0x3e99999a, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3e99999a, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0xbf000000, 0x00000000, 0x3f5db3d7, 0x3e19999a,
                    0x3e99999a, 0xc2480000, 0x00000000, 0x42480000, 0xc2480000, 0x41e58df2,
                    0x42480000, 0x42480000, 0x41e58df2, 0xbf000000, 0x00000000, 0x3f5db3d7,
                    0x3e19999a, 0x3e99999a, 0xc2480000, 0x00000000, 0x42480000, 0x42480000,
                    0x41e58df2, 0x3e99999a, 0x42480000, 0x00000000,
                ],
                &[
                    0x0000000000000000,
                    0x0000000000000000,
                    0x0000000000000000,
                    0x0000000000000000,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0x3e6c7b90)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3ecccccd, 0xc2480000, 0x00000000, 0x3ecccccd, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3ecccccd, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x41f00000,
                    0x3ecccccd, 0xc2480000, 0xc1f00000, 0x42480000, 0xc2480000, 0xc1f00000,
                    0x42480000, 0x42480000, 0xc1f00000, 0x00000000, 0x00000000, 0x3f800000,
                    0x41f00000, 0x3ecccccd, 0xc2480000, 0xc1f00000, 0x42480000, 0x42480000,
                    0xc1f00000, 0x3ecccccd, 0x42480000, 0xc1f00000,
                ],
                &[
                    0x0000000000000000,
                    0x0000000000000000,
                    0x0000000000000000,
                    0x0000000000000000,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0xbf0e0893)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x42480000, 0xc2480000, 0x00000000, 0x42480000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x42480000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000,
                ],
                &[0x0000000000000000, 0x0000000000000000],
            ),
            served: Some((
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x42480000, 0xc2480000, 0x00000000, 0x42480000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x42480000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000,
                ],
                &[0x0000000000000000, 0x0000000000000000],
            )),
            cached: [
                0xbf19999a, 0xbf19999a, 0xbdcccccd, 0x3f19999a, 0x3f19999a, 0x40066666,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0xbf733333,
                    0x3f000000, 0xc2480000, 0x3f733333, 0x42480000, 0xc2480000, 0x3f733333,
                    0x42480000, 0x42480000, 0x3f733333, 0x00000000, 0x00000000, 0x3f800000,
                    0xbf733333, 0x3f000000, 0xc2480000, 0x3f733333, 0x42480000, 0x42480000,
                    0x3f733333, 0x3f000000, 0x42480000, 0x3f733333, 0xbf800000, 0x00000000,
                    0x80000000, 0x3f000000, 0x3f000000, 0x42480000, 0x3f733333, 0x3f000000,
                    0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0xbf800000,
                    0x00000000, 0x00000000, 0x3f000000, 0x3f000000, 0xc2480000, 0x3f733333,
                    0x3f000000, 0x42480000, 0x3f733333, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f333334),
                (0x18, 0x3f733349),
                (0x4c, 0x3f333334),
                (0x54, 0x3f733349),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3f733333,
                    0x3f000000, 0xc2480000, 0xbf733333, 0x42480000, 0xc2480000, 0xbf733333,
                    0x42480000, 0x42480000, 0xbf733333, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f733333, 0x3f000000, 0xc2480000, 0xbf733333, 0x42480000, 0x42480000,
                    0xbf733333, 0x3f000000, 0x42480000, 0xbf733333, 0x3f800000, 0x00000000,
                    0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbf733333, 0x3f000000,
                    0x42480000, 0xbf733333, 0x3f000000, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbf733333,
                    0x3f000000, 0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0xbebd60e1)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3eae147b, 0xc2480000, 0x00000000, 0x3eae147b, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3eae147b, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3f733333,
                    0x3eae147b, 0xc2480000, 0xbf733333, 0x42480000, 0xc2480000, 0xbf733333,
                    0x42480000, 0x42480000, 0xbf733333, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f733333, 0x3eae147b, 0xc2480000, 0xbf733333, 0x42480000, 0x42480000,
                    0xbf733333, 0x3eae147b, 0x42480000, 0xbf733333, 0x3f800000, 0x00000000,
                    0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbf733333, 0x3eae147b,
                    0x42480000, 0xbf733333, 0x3eae147b, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbf733333,
                    0x3eae147b, 0x42480000, 0x00000000, 0x3eae147b, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3e99999a)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0xbf733333,
                    0x3f000000, 0xc2480000, 0x3f733333, 0x42480000, 0xc2480000, 0x3f733333,
                    0x42480000, 0x42480000, 0x3f733333, 0x00000000, 0x00000000, 0x3f800000,
                    0xbf733333, 0x3f000000, 0xc2480000, 0x3f733333, 0x42480000, 0x42480000,
                    0x3f733333, 0x3f000000, 0x42480000, 0x3f733333, 0xbf800000, 0x00000000,
                    0x80000000, 0x3f000000, 0x3f000000, 0x42480000, 0x3f733333, 0x3f000000,
                    0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0xbf800000,
                    0x00000000, 0x00000000, 0x3f000000, 0x3f000000, 0xc2480000, 0x3f733333,
                    0x3f000000, 0x42480000, 0x3f733333, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f333334),
                (0x18, 0x3f733348),
                (0x4c, 0x3f333334),
                (0x54, 0x3f733348),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3f733333,
                    0x3f000000, 0xc2480000, 0xbf733333, 0x42480000, 0xc2480000, 0xbf733333,
                    0x42480000, 0x42480000, 0xbf733333, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f733333, 0x3f000000, 0xc2480000, 0xbf733333, 0x42480000, 0x42480000,
                    0xbf733333, 0x3f000000, 0x42480000, 0xbf733333, 0x3f800000, 0x00000000,
                    0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbf733333, 0x3f000000,
                    0x42480000, 0xbf733333, 0x3f000000, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbf733333,
                    0x3f000000, 0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0xbebd60e1)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3eae147b, 0xc2480000, 0x00000000, 0x3eae147b, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3eae147b, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3f733333,
                    0x3eae147b, 0xc2480000, 0xbf733333, 0x42480000, 0xc2480000, 0xbf733333,
                    0x42480000, 0x42480000, 0xbf733333, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f733333, 0x3eae147b, 0xc2480000, 0xbf733333, 0x42480000, 0x42480000,
                    0xbf733333, 0x3eae147b, 0x42480000, 0xbf733333, 0x3f800000, 0x00000000,
                    0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbf733333, 0x3eae147b,
                    0x42480000, 0xbf733333, 0x3eae147b, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbf733333,
                    0x3eae147b, 0x42480000, 0x00000000, 0x3eae147b, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3e99999a)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0xbf7fbe77,
                    0x3f000000, 0xc2480000, 0x3f7fbe77, 0x42480000, 0xc2480000, 0x3f7fbe77,
                    0x42480000, 0x42480000, 0x3f7fbe77, 0x00000000, 0x00000000, 0x3f800000,
                    0xbf7fbe77, 0x3f000000, 0xc2480000, 0x3f7fbe77, 0x42480000, 0x42480000,
                    0x3f7fbe77, 0x3f000000, 0x42480000, 0x3f7fbe77, 0xbf800000, 0x00000000,
                    0x80000000, 0x3f000000, 0x3f000000, 0x42480000, 0x3f7fbe77, 0x3f000000,
                    0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0xbf800000,
                    0x00000000, 0x00000000, 0x3f000000, 0x3f000000, 0xc2480000, 0x3f7fbe77,
                    0x3f000000, 0x42480000, 0x3f7fbe77, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f333334),
                (0x18, 0x3f800000),
                (0x4c, 0x3f333334),
                (0x54, 0x3f800000),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3f7fbe77,
                    0x3f000000, 0xc2480000, 0xbf7fbe77, 0x42480000, 0xc2480000, 0xbf7fbe77,
                    0x42480000, 0x42480000, 0xbf7fbe77, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f7fbe77, 0x3f000000, 0xc2480000, 0xbf7fbe77, 0x42480000, 0x42480000,
                    0xbf7fbe77, 0x3f000000, 0x42480000, 0xbf7fbe77, 0x3f800000, 0x00000000,
                    0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbf7fbe77, 0x3f000000,
                    0x42480000, 0xbf7fbe77, 0x3f000000, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbf7fbe77,
                    0x3f000000, 0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0xbebd60e1)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3eae147b, 0xc2480000, 0x00000000, 0x3eae147b, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3eae147b, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3f7fbe77,
                    0x3eae147b, 0xc2480000, 0xbf7fbe77, 0x42480000, 0xc2480000, 0xbf7fbe77,
                    0x42480000, 0x42480000, 0xbf7fbe77, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f7fbe77, 0x3eae147b, 0xc2480000, 0xbf7fbe77, 0x42480000, 0x42480000,
                    0xbf7fbe77, 0x3eae147b, 0x42480000, 0xbf7fbe77, 0x3f800000, 0x00000000,
                    0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbf7fbe77, 0x3eae147b,
                    0x42480000, 0xbf7fbe77, 0x3eae147b, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbf7fbe77,
                    0x3eae147b, 0x42480000, 0x00000000, 0x3eae147b, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3e99999a)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0xbf7fbe77,
                    0x3f000000, 0xc2480000, 0x3f7fbe77, 0x42480000, 0xc2480000, 0x3f7fbe77,
                    0x42480000, 0x42480000, 0x3f7fbe77, 0x00000000, 0x00000000, 0x3f800000,
                    0xbf7fbe77, 0x3f000000, 0xc2480000, 0x3f7fbe77, 0x42480000, 0x42480000,
                    0x3f7fbe77, 0x3f000000, 0x42480000, 0x3f7fbe77, 0xbf800000, 0x00000000,
                    0x80000000, 0x3f000000, 0x3f000000, 0x42480000, 0x3f7fbe77, 0x3f000000,
                    0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0xbf800000,
                    0x00000000, 0x00000000, 0x3f000000, 0x3f000000, 0xc2480000, 0x3f7fbe77,
                    0x3f000000, 0x42480000, 0x3f7fbe77, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f333334),
                (0x18, 0x3f7fbe8c),
                (0x4c, 0x3f333334),
                (0x54, 0x3f7fbe8c),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3f7fbe77,
                    0x3f000000, 0xc2480000, 0xbf7fbe77, 0x42480000, 0xc2480000, 0xbf7fbe77,
                    0x42480000, 0x42480000, 0xbf7fbe77, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f7fbe77, 0x3f000000, 0xc2480000, 0xbf7fbe77, 0x42480000, 0x42480000,
                    0xbf7fbe77, 0x3f000000, 0x42480000, 0xbf7fbe77, 0x3f800000, 0x00000000,
                    0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbf7fbe77, 0x3f000000,
                    0x42480000, 0xbf7fbe77, 0x3f000000, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbf7fbe77,
                    0x3f000000, 0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0xbebd60e1)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3eae147b, 0xc2480000, 0x00000000, 0x3eae147b, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3eae147b, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3f7fbe77,
                    0x3eae147b, 0xc2480000, 0xbf7fbe77, 0x42480000, 0xc2480000, 0xbf7fbe77,
                    0x42480000, 0x42480000, 0xbf7fbe77, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f7fbe77, 0x3eae147b, 0xc2480000, 0xbf7fbe77, 0x42480000, 0x42480000,
                    0xbf7fbe77, 0x3eae147b, 0x42480000, 0xbf7fbe77, 0x3f800000, 0x00000000,
                    0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbf7fbe77, 0x3eae147b,
                    0x42480000, 0xbf7fbe77, 0x3eae147b, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbf7fbe77,
                    0x3eae147b, 0x42480000, 0x00000000, 0x3eae147b, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3e99999a)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0xbf8147ae,
                    0x3f000000, 0xc2480000, 0x3f8147ae, 0x42480000, 0xc2480000, 0x3f8147ae,
                    0x42480000, 0x42480000, 0x3f8147ae, 0x00000000, 0x00000000, 0x3f800000,
                    0xbf8147ae, 0x3f000000, 0xc2480000, 0x3f8147ae, 0x42480000, 0x42480000,
                    0x3f8147ae, 0x3f000000, 0x42480000, 0x3f8147ae, 0xbf800000, 0x00000000,
                    0x80000000, 0x3f000000, 0x3f000000, 0x42480000, 0x3f8147ae, 0x3f000000,
                    0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0xbf800000,
                    0x00000000, 0x00000000, 0x3f000000, 0x3f000000, 0xc2480000, 0x3f8147ae,
                    0x3f000000, 0x42480000, 0x3f8147ae, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3e2aaaaa),
                (0x4c, 0x3e2aaaaa),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3f8147ae,
                    0x3f000000, 0xc2480000, 0xbf8147ae, 0x42480000, 0xc2480000, 0xbf8147ae,
                    0x42480000, 0x42480000, 0xbf8147ae, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f8147ae, 0x3f000000, 0xc2480000, 0xbf8147ae, 0x42480000, 0x42480000,
                    0xbf8147ae, 0x3f000000, 0x42480000, 0xbf8147ae, 0x3f800000, 0x00000000,
                    0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbf8147ae, 0x3f000000,
                    0x42480000, 0xbf8147ae, 0x3f000000, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbf8147ae,
                    0x3f000000, 0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0xbebd60e1)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3eae147b, 0xc2480000, 0x00000000, 0x3eae147b, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3eae147b, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3f8147ae,
                    0x3eae147b, 0xc2480000, 0xbf8147ae, 0x42480000, 0xc2480000, 0xbf8147ae,
                    0x42480000, 0x42480000, 0xbf8147ae, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f8147ae, 0x3eae147b, 0xc2480000, 0xbf8147ae, 0x42480000, 0x42480000,
                    0xbf8147ae, 0x3eae147b, 0x42480000, 0xbf8147ae, 0x3f800000, 0x00000000,
                    0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbf8147ae, 0x3eae147b,
                    0x42480000, 0xbf8147ae, 0x3eae147b, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbf8147ae,
                    0x3eae147b, 0x42480000, 0x00000000, 0x3eae147b, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3e99999a)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0xbf8147ae,
                    0x3f000000, 0xc2480000, 0x3f8147ae, 0x42480000, 0xc2480000, 0x3f8147ae,
                    0x42480000, 0x42480000, 0x3f8147ae, 0x00000000, 0x00000000, 0x3f800000,
                    0xbf8147ae, 0x3f000000, 0xc2480000, 0x3f8147ae, 0x42480000, 0x42480000,
                    0x3f8147ae, 0x3f000000, 0x42480000, 0x3f8147ae, 0xbf800000, 0x00000000,
                    0x80000000, 0x3f000000, 0x3f000000, 0x42480000, 0x3f8147ae, 0x3f000000,
                    0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0xbf800000,
                    0x00000000, 0x00000000, 0x3f000000, 0x3f000000, 0xc2480000, 0x3f8147ae,
                    0x3f000000, 0x42480000, 0x3f8147ae, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f333334),
                (0x18, 0x3f8147b9),
                (0x4c, 0x3f333334),
                (0x54, 0x3f8147b9),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3f8147ae,
                    0x3f000000, 0xc2480000, 0xbf8147ae, 0x42480000, 0xc2480000, 0xbf8147ae,
                    0x42480000, 0x42480000, 0xbf8147ae, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f8147ae, 0x3f000000, 0xc2480000, 0xbf8147ae, 0x42480000, 0x42480000,
                    0xbf8147ae, 0x3f000000, 0x42480000, 0xbf8147ae, 0x3f800000, 0x00000000,
                    0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbf8147ae, 0x3f000000,
                    0x42480000, 0xbf8147ae, 0x3f000000, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbf8147ae,
                    0x3f000000, 0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0xbebd60e1)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3eae147b, 0xc2480000, 0x00000000, 0x3eae147b, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3eae147b, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3f8147ae,
                    0x3eae147b, 0xc2480000, 0xbf8147ae, 0x42480000, 0xc2480000, 0xbf8147ae,
                    0x42480000, 0x42480000, 0xbf8147ae, 0x00000000, 0x00000000, 0x3f800000,
                    0x3f8147ae, 0x3eae147b, 0xc2480000, 0xbf8147ae, 0x42480000, 0x42480000,
                    0xbf8147ae, 0x3eae147b, 0x42480000, 0xbf8147ae, 0x3f800000, 0x00000000,
                    0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbf8147ae, 0x3eae147b,
                    0x42480000, 0xbf8147ae, 0x3eae147b, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbf8147ae,
                    0x3eae147b, 0x42480000, 0x00000000, 0x3eae147b, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3e99999a)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f000000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0xbee66666,
                    0x3f000000, 0xc2480000, 0x3ee66666, 0x42480000, 0xc2480000, 0x3ee66666,
                    0x42480000, 0x42480000, 0x3ee66666, 0x00000000, 0x00000000, 0x3f800000,
                    0xbee66666, 0x3f000000, 0xc2480000, 0x3ee66666, 0x42480000, 0x42480000,
                    0x3ee66666, 0x3f000000, 0x42480000, 0x3ee66666, 0xbf800000, 0x00000000,
                    0x80000000, 0x3f000000, 0x3f000000, 0x42480000, 0x3ee66666, 0x3f000000,
                    0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0xbf800000,
                    0x00000000, 0x00000000, 0x3f000000, 0x3f000000, 0xc2480000, 0x3ee66666,
                    0x3f000000, 0x42480000, 0x3ee66666, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f333333),
                (0x18, 0x3ee66690),
                (0x4c, 0x3f333333),
                (0x54, 0x3ee66690),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f000000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3ee66666,
                    0x3f000000, 0xc2480000, 0xbee66666, 0x42480000, 0xc2480000, 0xbee66666,
                    0x42480000, 0x42480000, 0xbee66666, 0x00000000, 0x00000000, 0x3f800000,
                    0x3ee66666, 0x3f000000, 0xc2480000, 0xbee66666, 0x42480000, 0x42480000,
                    0xbee66666, 0x3f000000, 0x42480000, 0xbee66666, 0x3f800000, 0x00000000,
                    0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbee66666, 0x3f000000,
                    0x42480000, 0xbee66666, 0x3f000000, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbee66666,
                    0x3f000000, 0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0xbebd60e1)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f000000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3eae147b, 0xc2480000, 0x00000000, 0x3eae147b, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3eae147b, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3ee66666,
                    0x3eae147b, 0xc2480000, 0xbee66666, 0x42480000, 0xc2480000, 0xbee66666,
                    0x42480000, 0x42480000, 0xbee66666, 0x00000000, 0x00000000, 0x3f800000,
                    0x3ee66666, 0x3eae147b, 0xc2480000, 0xbee66666, 0x42480000, 0x42480000,
                    0xbee66666, 0x3eae147b, 0x42480000, 0xbee66666, 0x3f800000, 0x00000000,
                    0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbee66666, 0x3eae147b,
                    0x42480000, 0xbee66666, 0x3eae147b, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbee66666,
                    0x3eae147b, 0x42480000, 0x00000000, 0x3eae147b, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3e99999a)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f000000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0xbee66666,
                    0x3f000000, 0xc2480000, 0x3ee66666, 0x42480000, 0xc2480000, 0x3ee66666,
                    0x42480000, 0x42480000, 0x3ee66666, 0x00000000, 0x00000000, 0x3f800000,
                    0xbee66666, 0x3f000000, 0xc2480000, 0x3ee66666, 0x42480000, 0x42480000,
                    0x3ee66666, 0x3f000000, 0x42480000, 0x3ee66666, 0xbf800000, 0x00000000,
                    0x80000000, 0x3f000000, 0x3f000000, 0x42480000, 0x3ee66666, 0x3f000000,
                    0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0xbf800000,
                    0x00000000, 0x00000000, 0x3f000000, 0x3f000000, 0xc2480000, 0x3ee66666,
                    0x3f000000, 0x42480000, 0x3ee66666, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f333333),
                (0x18, 0x3ee6668f),
                (0x4c, 0x3f333333),
                (0x54, 0x3ee6668f),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f000000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3ee66666,
                    0x3f000000, 0xc2480000, 0xbee66666, 0x42480000, 0xc2480000, 0xbee66666,
                    0x42480000, 0x42480000, 0xbee66666, 0x00000000, 0x00000000, 0x3f800000,
                    0x3ee66666, 0x3f000000, 0xc2480000, 0xbee66666, 0x42480000, 0x42480000,
                    0xbee66666, 0x3f000000, 0x42480000, 0xbee66666, 0x3f800000, 0x00000000,
                    0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbee66666, 0x3f000000,
                    0x42480000, 0xbee66666, 0x3f000000, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbee66666,
                    0x3f000000, 0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0xbebd60e1)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f000000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3eae147b, 0xc2480000, 0x00000000, 0x3eae147b, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3eae147b, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3ee66666,
                    0x3eae147b, 0xc2480000, 0xbee66666, 0x42480000, 0xc2480000, 0xbee66666,
                    0x42480000, 0x42480000, 0xbee66666, 0x00000000, 0x00000000, 0x3f800000,
                    0x3ee66666, 0x3eae147b, 0xc2480000, 0xbee66666, 0x42480000, 0x42480000,
                    0xbee66666, 0x3eae147b, 0x42480000, 0xbee66666, 0x3f800000, 0x00000000,
                    0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbee66666, 0x3eae147b,
                    0x42480000, 0xbee66666, 0x3eae147b, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbee66666,
                    0x3eae147b, 0x42480000, 0x00000000, 0x3eae147b, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3e99999a)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f000000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0xbeff7cee,
                    0x3f000000, 0xc2480000, 0x3eff7cee, 0x42480000, 0xc2480000, 0x3eff7cee,
                    0x42480000, 0x42480000, 0x3eff7cee, 0x00000000, 0x00000000, 0x3f800000,
                    0xbeff7cee, 0x3f000000, 0xc2480000, 0x3eff7cee, 0x42480000, 0x42480000,
                    0x3eff7cee, 0x3f000000, 0x42480000, 0x3eff7cee, 0xbf800000, 0x00000000,
                    0x80000000, 0x3f000000, 0x3f000000, 0x42480000, 0x3eff7cee, 0x3f000000,
                    0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0xbf800000,
                    0x00000000, 0x00000000, 0x3f000000, 0x3f000000, 0xc2480000, 0x3eff7cee,
                    0x3f000000, 0x42480000, 0x3eff7cee, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f333333),
                (0x18, 0x3f000000),
                (0x4c, 0x3f333333),
                (0x54, 0x3f000000),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f000000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3eff7cee,
                    0x3f000000, 0xc2480000, 0xbeff7cee, 0x42480000, 0xc2480000, 0xbeff7cee,
                    0x42480000, 0x42480000, 0xbeff7cee, 0x00000000, 0x00000000, 0x3f800000,
                    0x3eff7cee, 0x3f000000, 0xc2480000, 0xbeff7cee, 0x42480000, 0x42480000,
                    0xbeff7cee, 0x3f000000, 0x42480000, 0xbeff7cee, 0x3f800000, 0x00000000,
                    0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbeff7cee, 0x3f000000,
                    0x42480000, 0xbeff7cee, 0x3f000000, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbeff7cee,
                    0x3f000000, 0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0xbebd60e1)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f000000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3eae147b, 0xc2480000, 0x00000000, 0x3eae147b, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3eae147b, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3eff7cee,
                    0x3eae147b, 0xc2480000, 0xbeff7cee, 0x42480000, 0xc2480000, 0xbeff7cee,
                    0x42480000, 0x42480000, 0xbeff7cee, 0x00000000, 0x00000000, 0x3f800000,
                    0x3eff7cee, 0x3eae147b, 0xc2480000, 0xbeff7cee, 0x42480000, 0x42480000,
                    0xbeff7cee, 0x3eae147b, 0x42480000, 0xbeff7cee, 0x3f800000, 0x00000000,
                    0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbeff7cee, 0x3eae147b,
                    0x42480000, 0xbeff7cee, 0x3eae147b, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbeff7cee,
                    0x3eae147b, 0x42480000, 0x00000000, 0x3eae147b, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3e99999a)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f000000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0xbeff7cee,
                    0x3f000000, 0xc2480000, 0x3eff7cee, 0x42480000, 0xc2480000, 0x3eff7cee,
                    0x42480000, 0x42480000, 0x3eff7cee, 0x00000000, 0x00000000, 0x3f800000,
                    0xbeff7cee, 0x3f000000, 0xc2480000, 0x3eff7cee, 0x42480000, 0x42480000,
                    0x3eff7cee, 0x3f000000, 0x42480000, 0x3eff7cee, 0xbf800000, 0x00000000,
                    0x80000000, 0x3f000000, 0x3f000000, 0x42480000, 0x3eff7cee, 0x3f000000,
                    0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0xbf800000,
                    0x00000000, 0x00000000, 0x3f000000, 0x3f000000, 0xc2480000, 0x3eff7cee,
                    0x3f000000, 0x42480000, 0x3eff7cee, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f333333),
                (0x18, 0x3eff7d19),
                (0x4c, 0x3f333333),
                (0x54, 0x3eff7d19),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f000000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3f000000, 0xc2480000, 0x00000000, 0x3f000000, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3f000000, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3eff7cee,
                    0x3f000000, 0xc2480000, 0xbeff7cee, 0x42480000, 0xc2480000, 0xbeff7cee,
                    0x42480000, 0x42480000, 0xbeff7cee, 0x00000000, 0x00000000, 0x3f800000,
                    0x3eff7cee, 0x3f000000, 0xc2480000, 0xbeff7cee, 0x42480000, 0x42480000,
                    0xbeff7cee, 0x3f000000, 0x42480000, 0xbeff7cee, 0x3f800000, 0x00000000,
                    0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbeff7cee, 0x3f000000,
                    0x42480000, 0xbeff7cee, 0x3f000000, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbf000000, 0x3f000000, 0xc2480000, 0xbeff7cee,
                    0x3f000000, 0x42480000, 0x00000000, 0x3f000000, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0xbebd60e1)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f000000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000, 0xc2480000,
                    0x00000000, 0x3eae147b, 0xc2480000, 0x00000000, 0x3eae147b, 0x42480000,
                    0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x80000000, 0xc2480000,
                    0xc2480000, 0x00000000, 0x3eae147b, 0x42480000, 0x00000000, 0xc2480000,
                    0x42480000, 0x00000000, 0x00000000, 0x00000000, 0x3f800000, 0x3eff7cee,
                    0x3eae147b, 0xc2480000, 0xbeff7cee, 0x42480000, 0xc2480000, 0xbeff7cee,
                    0x42480000, 0x42480000, 0xbeff7cee, 0x00000000, 0x00000000, 0x3f800000,
                    0x3eff7cee, 0x3eae147b, 0xc2480000, 0xbeff7cee, 0x42480000, 0x42480000,
                    0xbeff7cee, 0x3eae147b, 0x42480000, 0xbeff7cee, 0x3f800000, 0x00000000,
                    0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbeff7cee, 0x3eae147b,
                    0x42480000, 0xbeff7cee, 0x3eae147b, 0x42480000, 0x00000000, 0x3f800000,
                    0x00000000, 0x00000000, 0xbeae147b, 0x3eae147b, 0xc2480000, 0xbeff7cee,
                    0x3eae147b, 0x42480000, 0x00000000, 0x3eae147b, 0xc2480000, 0x00000000,
                ],
                &[
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                    0x0000000000000001,
                ],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3e99999a)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3e99999a),
                (0x18, 0x3eb70de0),
                (0x44, 0x00001001),
                (0x4c, 0x3e99999a),
                (0x54, 0x3eb70de0),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3eb70de0),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f333333),
                (0x18, 0x3f55901b),
                (0x44, 0x00001001),
                (0x4c, 0x3f333333),
                (0x54, 0x3f55901b),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f55901b),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x40000000),
                (0x18, 0x40188b6d),
                (0x44, 0x00001001),
                (0x4c, 0x40000000),
                (0x54, 0x40188b6d),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x40188b6d),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbe99999a),
                (0x18, 0xbeb70d82),
                (0x44, 0x00001001),
                (0x4c, 0xbe99999a),
                (0x54, 0xbeb70d82),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbeb70d82),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbf333333),
                (0x18, 0xbf558f94),
                (0x44, 0x00001001),
                (0x4c, 0xbf333333),
                (0x54, 0xbf558f94),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbf558f94),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xc0000000),
                (0x18, 0xc0188b5f),
                (0x44, 0x00001001),
                (0x4c, 0xc0000000),
                (0x54, 0xc0188b5f),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xc0188b5f),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbe99999a),
                (0x18, 0xbeb70d82),
                (0x44, 0x00001001),
                (0x4c, 0xbe99999a),
                (0x54, 0xbeb70d82),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbeb70d82),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbf333333),
                (0x18, 0xbf558f94),
                (0x44, 0x00001001),
                (0x4c, 0xbf333333),
                (0x54, 0xbf558f94),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbf558f94),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xc0000000),
                (0x18, 0xc0188b5f),
                (0x44, 0x00001001),
                (0x4c, 0xc0000000),
                (0x54, 0xc0188b5f),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xc0188b5f),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x3e99999a),
                (0x44, 0x00001001),
                (0x50, 0x3e99999a),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x3f333333),
                (0x44, 0x00001001),
                (0x50, 0x3f333333),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c8, 0x42480000, 0xc2480000, 0x426e59c8, 0x42480000, 0x42480000,
                    0x426e59c8, 0xbf441b7d, 0x00000000, 0x3f248dbb, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c8, 0x42480000, 0x42480000, 0x426e59c8, 0xc2480000,
                    0x42480000, 0xc26e59c8,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x40000000),
                (0x44, 0x00001001),
                (0x50, 0x40000000),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c5, 0x42480000, 0xc2480000, 0x426e59c5, 0x42480000, 0x42480000,
                    0x426e59c5, 0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c5, 0x42480000, 0x42480000, 0x426e59c5, 0xc2480000,
                    0x42480000, 0xc26e59c5,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3e99999a), (0x18, 0x3eb70da6)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c5, 0x42480000, 0xc2480000, 0x426e59c5, 0x42480000, 0x42480000,
                    0x426e59c5, 0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c5, 0x42480000, 0x42480000, 0x426e59c5, 0xc2480000,
                    0x42480000, 0xc26e59c5,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0x3f558fec)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c5, 0x42480000, 0xc2480000, 0x426e59c5, 0x42480000, 0x42480000,
                    0x426e59c5, 0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c5, 0x42480000, 0x42480000, 0x426e59c5, 0xc2480000,
                    0x42480000, 0xc26e59c5,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x40000000),
                (0x18, 0x40188b60),
                (0x4c, 0x40000000),
                (0x54, 0x40188b60),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c5, 0x42480000, 0xc2480000, 0x426e59c5, 0x42480000, 0x42480000,
                    0x426e59c5, 0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c5, 0x42480000, 0x42480000, 0x426e59c5, 0xc2480000,
                    0x42480000, 0xc26e59c5,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3e99999a), (0x18, 0x3eb70da6)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c5, 0x42480000, 0xc2480000, 0x426e59c5, 0x42480000, 0x42480000,
                    0x426e59c5, 0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c5, 0x42480000, 0x42480000, 0x426e59c5, 0xc2480000,
                    0x42480000, 0xc26e59c5,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0x3f333333), (0x18, 0x3f558fec)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c5, 0x42480000, 0xc2480000, 0x426e59c5, 0x42480000, 0x42480000,
                    0x426e59c5, 0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c5, 0x42480000, 0x42480000, 0x426e59c5, 0xc2480000,
                    0x42480000, 0xc26e59c5,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x40000000),
                (0x18, 0x40188b60),
                (0x4c, 0x40000000),
                (0x54, 0x40188b60),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c5, 0x42480000, 0xc2480000, 0x426e59c5, 0x42480000, 0x42480000,
                    0x426e59c5, 0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c5, 0x42480000, 0x42480000, 0x426e59c5, 0xc2480000,
                    0x42480000, 0xc26e59c5,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0xbe99999a), (0x18, 0xbeb70d80)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c5, 0x42480000, 0xc2480000, 0x426e59c5, 0x42480000, 0x42480000,
                    0x426e59c5, 0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c5, 0x42480000, 0x42480000, 0x426e59c5, 0xc2480000,
                    0x42480000, 0xc26e59c5,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0xbf333333), (0x18, 0xbf558f92)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c5, 0x42480000, 0xc2480000, 0x426e59c5, 0x42480000, 0x42480000,
                    0x426e59c5, 0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c5, 0x42480000, 0x42480000, 0x426e59c5, 0xc2480000,
                    0x42480000, 0xc26e59c5,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0xc0000000), (0x18, 0xc0188b5d)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c5, 0x42480000, 0xc2480000, 0x426e59c5, 0x42480000, 0x42480000,
                    0x426e59c5, 0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c5, 0x42480000, 0x42480000, 0x426e59c5, 0xc2480000,
                    0x42480000, 0xc26e59c5,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0xbe99999a), (0x18, 0xbeb70d80)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c5, 0x42480000, 0xc2480000, 0x426e59c5, 0x42480000, 0x42480000,
                    0x426e59c5, 0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c5, 0x42480000, 0x42480000, 0x426e59c5, 0xc2480000,
                    0x42480000, 0xc26e59c5,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0xbf333333), (0x18, 0xbf558f92)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59c5, 0x42480000, 0xc2480000, 0x426e59c5, 0x42480000, 0x42480000,
                    0x426e59c5, 0xbf441b7c, 0x00000000, 0x3f248dbc, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59c5, 0x42480000, 0x42480000, 0x426e59c5, 0xc2480000,
                    0x42480000, 0xc26e59c5,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x10, 0xc0000000), (0x18, 0xc0188b5d)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59cb, 0x42480000, 0xc2480000, 0x426e59cb, 0x42480000, 0x42480000,
                    0x426e59cb, 0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59cb, 0x42480000, 0x42480000, 0x426e59cb, 0xc2480000,
                    0x42480000, 0xc26e59cb,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59cb, 0x42480000, 0xc2480000, 0x426e59cb, 0x42480000, 0x42480000,
                    0x426e59cb, 0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59cb, 0x42480000, 0x42480000, 0x426e59cb, 0xc2480000,
                    0x42480000, 0xc26e59cb,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59cb, 0x42480000, 0xc2480000, 0x426e59cb, 0x42480000, 0x42480000,
                    0x426e59cb, 0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59cb, 0x42480000, 0x42480000, 0x426e59cb, 0xc2480000,
                    0x42480000, 0xc26e59cb,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59cb, 0x42480000, 0xc2480000, 0x426e59cb, 0x42480000, 0x42480000,
                    0x426e59cb, 0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59cb, 0x42480000, 0x42480000, 0x426e59cb, 0xc2480000,
                    0x42480000, 0xc26e59cb,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3e99999a),
                (0x18, 0x3eb70de1),
                (0x44, 0x00001001),
                (0x4c, 0x3e99999a),
                (0x54, 0x3eb70de1),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3eb70de1),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59cb, 0x42480000, 0xc2480000, 0x426e59cb, 0x42480000, 0x42480000,
                    0x426e59cb, 0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59cb, 0x42480000, 0x42480000, 0x426e59cb, 0xc2480000,
                    0x42480000, 0xc26e59cb,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f333333),
                (0x18, 0x3f55901e),
                (0x44, 0x00001001),
                (0x4c, 0x3f333333),
                (0x54, 0x3f55901e),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f55901e),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59cb, 0x42480000, 0xc2480000, 0x426e59cb, 0x42480000, 0x42480000,
                    0x426e59cb, 0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59cb, 0x42480000, 0x42480000, 0x426e59cb, 0xc2480000,
                    0x42480000, 0xc26e59cb,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x40000000),
                (0x18, 0x40188b6f),
                (0x44, 0x00001001),
                (0x4c, 0x40000000),
                (0x54, 0x40188b6f),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x40188b6f),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59cb, 0x42480000, 0xc2480000, 0x426e59cb, 0x42480000, 0x42480000,
                    0x426e59cb, 0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59cb, 0x42480000, 0x42480000, 0x426e59cb, 0xc2480000,
                    0x42480000, 0xc26e59cb,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbe99999a),
                (0x18, 0xbeb70d85),
                (0x44, 0x00001001),
                (0x4c, 0xbe99999a),
                (0x54, 0xbeb70d85),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbeb70d85),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59cb, 0x42480000, 0xc2480000, 0x426e59cb, 0x42480000, 0x42480000,
                    0x426e59cb, 0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59cb, 0x42480000, 0x42480000, 0x426e59cb, 0xc2480000,
                    0x42480000, 0xc26e59cb,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbf333333),
                (0x18, 0xbf558f97),
                (0x44, 0x00001001),
                (0x4c, 0xbf333333),
                (0x54, 0xbf558f97),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbf558f97),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59cb, 0x42480000, 0xc2480000, 0x426e59cb, 0x42480000, 0x42480000,
                    0x426e59cb, 0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59cb, 0x42480000, 0x42480000, 0x426e59cb, 0xc2480000,
                    0x42480000, 0xc26e59cb,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xc0000000),
                (0x18, 0xc0188b61),
                (0x44, 0x00001001),
                (0x4c, 0xc0000000),
                (0x54, 0xc0188b61),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xc0188b61),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59cb, 0x42480000, 0xc2480000, 0x426e59cb, 0x42480000, 0x42480000,
                    0x426e59cb, 0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59cb, 0x42480000, 0x42480000, 0x426e59cb, 0xc2480000,
                    0x42480000, 0xc26e59cb,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbe99999a),
                (0x18, 0xbeb70d85),
                (0x44, 0x00001001),
                (0x4c, 0xbe99999a),
                (0x54, 0xbeb70d85),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbeb70d85),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59cb, 0x42480000, 0xc2480000, 0x426e59cb, 0x42480000, 0x42480000,
                    0x426e59cb, 0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59cb, 0x42480000, 0x42480000, 0x426e59cb, 0xc2480000,
                    0x42480000, 0xc26e59cb,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbf333333),
                (0x18, 0xbf558f97),
                (0x44, 0x00001001),
                (0x4c, 0xbf333333),
                (0x54, 0xbf558f97),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbf558f97),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59cb, 0x42480000, 0xc2480000, 0x426e59cb, 0x42480000, 0x42480000,
                    0x426e59cb, 0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59cb, 0x42480000, 0x42480000, 0x426e59cb, 0xc2480000,
                    0x42480000, 0xc26e59cb,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xc0000000),
                (0x18, 0xc0188b61),
                (0x44, 0x00001001),
                (0x4c, 0xc0000000),
                (0x54, 0xc0188b61),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xc0188b61),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000, 0xc2480000,
                    0xc26e59cb, 0x42480000, 0xc2480000, 0x426e59cb, 0x42480000, 0x42480000,
                    0x426e59cb, 0xbf441b7e, 0x00000000, 0x3f248dba, 0x00000000, 0xc2480000,
                    0xc2480000, 0xc26e59cb, 0x42480000, 0x42480000, 0x426e59cb, 0xc2480000,
                    0x42480000, 0xc26e59cb,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x3e99999a),
                (0x44, 0x00001001),
                (0x50, 0x3e99999a),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3e99999a),
                (0x18, 0x3f050595),
                (0x44, 0x00001001),
                (0x4c, 0x3e99999a),
                (0x54, 0x3f050595),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f050595),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f333333),
                (0x18, 0x3f9b3132),
                (0x44, 0x00001001),
                (0x4c, 0x3f333333),
                (0x54, 0x3f9b3132),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f9b3132),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x40000000),
                (0x18, 0x405db3e4),
                (0x44, 0x00001001),
                (0x4c, 0x40000000),
                (0x54, 0x405db3e4),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x405db3e4),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbe99999a),
                (0x18, 0xbf05056c),
                (0x44, 0x00001001),
                (0x4c, 0xbe99999a),
                (0x54, 0xbf05056c),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbf05056c),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbf333333),
                (0x18, 0xbf9b30e1),
                (0x44, 0x00001001),
                (0x4c, 0xbf333333),
                (0x54, 0xbf9b30e1),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbf9b30e1),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xc0000000),
                (0x18, 0xc05db3d6),
                (0x44, 0x00001001),
                (0x4c, 0xc0000000),
                (0x54, 0xc05db3d6),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xc05db3d6),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbe99999a),
                (0x18, 0xbf05056c),
                (0x44, 0x00001001),
                (0x4c, 0xbe99999a),
                (0x54, 0xbf05056c),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbf05056c),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbf333333),
                (0x18, 0xbf9b30e1),
                (0x44, 0x00001001),
                (0x4c, 0xbf333333),
                (0x54, 0xbf9b30e1),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbf9b30e1),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xc0000000),
                (0x18, 0xc05db3d6),
                (0x44, 0x00001001),
                (0x4c, 0xc0000000),
                (0x54, 0xc05db3d6),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xc05db3d6),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x3e99999a),
                (0x44, 0x00001001),
                (0x50, 0x3e99999a),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x3f333333),
                (0x44, 0x00001001),
                (0x50, 0x3f333333),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x40000000),
                (0x44, 0x00001001),
                (0x50, 0x40000000),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x3e99999a),
                (0x44, 0x00001001),
                (0x50, 0x3e99999a),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x3f333333),
                (0x44, 0x00001001),
                (0x50, 0x3f333333),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000, 0xc2480000,
                    0xc2ad3480, 0x42480000, 0xc2480000, 0x42ad3480, 0x42480000, 0x42480000,
                    0x42ad3480, 0xbf5db3d7, 0x00000000, 0x3f000000, 0x34000000, 0xc2480000,
                    0xc2480000, 0xc2ad3480, 0x42480000, 0x42480000, 0x42ad3480, 0xc2480000,
                    0x42480000, 0xc2ad3480,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x40000000),
                (0x44, 0x00001001),
                (0x50, 0x40000000),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3e99999a),
                (0x18, 0x3f53019b),
                (0x44, 0x00001001),
                (0x4c, 0x3e99999a),
                (0x54, 0x3f53019b),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f53019b),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f333333),
                (0x18, 0x3ff62c89),
                (0x44, 0x00001001),
                (0x4c, 0x3f333333),
                (0x54, 0x3ff62c89),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3ff62c89),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x40000000),
                (0x18, 0x40afd6ab),
                (0x44, 0x00001001),
                (0x4c, 0x40000000),
                (0x54, 0x40afd6ab),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x40afd6ab),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x64, 0x3f800000), (0x70, 0x3f800000), (0x78, 0x3f800000)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x64, 0x3f800000), (0x70, 0x3f800000), (0x78, 0x3f800000)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x64, 0x3f800000), (0x70, 0x3f800000), (0x78, 0x3f800000)],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbe99999a),
                (0x18, 0xbf065ea7),
                (0x44, 0x00001001),
                (0x4c, 0xbe99999a),
                (0x54, 0xbf065ea7),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbf065ea7),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbf333333),
                (0x18, 0xbfa5b4c6),
                (0x44, 0x00001001),
                (0x4c, 0xbf333333),
                (0x54, 0xbfa5b4c6),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbfa5b4c6),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xc0000000),
                (0x18, 0xc06cb91b),
                (0x44, 0x00001001),
                (0x4c, 0xc0000000),
                (0x54, 0xc06cb91b),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xc06cb91b),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbe99999a),
                (0x18, 0xbf065ea7),
                (0x44, 0x00001001),
                (0x4c, 0xbe99999a),
                (0x54, 0xbf065ea7),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbf065ea7),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xbf333333),
                (0x18, 0xbfa5b4c6),
                (0x44, 0x00001001),
                (0x4c, 0xbf333333),
                (0x54, 0xbfa5b4c6),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xbfa5b4c6),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0xbf800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0xc0000000),
                (0x18, 0xc06cb91b),
                (0x44, 0x00001001),
                (0x4c, 0xc0000000),
                (0x54, 0xc06cb91b),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0xc06cb91b),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x3e99999a),
                (0x44, 0x00001001),
                (0x50, 0x3e99999a),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x3f333333),
                (0x44, 0x00001001),
                (0x50, 0x3f333333),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x40000000),
                (0x44, 0x00001001),
                (0x50, 0x40000000),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x3e99999a),
                (0x44, 0x00001001),
                (0x50, 0x3e99999a),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x3f333333),
                (0x44, 0x00001001),
                (0x50, 0x3f333333),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000, 0xc2480000,
                    0xc3095fb6, 0x42480000, 0xc2480000, 0x43095fb6, 0x42480000, 0x42480000,
                    0x43095fb6, 0xbf708fb2, 0x00000000, 0x3eaf1d44, 0x35dc2960, 0xc2480000,
                    0xc2480000, 0xc3095fb6, 0x42480000, 0x42480000, 0x43095fb6, 0xc2480000,
                    0x42480000, 0xc3095fb6,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x00000000, 0x3f800000],
            eax: 0x00000064,
            writes: &[
                (0x14, 0x40000000),
                (0x44, 0x00001001),
                (0x50, 0x40000000),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf7746ea, 0x00000000, 0x3e8483ee, 0x3389e000, 0xc2480000, 0xc2480000,
                    0xc33a9a40, 0x42480000, 0xc2480000, 0x433a9a40, 0x42480000, 0x42480000,
                    0x433a9a40, 0xbf7746ea, 0x00000000, 0x3e8483ee, 0x3389e000, 0xc2480000,
                    0xc2480000, 0xc33a9a40, 0x42480000, 0x42480000, 0x433a9a40, 0xc2480000,
                    0x42480000, 0xc33a9a40,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3e76f125),
                (0x18, 0x3f666667),
                (0x44, 0x00001001),
                (0x4c, 0x3e76f125),
                (0x54, 0x3f666667),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x3f666667),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf7746ea, 0x00000000, 0x3e8483ee, 0x3389e000, 0xc2480000, 0xc2480000,
                    0xc33a9a40, 0x42480000, 0xc2480000, 0x433a9a40, 0x42480000, 0x42480000,
                    0x433a9a40, 0xbf7746ea, 0x00000000, 0x3e8483ee, 0x3389e000, 0xc2480000,
                    0xc2480000, 0xc33a9a40, 0x42480000, 0x42480000, 0x433a9a40, 0xc2480000,
                    0x42480000, 0xc33a9a40,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3f333333, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3f100cab),
                (0x18, 0x40066666),
                (0x44, 0x00001001),
                (0x4c, 0x3f100cab),
                (0x54, 0x40066666),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x40066666),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [false, false, false],
            facets: (
                &[
                    0xbf7746ea, 0x00000000, 0x3e8483ee, 0x3389e000, 0xc2480000, 0xc2480000,
                    0xc33a9a40, 0x42480000, 0xc2480000, 0x433a9a40, 0x42480000, 0x42480000,
                    0x433a9a40, 0xbf7746ea, 0x00000000, 0x3e8483ee, 0x3389e000, 0xc2480000,
                    0xc2480000, 0xc33a9a40, 0x42480000, 0x42480000, 0x433a9a40, 0xc2480000,
                    0x42480000, 0xc33a9a40,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x40000000, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[
                (0x10, 0x3fcdc8f4),
                (0x18, 0x40c00000),
                (0x44, 0x00001001),
                (0x4c, 0x3fcdc8f4),
                (0x54, 0x40c00000),
                (0x64, 0x3f800000),
                (0x70, 0x3f800000),
                (0x78, 0x3f800000),
                (0x84, 0x40c00000),
            ],
        },
        WalkPin {
            block: [
                0x00000000, 0x00000000, 0x00000000, 0x00000001, 0x3eaaaaab, 0x4001c71c, 0x3f800000,
            ],
            unit: [true, false, true],
            facets: (
                &[
                    0xbf7746ea, 0x00000000, 0x3e8483ee, 0x3389e000, 0xc2480000, 0xc2480000,
                    0xc33a9a40, 0x42480000, 0xc2480000, 0x433a9a40, 0x42480000, 0x42480000,
                    0x433a9a40, 0xbf7746ea, 0x00000000, 0x3e8483ee, 0x3389e000, 0xc2480000,
                    0xc2480000, 0xc33a9a40, 0x42480000, 0x42480000, 0x433a9a40, 0xc2480000,
                    0x42480000, 0xc33a9a40,
                ],
                &[0x0000000000000001, 0x0000000000000001],
            ),
            served: None,
            cached: [
                0xc2c80000, 0xc2c80000, 0xc2c80000, 0x42c80000, 0x42c80000, 0x42c80000,
            ],
            args: [0x00000064, 0x3e99999a, 0x3f800000, 0x00000000],
            eax: 0x00000064,
            writes: &[(0x64, 0x3f800000), (0x70, 0x3f800000), (0x78, 0x3f800000)],
        },
    ];
    for pin in cases {
        check_walk(pin);
    }
}
