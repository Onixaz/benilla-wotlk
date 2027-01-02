//! A unit the server moves by path, on 12340's movement layer: its movement block and the path a
//! monster move or its create gives it ([`UnitBody`]), moved by the frame's update (`0x6f09f0`)
//! while it is on the movers list (`0x6f13e0`), and drawn where the block puts it.

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_movement::blend::{Status, BLENDS, RELAYED};
use benilla_movement::block::MoveBlock;
use benilla_movement::flags::{self as mf, KEEPS_LISTED};
use benilla_movement::gather::Gather;
use benilla_movement::lists::FacetLists;
use benilla_movement::math::{Bounds, Facet, Matrix, Vec3 as MVec3};
use benilla_movement::matrix::{affine_inverse, transform};
use benilla_movement::monster::{self, Built, Wire};
use benilla_movement::query::Mover;
use benilla_movement::resolve::{Executed, Resolve, StepEvents, Unit};
use benilla_movement::spline::{
    facing_to, Curve, FinalFacing, Path, ANIMATING, ANIMATION, FALLS, FLIES, JUMPED, PARABOLIC,
    SNAPS,
};
use benilla_movement::world::FacetSource;
use benilla_protocol::{CreateSpline, MonsterMoveFacing, MoveSpeeds, SplineMode};
use bevy::prelude::*;
use bevy::time::Real;

use crate::game_world::facet_objects::world_object_matrix;
use crate::game_world::transport::TransportRider;
use crate::player::{change_transport, matrix_yaw};
use crate::units::creature_anim::move_event::Repicks;
use crate::units::creature_anim::move_flags::MoveFlags;

use super::remote::take_speeds;
use super::Spline;

/// A root or a pending one, which refuses a path that neither falls nor jumps (`0x6eb6a1`).
const ROOTED: u32 = mf::ROOT | mf::PENDING_ROOT;
/// A path that falls or jumps (`0x6eb6b0`).
const FALLS_OR_JUMPS: u32 = 0xa00;
/// The spline flag that keeps a path's curve smooth (`0x6f15c3`).
const SMOOTH: u32 = monster::SMOOTH;
/// Two hover heights closer than this are one (`0x6e9320`, `0x9f1224`).
const HOVER_EQUAL: f32 = f32::from_bits(0x3580_0000);
/// The flag a hover takes off the flags with it (`0x987460`).
const HOVER_CLEARS: u32 = 0x0400_0000;

/// A server-moved unit's movement block, its path, the facet lists its gathers cache, whether it
/// is on the movers list and was drawn since its last move, and the translation it last wrote.
#[derive(Component, Clone, Debug, Default)]
#[component(storage = "SparseSet")]
#[require(super::MoveEventCue)]
pub(crate) struct UnitBody {
    pub(crate) block: MoveBlock,
    /// The unit's path (`+0xbc`), `None` until a path is added.
    pub(crate) path: Option<Path>,
    pub(crate) lists: FacetLists,
    /// On the movers list (`+0x34`).
    pub(crate) listed: bool,
    /// Drawn since the last move (`+0xbc` bit `0x800000`, set by the cull at `0x4f9f70`).
    pub(crate) drawn: bool,
    pub(crate) wrote: Option<Vec3>,
    /// An animation path's tier and effect start, set once its late start settles against the
    /// model's clip.
    pub(crate) tier_owed: Option<(u8, u32)>,
    /// The create's snap to the ground, owed until the world answers ([`snap_to_ground`]).
    pub(crate) snap_owed: bool,
    /// The swim decision its last block of movement owes, until the world answers.
    pub(crate) swim_owed: SwimOwed,
    /// The last update moved it, so its swim is decided on where that left it (`0x6f0bba`), the
    /// update that took it off the movers list included.
    pub(crate) walked: bool,
    /// The events and landings its moves ran, told to its cue by the frame's update.
    pub(crate) repick: Repicks,
    /// The matrix of the GameObject transport the block rides, its heading, pitch and roll, as its
    /// faces' (`0x74b4c0` -> `0x712ee0`): the frame the block, the path and the lists are in; `None`
    /// in the world. A vehicle's passenger is not moved here.
    pub(crate) deck: Option<Matrix>,
}

/// The swim decision a unit's movement owes as it arrives; past it only a body the frame's update
/// moved is decided (`0x6f0bba`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SwimOwed {
    #[default]
    None,
    /// A create's, on the height the constructor set (`0x6ebd75`): it runs (`0x73fd0b`) before the
    /// unit takes its own box (`0x73febf`). A block the create left `still` was decided before it,
    /// in the unit's constructor (`0x73fb44` -> `0x73c260` -> `0x6f1520` -> `0x6eb9a6`), over no
    /// liquid: the unit's map entity is made after the constructor (`0x4d401a`, then `0x743760`),
    /// so that decision stops a swimmer at once (`0x730e8f` -> `0x721290` -> `0x6eb020`).
    Create { still: bool },
    /// Another player's create, two decisions: its movement's, in the unit's constructor, on the
    /// constructor's height and over no liquid, only if the block it took was `still` (as for
    /// [`SwimOwed::Create`]), then its init's (`0x6e8397`), on its own height, which the unit's
    /// init took before (`0x73febf`); the unit's own create decision skips a player (`0x73fd0b`).
    CreatePlayer { still: bool },
    /// A later status's, on the unit's own height (`0x6eb9a6`).
    Status,
}

impl UnitBody {
    /// Whether a path moves the body.
    fn path_live(&self) -> bool {
        self.path.as_ref().is_some_and(Path::live)
    }

    /// A unit's body from its create (`0x6f1520`): the speeds, the flags zeroed and the status
    /// taken over them, its path copied whole, then the movers list: a still body tries a fall.
    pub(crate) fn created(
        position: [f32; 3],
        facing: f32,
        flags: u32,
        flags2: u16,
        pitch: f32,
        speeds: &MoveSpeeds,
        spline: Option<&CreateSpline>,
        now: u32,
    ) -> Self {
        let mut body = Self::default();
        let b = &mut body.block;
        take_speeds(b, speeds);
        b.flags = 0;
        if let Some(s) = spline {
            body.path = Some(created_path(b, s, now));
        }
        let status = Status {
            time: now,
            flags,
            flags2,
            position: MVec3::new(position[0], position[1], position[2]),
            facing,
            pitch,
            ..Status::default()
        };
        b.take_status(&status, RELAYED);
        if let Some(p) = &body.path {
            p.sync(b);
        }
        if b.flags & KEEPS_LISTED != 0 || b.start_falling_unless_free() {
            body.listed = true;
        }
        // `0x74017b`: the create snaps a rooted unit to the ground.
        body.snap_owed = body.block.flags & mf::ROOT != 0;
        body
    }

    /// Stands the body at `pos`, faced `yaw`, as its unit leaves its transport (`0x98c730`); where
    /// the move then puts it is drawn, not taken back.
    pub(in crate::net) fn off_transport(&mut self, pos: Vec3, yaw: f32) {
        self.relocate(pos);
        self.block.set_facing(yaw, 0.0);
        self.wrote = None;
    }

    /// Puts the body where something other than the move put it, off any transport; the anchors
    /// move with it.
    fn relocate(&mut self, pos: Vec3) {
        let [x, y, z] = bevy_to_wow(pos);
        self.stand(0, MVec3::new(x, y, z));
        self.deck = None;
    }

    /// Stands the block at `position` in the frame of `transport`.
    fn stand(&mut self, transport: u64, position: MVec3) {
        let b = &mut self.block;
        b.transport = transport;
        b.boarded = transport != 0;
        b.position = position;
        b.update_anchors(false);
        self.lists = FacetLists::default();
    }

    /// Stands the body where its unit's tail has it, unless it is there.
    fn stand_as(&mut self, tail: &TransportRider) {
        let [x, y, z] = tail.local_pos;
        let at = MVec3::new(x, y, z);
        if self.block.transport != tail.transport_guid {
            self.block.set_facing(tail.local_orientation, 0.0);
        } else if self.block.position == at {
            return;
        }
        self.stand(tail.transport_guid, at);
    }

    /// Changes the body's transport (`0x6ec400`): the block and its path off the old one's frame
    /// and onto that of `to`, its guid and matrix, or off any for `None`.
    pub(in crate::net) fn take_transport(&mut self, to: Option<(u64, Matrix)>) {
        let off = self.deck.take();
        let b = &mut self.block;
        let onto = to.map(|(_, m)| m);
        change_transport(b, off.as_ref(), to.map_or(0, |t| t.0), onto.as_ref());
        if let Some(p) = &mut self.path {
            // `0x98b96b`: a path under way turns with its block.
            if let Some(m) = &off {
                p.change_frame(b, m, matrix_yaw(m));
            }
            if let Some(m) = &onto {
                p.change_frame(b, &affine_inverse(m), -matrix_yaw(m));
            }
        }
        // A swim stopped on boarding falls (`0x98c019`).
        self.listed |= b.flags & KEEPS_LISTED != 0;
        self.deck = onto;
        self.lists = FacetLists::default();
        self.wrote = None;
    }

    /// Puts the body on the transport `to` of a monster move, or off any for `None`, ahead of the
    /// move (`0x73c926`): from its unit's `tail` on the deck `from`, or, off a seat, from `drawn`,
    /// its unit's place and facing in the world.
    pub(in crate::net) fn ride(
        &mut self,
        tail: Option<&TransportRider>,
        from: Option<Matrix>,
        drawn: Option<(Vec3, f32)>,
        to: Option<(u64, Option<Matrix>)>,
    ) {
        let aboard =
            tail.filter(|t| !crate::units::vehicle::is_vehicle_transport(t.transport_guid));
        if let Some(t) = aboard {
            self.stand_as(t);
            self.deck = from;
            if to.is_some_and(|(guid, _)| guid == t.transport_guid) {
                return;
            }
        }
        if aboard.is_some() && from.is_some() {
            self.take_transport(None);
        } else if tail.is_some() || self.block.transport != 0 {
            if let Some((at, yaw)) = drawn {
                self.off_transport(at, yaw);
            }
        }
        if let Some((guid, Some(m))) = to {
            self.take_transport(Some((guid, m)));
        }
    }

    /// The block's place in the world.
    fn world_position(&self) -> Vec3 {
        let p = self.block.position;
        let w = self.deck.as_ref().map_or(p, |m| transform(p, m));
        wow_to_bevy([w.x, w.y, w.z])
    }

    /// The facing of the transport under the body, 0 off one.
    pub(in crate::net) fn deck_yaw(&self) -> f32 {
        self.deck.as_ref().map_or(0.0, matrix_yaw)
    }

    /// The block's floor normal in the world (`0x987490`).
    pub(crate) fn world_floor_normal(&self) -> MVec3 {
        let n = self.block.floor_normal;
        let Some(Matrix { rows: [x, y, z, _] }) = self.deck else {
            return n;
        };
        let turned = |i: usize| n.x * x[i] + n.y * y[i] + n.z * z[i];
        MVec3::new(turned(0), turned(1), turned(2))
    }
}

/// Takes the units aboard a GameObject transport going away off it, where it carried them, their
/// paths with them (`0x70ffd0` -> `0x710093`); each tries a fall first (`0x6eb650`).
pub(in crate::net) fn transport_disabled(world: &mut World, guid: u64, held: Entity) {
    let Some(m) = world.get::<Transform>(held).map(world_object_matrix) else {
        return;
    };
    let mut riders = world.query::<(Entity, &TransportRider, &mut UnitBody, &mut Transform)>();
    let mut left = Vec::new();
    for (e, tail, mut body, mut t) in riders.iter_mut(world) {
        if tail.transport_guid != guid || body.block.transport != guid {
            continue;
        }
        body.stand_as(tail);
        body.deck = Some(m);
        body.listed |= body.block.start_falling_unless_free();
        body.take_transport(None);
        t.translation = body.world_position();
        left.push(e);
    }
    for e in left {
        crate::units::vehicle::set_ride(world, e, None, false);
    }
}

/// A body's walk as the movement anim reads it: the block's speed (`0x987570`, on a path its length
/// over its capped duration) and its backward bit (`0x98c770`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PathGait {
    pub(crate) speed: f32,
    pub(crate) backward: bool,
    /// On a falling path (`0x723385`).
    pub(crate) falls: bool,
    /// In the air on a parabolic one, past its effect's start (`0x72338d`-`0x7233a6`).
    pub(crate) arcs: bool,
    /// The moving bits of a body on no path, a player created moving (`0x717057`).
    pub(crate) own: MoveFlags,
}

/// The [`PathGait`] of a body on a live path, or moving by its own word; `None` for any other.
pub(crate) fn path_gait(body: &UnitBody) -> Option<PathGait> {
    let b = &body.block;
    let Some(p) = body.path.as_ref().filter(|p| p.live()) else {
        let own = MoveFlags::from_bits(b.flags & mf::MOVING);
        return (!own.is_empty()).then(|| PathGait {
            speed: b.move_speed(false) as f32,
            own,
            ..Default::default()
        });
    };
    Some(PathGait {
        speed: b.move_speed(false) as f32,
        backward: b.flags & mf::BACKWARD != 0,
        falls: p.flags & FALLS != 0,
        arcs: p.flags & PARABOLIC != 0 && b.flags2 & JUMPED != 0,
        own: MoveFlags::empty(),
    })
}

/// The create's init sets the hover from the anim tier (`0x6e9920` -> `0x987460`): on at tier 2,
/// off at any other; a movement block alone keeps it.
pub(crate) fn init_hover(body: &mut UnitBody, tier: Option<u8>) {
    let b = &mut body.block;
    match tier {
        Some(2) => b.flags = (b.flags & !HOVER_CLEARS) | mf::HOVER,
        Some(_) => b.flags &= !mf::HOVER,
        None => {}
    }
}

/// `SMSG_FLIGHT_SPLINE_SYNC` (`0x716940`) on a body's looping path: the next lap's factor
/// (`0x98b5d0`).
pub(crate) fn sync_next_lap(body: &mut UnitBody, progress: f32) {
    if let Some(p) = body.path.as_mut().filter(|p| p.live()) {
        p.next_duration_mod = super::spline::next_lap_modifier(
            progress,
            p.elapsed_ms as f32,
            p.duration_ms as f32,
            p.duration_mod,
        );
        p.sync(&mut body.block);
    }
}

/// A create's path as the create copies it (`0x6f1240`): the flags, clock and points as sent,
/// smooth on `0x42000`, ended at its last node.
pub(crate) fn created_path(b: &mut MoveBlock, s: &CreateSpline, now: u32) -> Path {
    let v = |p: [f32; 3]| MVec3::new(p[0], p[1], p[2]);
    let mut points = Vec::with_capacity(s.path.len() + 2);
    points.push(v(s.phantoms[0]));
    points.extend(s.path.iter().copied().map(v));
    points.push(v(s.phantoms[1]));
    let mut p = Path {
        flags: s.flags,
        start_ms: now.wrapping_sub(s.time_passed_ms),
        elapsed_ms: s.time_passed_ms,
        duration_ms: s.duration_ms,
        id: s.id,
        curve: Curve::new(points, s.flags & SMOOTH != 0),
        destination: s.path.last().copied().map_or(b.position, v),
        duration_mod: s.duration_mods[0],
        next_duration_mod: s.duration_mods[1],
        vertical_acceleration: s.arc.map_or(0.0, |a| a.vertical_acceleration),
        effect_start_ms: s.effect_start_ms,
        facing: FinalFacing::None,
    };
    p.facing = final_facing(s.final_facing);
    p
}

/// The protocol's final facing as the path keeps it.
fn final_facing(f: MonsterMoveFacing) -> FinalFacing {
    match f {
        MonsterMoveFacing::None => FinalFacing::None,
        MonsterMoveFacing::Spot(p) => FinalFacing::Point(MVec3::new(p[0], p[1], p[2])),
        MonsterMoveFacing::Target(g) => FinalFacing::Target(g),
        MonsterMoveFacing::Angle(a) => FinalFacing::Angle(a),
    }
}

/// A gather that tells whether any query failed.
struct Watched<'a> {
    world: &'a mut dyn FacetSource,
    failed: bool,
}

impl FacetSource for Watched<'_> {
    fn query_facets(
        &mut self,
        body: &Bounds,
        query: &Bounds,
        flags: u32,
        facets: &mut Vec<Facet>,
        ids: &mut Vec<u64>,
    ) -> bool {
        let ok = self.world.query_facets(body, query, flags, facets, ids);
        self.failed |= !ok;
        ok
    }
}

/// The unit's side of a server-moved body's move: its path, whether it was drawn, and what the
/// move did.
struct PathUnit<'a> {
    path: &'a mut Option<Path>,
    drawn: bool,
    target: &'a dyn Fn(u64) -> Option<MVec3>,
    out: &'a mut Moved,
    /// The events and landings that re-pick the unit's base (`0x73ac30`, `0x73d2b0`).
    repick: &'a mut Repicks,
    /// The guid a `uap` trace writes, `None` untraced; and the path it noted before the move.
    traced: Option<u64>,
    noted: String,
}

/// What one frame's move of a body did, beyond the block.
#[derive(Default)]
struct Moved {
    /// The run of commands ended the update: nothing keeps the body listed (`0x6f0b78`).
    ended: bool,
    /// A parabolic path's jump left the ground.
    jumped: bool,
    /// An animation path's tier started.
    tier: Option<u8>,
    /// A fall ended: its drop below the fall's highest point.
    landed: Option<f64>,
}

impl Unit for PathUnit<'_> {
    /// Only the unit the client moves boards a transport (`0x6ec7b0`).
    fn set_transport(&mut self, _: &mut MoveBlock, _: u64) -> bool {
        false
    }

    /// The skip is told to the server only for the unit the client moves (`0x6e9b20`).
    fn skip_time(&mut self, _: &MoveBlock, _: u32) {}

    fn fall_reset(&mut self, _: &MoveBlock, _: u32) {}

    fn pending_actions(&mut self, b: &mut MoveBlock) -> bool {
        b.apply_pending().0 != 0
    }

    /// `0x6eb0b0`: on the step that ends the move, a path that ran out finishes; an ended one
    /// puts the body back on its end and stops again; a fall that ended lands the unit
    /// (`0x73d4a0`).
    fn step_events(&mut self, b: &mut MoveBlock, e: &StepEvents) {
        if let Some(p) = self.path.as_mut() {
            // `0x6eb0b6`: only a step with no ms left finishes the path.
            let finished = e.left == 0 && p.finish(b, |g| (self.target)(g)).is_some();
            if finished {
                self.repick.path_ended(p.flags, e.flags, b);
            } else if !p.live() {
                p.sync(b);
                b.put_on_spline(p.destination, false);
                p.stop(b);
                // `0x6eb222`: its stop lands a parabola again.
                self.repick.path_stopped(p.flags, b);
            }
        }
        self.repick.stepped(e.flags, b, e.fell_with_speed);
        if e.flags & mf::FALLING != 0 && b.flags & mf::FALLING == 0 {
            self.out.landed = Some(benilla_movement::fall::drop_below_apex(b));
        }
    }

    fn drawn(&self) -> bool {
        self.drawn
    }

    fn spline_point(&mut self, b: &mut MoveBlock, time: u32, _ms: u32) -> Option<MVec3> {
        self.path.as_mut()?.plot(b, time)
    }

    fn spline_jumped(&mut self, _: &MoveBlock, _: u32) {
        self.out.jumped = true;
    }

    fn spline_animation(&mut self, anim: u8) {
        self.out.tier = Some(anim);
    }

    /// `0x6ef860` with nothing queued: the update ends once nothing keeps the body moving.
    fn run_commands(&mut self, b: &mut MoveBlock, _: u32) -> Executed {
        let keeps = b.flags & KEEPS_LISTED != 0;
        self.out.ended |= !keeps;
        if keeps {
            Executed::Listed
        } else {
            Executed::Unlisted
        }
    }

    fn traces_applies(&self) -> bool {
        self.traced.is_some()
    }

    fn applying(&mut self, _: &MoveBlock) {
        self.noted = self
            .path
            .as_ref()
            .map_or("null".to_string(), crate::player::path_json);
    }

    fn applied(&mut self, before: &MoveBlock, time: u32, ms: u32, after: &MoveBlock) {
        if let Some(g) = self.traced {
            crate::player::unit_apply(g, time, ms, self.drawn, before, after, &self.noted);
        }
    }
}

/// A unit that answers nothing, for the hover query outside a move.
struct Still;

impl Unit for Still {
    fn set_transport(&mut self, _: &mut MoveBlock, _: u64) -> bool {
        false
    }
    fn skip_time(&mut self, _: &MoveBlock, _: u32) {}
    fn fall_reset(&mut self, _: &MoveBlock, _: u32) {}
    fn pending_actions(&mut self, b: &mut MoveBlock) -> bool {
        b.apply_pending().0 != 0
    }
    fn step_events(&mut self, _: &mut MoveBlock, _: &StepEvents) {}
}

/// Takes the body off the movers list (`0x6eaf50`) unless something keeps it moving or a
/// hoverer is not yet at its height (`0x75f520`, `0x6e9320`); a live path is stopped with `stop`
/// (`0x6eae70`), else only marked ended.
pub(crate) fn unlist(body: &mut UnitBody, stop: bool, world: &mut dyn FacetSource) {
    if !body.listed
        || body.block.flags & KEEPS_LISTED != 0
        || hover_keeps_listed(&mut body.block, &mut body.lists, body.deck, world)
    {
        return;
    }
    if let Some(p) = body.path.as_mut().filter(|p| p.live()) {
        if stop {
            p.stop(&mut body.block);
            body.repick.path_stopped(p.flags, &body.block);
            if body.block.flags & KEEPS_LISTED != 0 {
                return;
            }
        } else {
            p.flags |= benilla_movement::block::SPLINE_DONE;
            p.sync(&mut body.block);
        }
    }
    body.listed = false;
}

/// The hover test of the unlisting (`0x6eaf82`-`0x6eafba`): a hoverer stays on the movers list
/// while the ground under it is not found (`0x75f520`) or it is not yet at its hover height
/// (`0x6e9320`); any other body may leave.
pub(in crate::net) fn hover_keeps_listed(
    block: &mut MoveBlock,
    lists: &mut FacetLists,
    deck: Option<Matrix>,
    world: &mut dyn FacetSource,
) -> bool {
    if block.flags & mf::HOVER == 0 {
        return false;
    }
    let ground = Resolve {
        block: &mut *block,
        lists,
        gather: Gather {
            mover: Mover::default(),
            transport: deck,
            world,
        },
        unit: &mut Still,
    }
    .hover_height();
    let Some(g) = ground else {
        return true;
    };
    let d = (f64::from(g.height) - f64::from(block.hover_height)).abs();
    d.is_nan() || d >= f64::from(HOVER_EQUAL)
}

/// A monster move on a body (`0x73c8e0`), from `start`, at `now`: the path it builds and starts,
/// or the end it puts the body at. `target` gives an object's position in the body's frame for a
/// facing.
#[allow(clippy::too_many_arguments)]
pub(crate) fn monster_move(
    body: &mut UnitBody,
    start: [f32; 3],
    spline_id: u32,
    stop: bool,
    flags: u32,
    duration_ms: u32,
    waypoints: &[[f32; 3]],
    facing: MonsterMoveFacing,
    arc: Option<(f32, u32)>,
    animation: Option<(u8, u32)>,
    now: u32,
    target: impl Fn(u64) -> Option<MVec3>,
    world: &mut dyn FacetSource,
) {
    // The head's flush clears the blend bits (`0x73c90b` -> `0x6ed7f3`); a move held for its wait
    // had them cleared as the wait began (`0x74c08a`).
    body.block.flags2 &= !BLENDS;
    // `0x73c952`: every move clears the tier-started bit, so a later path's tier fires again.
    body.block.flags2 &= !ANIMATING;
    let v = |p: [f32; 3]| MVec3::new(p[0], p[1], p[2]);
    let wire = if stop {
        Wire::Stop
    } else {
        Wire::Path {
            flags,
            duration_ms,
            points: waypoints.iter().copied().map(v).collect(),
        }
    };
    let b = &body.block;
    let (end, end_flags) = match monster::build(v(start), &wire, b.position, b.facing, b.run_speed)
    {
        // `0x73ca2a`: a stop at the body ends there, and nothing after it runs.
        Built::StopHere { end } => {
            snap(body, spline_id, end, 0, world);
            return;
        }
        Built::Snap { end, flags } => (end, flags),
        Built::Path {
            points,
            duration_ms,
            flags,
            end,
        } => {
            if start_path(body, points, duration_ms, flags, spline_id, now, world) {
                let b = &mut body.block;
                let p = body.path.as_mut().expect("just started");
                p.set_facing(b, final_facing(facing));
                // `0x73d0b4`: an arc, else an animation tier.
                if let Some((accel, effect)) = arc.filter(|_| flags & PARABOLIC != 0) {
                    p.set_parabolic(b, accel, effect);
                } else if let Some((tier, effect)) = animation.filter(|_| flags & ANIMATION != 0) {
                    body.tier_owed = Some((tier, effect));
                }
                return;
            }
            (end, flags)
        }
    };
    // `0x73d199`: no path; the unit faces as the move says, then is put at the end.
    let b = &mut body.block;
    match facing {
        MonsterMoveFacing::Angle(a) => b.set_facing(a, 0.0),
        MonsterMoveFacing::Spot(p) => b.set_facing(facing_to(b.position, v(p)), 0.0),
        MonsterMoveFacing::Target(g) => {
            if let Some(t) = target(g) {
                b.set_facing(facing_to(b.position, t), 0.0);
            }
        }
        MonsterMoveFacing::None => {}
    }
    snap(body, spline_id, end, end_flags, world);
}

/// Starts a path on the body (`0x6eb680`): refused for the snapping flags, and for a rooted body
/// unless the path falls or jumps; else the old path is let go, the new one starts at `now`, the
/// body is listed and the path ends where its curve does. Whether it started.
fn start_path(
    body: &mut UnitBody,
    points: Vec<MVec3>,
    duration_ms: u32,
    flags: u32,
    id: u32,
    now: u32,
    world: &mut dyn FacetSource,
) -> bool {
    if flags & SNAPS != 0 {
        return false;
    }
    unlist(body, false, world);
    if body.block.flags & ROOTED != 0 && flags & FALLS_OR_JUMPS == 0 {
        return false;
    }
    let b = &mut body.block;
    let last = *points.last().expect("a built path has points");
    let p = body.path.get_or_insert_with(Path::default);
    // `0x9870f0`: the path is reset onto its last point before it starts.
    p.flags = 0;
    p.destination = last;
    p.start(b, now, points, duration_ms, flags, id);
    body.listed = true;
    p.destination = p.curve.frame(1.0, b.move_dir).d;
    p.sync(b);
    true
}

/// Puts the body at `end` with no path (`0x6f11b0`): the move queue flushes, which halts the body
/// (`0x6ed7e0`), it leaves the movers list, and the emptied path stops there.
fn snap(body: &mut UnitBody, id: u32, end: MVec3, flags: u32, world: &mut dyn FacetSource) {
    let p = body.path.get_or_insert_with(Path::default);
    p.flags = 0;
    p.destination = end;
    p.sync(&mut body.block);
    body.block.halt();
    unlist(body, false, world);
    let p = body.path.as_mut().expect("added above");
    p.snap(&mut body.block, end, id, flags);
}

/// `SMSG_SPLINE_MOVE_*` on a server-moved body (`0x740ba0`): the move queue flushes, clearing the
/// blend bits (`0x6ed7f3`) and halting a body with no live path (`0x740bb4`), then
/// [`spline_verb`].
pub(crate) fn spline_mode(
    body: &mut UnitBody,
    mode: SplineMode,
    apply: bool,
    world: &mut dyn FacetSource,
) {
    body.block.flags2 &= !BLENDS;
    if body.path.as_ref().is_none_or(|p| !p.live()) {
        body.block.halt();
    }
    spline_verb(body, mode, apply, world);
}

/// The mode's verb on the block and the movers list, behind the flush (`0x740bdd`).
pub(super) fn spline_verb(
    body: &mut UnitBody,
    mode: SplineMode,
    apply: bool,
    world: &mut dyn FacetSource,
) {
    let b = &mut body.block;
    match mode {
        SplineMode::Root if apply => {
            // `0x6eb9d0`.
            Path::root(body.path.as_mut(), b);
            unlist(body, true, world);
        }
        SplineMode::Root => {
            // `0x6eba20`.
            b.un_root(true);
            if b.flags & KEEPS_LISTED != 0 {
                body.listed = true;
            }
        }
        SplineMode::FeatherFall => b.feather_fall(apply),
        SplineMode::Hover => {
            // `0x6eb060`: a hover lifts off as a jump would, its end falls; `0x987460` sets it.
            if apply {
                b.start_jump(false);
            } else {
                b.start_falling_unless_free();
            }
            body.listed = true;
            if apply {
                b.flags = (b.flags & !HOVER_CLEARS) | mf::HOVER;
            } else {
                b.flags &= !mf::HOVER;
            }
        }
        // `0x9873f0`.
        SplineMode::WaterWalk if apply => b.flags |= mf::WATER_WALKING,
        SplineMode::WaterWalk => b.flags &= !mf::WATER_WALKING,
        // `0x98b0e0`: the opcode that applies `WALKING` sets walk mode.
        SplineMode::WalkMode => b.set_run_mode(!apply),
        SplineMode::Swimming if apply => {
            // `0x6ebf70`.
            b.start_swim();
            b.apply_pending();
            unlist(body, true, world);
        }
        SplineMode::Swimming => {
            // `0x6eb020`.
            b.stop_swim();
            if b.flags & KEEPS_LISTED != 0 {
                body.listed = true;
            }
        }
        SplineMode::Flying => {
            // `0x6ebe50`.
            if !apply {
                b.stop_flying();
            } else if b.start_flight() {
                b.apply_pending();
            }
        }
        SplineMode::DisableGravity => {
            // `0x98b310`: the bit, and the anchors at the body when it changed.
            let was = b.flags;
            if apply {
                b.flags |= mf::DISABLE_GRAVITY;
            } else {
                b.flags &= !mf::DISABLE_GRAVITY;
            }
            if b.flags != was {
                b.update_anchors(false);
                gravity_changed(body, world);
            }
        }
    }
}

/// The swim decision's verdict on a body the server moves (`0x730d10`): its swim start
/// (`0x721210`) or stop (`0x721290`) for a unit we don't steer. At a still unit's status
/// (`0x6eb9a6`) the verb runs at once (`0x6ebf70`, `0x6eb020`); in the frame's update (`0x6f0bba`)
/// it is queued as event 21 or 22 (`0x6ee9f0`, `0x6eeb20`), which the next update runs
/// (`0x6efed2`: `0x989660` and `0x6eb3b0`; `0x6eff11`: `0x98bff0`). A stop starts a fall from rest
/// unless the body is falling or free, and lists it; a start ends the fall, and the next update
/// takes the body off the list once nothing keeps it moving.
pub(crate) fn swim_decided(body: &mut UnitBody, swims: bool) {
    swim_verb(&mut body.block, swims);
    if !swims && body.block.flags & KEEPS_LISTED != 0 {
        body.listed = true;
    }
}

/// The block's side of the swim verbs, at once or queued alike: the start (`0x989660`) and the
/// moves that waited on it (`0x6eb3b0`), or the stop (`0x98bff0`), which starts a fall from rest
/// unless the body is falling or free.
pub(in crate::net) fn swim_verb(b: &mut MoveBlock, swims: bool) {
    if swims {
        b.start_swim();
        b.apply_pending();
    } else {
        b.stop_swim();
    }
}

/// `0x6eba60`: a body whose gravity went off, and is on no falling path, stops falling and
/// leaves the list; one whose gravity came on tries a fall.
fn gravity_changed(body: &mut UnitBody, world: &mut dyn FacetSource) {
    let (old, jumped) = (body.block.flags, body.block.falls_with_speed());
    let changed = gravity_state_changed(&mut body.block);
    // `0x6ebafc`: a fall gravity's loss ended lands, from the word without its bit (`0x6ebacd`).
    body.repick
        .stepped(old & !mf::DISABLE_GRAVITY, &body.block, jumped);
    match changed {
        Some(false) => unlist(body, true, world),
        Some(true) => body.listed = true,
        None => {}
    }
}

/// `0x6eba60` on the block: `Some(false)` when gravity went off and the fall stopped,
/// `Some(true)` when gravity came on and a fall started, `None` when nothing moved.
pub(crate) fn gravity_state_changed(b: &mut MoveBlock) -> Option<bool> {
    let falling_path = b
        .live_spline()
        .is_some_and(|f| f & benilla_movement::spline::FALLS != 0);
    if !falling_path && b.gravity_off() {
        b.stop_falling();
        b.apply_pending();
        Some(false)
    } else {
        b.start_falling_unless_free().then_some(true)
    }
}

/// How far under a rooted unit's create the ground may lie and still take it (`0x9e8d84`).
const SNAP_REACH: f32 = 0.2;

/// `0x75efe0`: a rooted unit with ground within [`SNAP_REACH`] under it is put on that ground,
/// and its floor normal is set from the facets its box then reaches (`0x75ee60`). Whether the
/// world answered.
fn snap_to_ground(b: &mut MoveBlock, world: &mut dyn FacetSource) -> bool {
    use benilla_movement::world::fill_facets_in;
    if b.flags & mf::ROOT == 0 {
        return true;
    }
    // `0x75f01d`: the query without `0x100000`.
    let flags = benilla_movement::query::collides_with(b, &Mover::default()) & !0x0010_0000;
    let p = b.position;
    let low = MVec3::new(p.x, p.y, p.z - SNAP_REACH);
    let (mut facets, mut ids) = (Vec::new(), Vec::new());
    if !fill_facets_in(world, &Bounds::new(low, p), flags, &mut facets, &mut ids) {
        return false;
    }
    let Some(z) = first_hit(&facets, p, low) else {
        return true;
    };
    b.position.z = z;
    let held = benilla_movement::gather::body_box(b, b.position);
    if fill_facets_in(world, &held, flags, &mut facets, &mut ids) {
        benilla_movement::ground::settle_floor_normal(b, &facets);
    }
    true
}

/// The height where the segment from `from` down to `to` first meets a facet, if it does.
fn first_hit(facets: &[Facet], from: MVec3, to: MVec3) -> Option<f32> {
    let v = |p: MVec3| Vec3::new(p.x, p.y, p.z);
    let (a, b) = (v(from), v(to));
    let mut best: Option<f32> = None;
    for f in facets {
        let n = v(f.plane.n);
        let (da, db) = (n.dot(a) + f.plane.d, n.dot(b) + f.plane.d);
        if da * db > 0.0 || da == db {
            continue;
        }
        let t = da / (da - db);
        let hit = a + (b - a) * t;
        let [p0, p1, p2] = f.v.map(v);
        let inside = [(p0, p1), (p1, p2), (p2, p0)]
            .iter()
            .map(|&(e0, e1)| (e1 - e0).cross(hit - e0).dot(n))
            .fold((true, true), |(pos, neg), s| {
                (pos && s >= 0.0, neg && s <= 0.0)
            });
        if (inside.0 || inside.1) && best.is_none_or(|bt| t < bt) {
            best = Some(t);
        }
    }
    best.map(|t| a.z + (b.z - a.z) * t)
}

/// The path flag that turns the flyer test's path legs off (`0x71c6cd`).
const NOT_A_SPLINE: u32 = 0x400;
/// The second flag word's bit the flyer test reads (`0x71c6f2`).
const FLAGS2_FLYER: u16 = 0x4;

/// `0x71c6c0`: a flying path, or a body that hovers, has gravity off or the second word's `0x4`; a
/// falling path asks only the hover.
fn flyer_or_hoverer(b: &MoveBlock, path_flags: u32) -> bool {
    if path_flags & NOT_A_SPLINE == 0 {
        if path_flags & FALLS != 0 {
            return b.flags & mf::HOVER != 0;
        }
        if path_flags & FLIES != 0 {
            return true;
        }
    }
    b.flags2 & FLAGS2_FLYER != 0 || b.flags & (mf::DISABLE_GRAVITY | mf::HOVER) != 0
}

/// `0x73b019`-`0x73b033`: the liquid at the path's end reaches the end's height once half the
/// stand height is taken off and 0.1 added (`0x9e2ec4`, `0xa349f0`); NaN reads dry.
fn drowns_at(surface_z: f32, stand_height: f32, end_z: f32) -> bool {
    let line = f64::from(surface_z) - f64::from(stand_height) * 0.5 + f64::from(0.1f32);
    line >= f64::from(end_z)
}

/// Keeps [`SplineDrowns`](crate::units::creature_anim::SplineDrowns) on each body whose death plays
/// Drown by `0x73af80`'s flyer leg: it has a path (`0x73afba`), passes the flyer test, and liquid
/// at the path's end (`0x716110`, `0x77f360`) lies deep over it for its stand height (`0x717ad0`).
#[allow(clippy::type_complexity)]
pub(in crate::net) fn mark_spline_drowns(
    mut commands: Commands,
    creatures: Option<Res<crate::units::entities::Creatures>>,
    world: benilla_world::world_point::WorldPoint,
    bodies: Query<(
        Entity,
        &UnitBody,
        &benilla_session::net::NetEntity,
        Option<&crate::units::entities::model_scale::ModelScale>,
        Has<crate::units::creature_anim::SplineDrowns>,
    )>,
) {
    for (e, body, net, model, marked) in &bodies {
        let drowns = body.path.as_ref().is_some_and(|p| {
            // A deck path's end is in the deck's frame, which names no water.
            if body.deck.is_some() || !flyer_or_hoverer(&body.block, p.flags) {
                return false;
            }
            let d = p.destination;
            let Some(hit) = world.liquid_at_point([d.x, d.y, d.z]) else {
                return false;
            };
            // No model data stands at 0 (`0x717b09`).
            let raw = creatures
                .as_deref()
                .zip(net.display_id)
                .and_then(|(c, id)| c.stand_height(id))
                .unwrap_or(0.0);
            let h = raw * crate::units::entities::model_scale::true_scale(net, model);
            drowns_at(hit.surface_z, h, d.z)
        });
        if drowns && !marked {
            commands
                .entity(e)
                .try_insert(crate::units::creature_anim::SplineDrowns);
        } else if !drowns && marked {
            commands
                .entity(e)
                .try_remove::<crate::units::creature_anim::SplineDrowns>();
        }
    }
}

/// The ms clock the bodies run on: real time, as the relayed players'.
fn clock_ms(time: &Time<Real>) -> u32 {
    (time.elapsed_secs_f64() * 1000.0) as u32
}

/// The clock a monster move starts its path at.
pub(crate) fn now_ms(time: &Time<Real>) -> u32 {
    clock_ms(time)
}

/// `WOW_BODY_COST=1`: the bodies' cost per frame.
fn cost_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_BODY_COST").is_some())
}

/// The creature entry the `bdy` trace follows every frame (`WOW_BODY_TRACE=<entry>`); unset
/// follows every moved body.
fn traced_entry() -> Option<u32> {
    static ID: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *ID.get_or_init(|| std::env::var("WOW_BODY_TRACE").ok()?.trim().parse().ok())
}

/// A creature guid's entry (bits 24..48).
fn entry_of(guid: u64) -> u32 {
    ((guid >> 24) & 0xff_ffff) as u32
}

/// Holds a body whose frame's gather failed where it was `before`, with the re-picks it had then.
/// Deviation, the maintainer's call: 12340 moves the body uncollided (`0x75d3c0`). A path that ran
/// out in the frame keeps its end and stop (`0x6eb0f8`), so it lands once.
fn hold_unloaded(body: &mut UnitBody, before: MoveBlock, was_live: bool, repicks: Repicks) {
    if was_live && !body.path_live() {
        return;
    }
    (body.block, body.repick) = (before, repicks);
    if let Some(p) = &body.path {
        p.sync(&mut body.block);
    }
}

/// Moves every listed body through the frame's update (`0x6f13e0`, which walks the movers list),
/// from the last frame's time to this one's, and draws it where its block is. A body is moved with
/// collision only when drawn since its last move; a frame whose gather failed holds it where it
/// was. One aboard a GameObject transport moves in that one's frame as this frame has it, its unit's
/// tail kept beside it, and holds while its transport is not streamed.
#[allow(clippy::type_complexity)]
pub(in crate::net) fn move_spline_units(
    time: Res<Time<Real>>,
    mut commands: Commands,
    facets: benilla_world::terrain_stream::WorldFacets,
    index: Res<benilla_session::net::GuidIndex>,
    targets: Query<&GlobalTransform>,
    children: Query<&Children>,
    parts: Query<&ViewVisibility, With<benilla_world::model_render::ModelPart>>,
    scene: benilla_world::scene_draw::SceneShown,
    mut last_frame: Local<Option<u32>>,
    tiers: Query<(
        Option<&crate::units::creature_anim::SplineTier>,
        Option<&benilla_assets::ModelAnimations>,
    )>,
    mut q: Query<
        (
            Entity,
            &mut Transform,
            &mut UnitBody,
            Option<&benilla_session::net::UnitSpeeds>,
            Option<&benilla_session::net::ObjectStore>,
            Option<&crate::units::entities::CollisionHeight>,
            Option<&crate::units::entities::CollisionRadius>,
            Option<&benilla_session::net::Guid>,
            Option<&Spline>,
            Option<&mut TransportRider>,
            &mut super::MoveEventCue,
        ),
        (
            Without<benilla_session::net::ActiveMover>,
            Without<crate::game_world::transport::Transport>,
        ),
    >,
    decks: Query<(&Transform, &GlobalTransform), With<crate::game_world::transport::Transport>>,
) {
    let now = clock_ms(&time);
    let Some(last) = last_frame.replace(now) else {
        return;
    };
    let t0 = cost_enabled().then(std::time::Instant::now);
    let tracing = benilla_assets::trace::enabled_for("bdy");
    let applies = crate::player::unit_applies_on();
    let (mut moved, mut total) = (0u32, 0u32);
    let target = |g: u64| {
        index.0.get(&g).and_then(|&e| targets.get(e).ok()).map(|t| {
            let [x, y, z] = bevy_to_wow(t.translation());
            MVec3::new(x, y, z)
        })
    };
    for (e, mut t, mut body, speeds, store, height, radius, guid, spline, mut tail, mut cue) in
        &mut q
    {
        total += 1;
        let body = &mut *body;
        // The target as last drawn, seen from the deck as last drawn.
        let mut drawn_deck = None;
        if let Some(r) = &tail {
            let deck = index
                .0
                .get(&r.transport_guid)
                .filter(|_| r.transport_guid == body.block.transport)
                .and_then(|&d| decks.get(d).ok());
            let Some((posed, last)) = deck else {
                tell(&mut body.repick, &mut cue);
                continue;
            };
            body.stand_as(r);
            body.deck = Some(world_object_matrix(posed));
            drawn_deck = Some(affine_inverse(&world_object_matrix(
                &last.compute_transform(),
            )));
        } else if body.block.transport != 0 {
            // Something else took the unit off: it stands where it is drawn, its deck's path over.
            unlist(body, true, &mut facets.source());
            body.off_transport(t.translation, super::yaw_of(t.rotation));
        } else if body.wrote.is_some_and(|w| w != t.translation) {
            body.relocate(t.translation);
        }
        let target = |g: u64| {
            let p = target(g)?;
            Some(drawn_deck.as_ref().map_or(p, |m| transform(p, m)))
        };
        if body.snap_owed {
            let b = &mut body.block;
            b.collision_height = height.copied().unwrap_or_default().0;
            b.collision_radius = radius.map_or(1.0 / 3.0, |r| r.0);
            body.snap_owed = !snap_to_ground(b, &mut facets.source());
        }
        let mut out = Moved::default();
        let mut failed = false;
        let mut drew = false;
        let before = body.block;
        let (was_live, repicks_before) = (body.path_live(), body.repick);
        let stepped = body.listed;
        if stepped {
            moved += 1;
            body.walked = true;
            if let Some(s) = speeds {
                take_speeds(&mut body.block, &s.0);
            }
            {
                let b = &mut body.block;
                b.collision_height = height.copied().unwrap_or_default().0;
                b.collision_radius = radius.map_or(1.0 / 3.0, |r| r.0);
                let scale = store.and_then(|s| s.0.object_scale_x()).unwrap_or(1.0);
                b.step_height = scale.max(1.0);
                // `UNIT_FIELD_HOVERHEIGHT` as is (`0x71ca3f`).
                b.hover_height = store.map_or(0.0, |s| s.0.unit_hover_height());
            }
            // The cull's bit (`0x4f9f70`): any part of the model drawn by the last render.
            // One the last cull left out has none, and is not searched.
            body.drawn = scene.kept(e)
                && children
                    .iter_descendants(e)
                    .any(|c| parts.get(c).is_ok_and(|v| v.get()))
                // A deck whose model is not read yet has no floor to walk, so it moves uncollided.
                && (tail.is_none()
                    || facets.map().object_solid(body.block.transport).is_some());
            drew = body.drawn;
            if let Some((tier, effect)) = body.tier_owed.take() {
                // `0x73d157` -> `0x73af00`: a tier set with no effect delay plays at once.
                if settle_landing(body, e, tier, effect, store, &tiers) {
                    out.tier = Some(tier);
                }
            }
            let mut source = facets.source();
            let mut world = Watched {
                world: &mut source,
                failed: false,
            };
            {
                let UnitBody {
                    block,
                    path,
                    lists,
                    drawn,
                    repick,
                    deck,
                    ..
                } = body;
                let g = guid.map_or(0, |g| g.0);
                let mut unit = PathUnit {
                    path,
                    drawn: *drawn,
                    target: &target,
                    out: &mut out,
                    repick,
                    traced: (applies && traced_entry().is_none_or(|id| entry_of(g) == id))
                        .then_some(g),
                    noted: String::new(),
                };
                Resolve {
                    block,
                    lists,
                    gather: Gather {
                        mover: Mover::default(),
                        transport: *deck,
                        world: &mut world,
                    },
                    unit: &mut unit,
                }
                .update(now, last);
            }
            failed = world.failed;
            if failed {
                hold_unloaded(body, before, was_live, repicks_before);
            }
            if out.ended {
                unlist(body, true, world.world);
            }
            // `0x6f0c11`: the drawn bit clears after the move.
            body.drawn = false;
            if let Some(tier) = out.tier {
                let duration_ms = body.path.as_ref().map_or(0, |p| p.duration_ms);
                commands
                    .entity(e)
                    .try_insert(crate::units::creature_anim::PendingSplineTier {
                        tier,
                        start_ms: 0,
                        duration_ms,
                        since: std::time::Instant::now(),
                        timed: true,
                    });
            }
        }
        let translation = body.world_position();
        if t.translation != translation {
            t.translation = translation;
        }
        body.wrote = tail.is_none().then_some(translation);
        tell(&mut body.repick, &mut cue);
        let live = body.path.as_ref().is_some_and(Path::live);
        let facing = body.block.facing + body.deck_yaw();
        let b = &body.block;
        if let Some(r) = tail.as_mut().filter(|_| stepped) {
            r.local_pos = [b.position.x, b.position.y, b.position.z];
            r.local_orientation = b.facing;
        }
        if spline.is_some() {
            if live {
                // `0x71fd80`: a swimmer or flyer pitches; a flying path's bank is the floor
                // normal's, which the tilt draws.
                let pitch = if b.flags & (mf::SWIMMING | mf::FLYING) != 0 {
                    b.pitch
                } else {
                    0.0
                };
                let rotation = Quat::from_rotation_y(facing) * Quat::from_rotation_x(pitch);
                if t.rotation != rotation {
                    t.rotation = rotation;
                }
            } else {
                // The path stopped: the body stands level, its raw facing the display's goal.
                let level = Quat::from_rotation_y(facing);
                if t.rotation != level {
                    t.rotation = level;
                }
                let mut unit = commands.entity(e);
                unit.try_remove::<Spline>();
                // Aboard, the goal is the tail's facing.
                if tail.is_none() {
                    unit.try_insert(super::facing::WalkEndFacing(MonsterMoveFacing::Angle(
                        facing,
                    )));
                }
            }
        }
        // A followed entry is traced listed or not; otherwise only a moved body.
        if tracing && (stepped || traced_entry().is_some()) {
            let g = guid.map_or(0, |g| g.0);
            if traced_entry().is_none_or(|id| entry_of(g) == id) {
                trace_body(g, body, before.position, drew, failed, &out);
            }
        }
    }
    if let Some(t0) = t0 {
        eprintln!(
            "[body-cost] bodies={total} moved={moved} ms={:.3}",
            t0.elapsed().as_secs_f32() * 1000.0
        );
    }
}

/// Tells the cue what the body's moves ran, once.
fn tell(repick: &mut Repicks, cue: &mut super::MoveEventCue) {
    if let Some(told) = repick.take() {
        cue.tell(told);
    }
}

/// An animation path's tier, its landing started late enough that the model's FlyToGround ends
/// on the path's end (`0x73d0e0`), then set (`0x73d157`); whether it starts at once.
fn settle_landing(
    body: &mut UnitBody,
    e: Entity,
    tier: u8,
    effect: u32,
    store: Option<&benilla_session::net::ObjectStore>,
    tiers: &Query<(
        Option<&crate::units::creature_anim::SplineTier>,
        Option<&benilla_assets::ModelAnimations>,
    )>,
) -> bool {
    let Some(p) = body.path.as_mut() else {
        return false;
    };
    let (held, anims) = tiers.get(e).unwrap_or((None, None));
    let field = store.map_or(0, |s| s.0.unit_anim_tier());
    let cur = crate::units::creature_anim::SplineTier::effective(held, field);
    let clip_ms = crate::units::creature_anim::fly_to_ground_ms(anims);
    let effect =
        crate::units::creature_anim::landing_start(cur, tier, effect, p.duration_ms, clip_ms);
    p.set_animation(&mut body.block, tier, effect)
}

/// One `bdy` trace line per moved body per frame: its transport, where it was and is in that
/// one's frame, its flags, its floor normal, its path's clock, and whether it was drawn, held or
/// listed after.
fn trace_body(guid: u64, body: &UnitBody, from: MVec3, drew: bool, held: bool, out: &Moved) {
    let b = &body.block;
    let path = body.path.as_ref().map_or("-".to_string(), |p| {
        format!(
            "{:#x}@{}/{}{}",
            p.flags,
            p.elapsed_ms,
            p.duration_ms,
            if p.live() { "" } else { " done" }
        )
    });
    benilla_assets::trace::line(
        "bdy",
        &format!(
            "{guid:#x} on={:#x} pos=[{:.3},{:.3},{:.3}] dz={:+.3} flags={:#x} fn=[{:.3},{:.3},{:.3}] path={path}{}{}{}{}{}",
            b.transport,
            b.position.x,
            b.position.y,
            b.position.z,
            b.position.z - from.z,
            b.flags,
            b.floor_normal.x,
            b.floor_normal.y,
            b.floor_normal.z,
            if drew { " drawn" } else { "" },
            if held { " HELD" } else { "" },
            if body.listed { "" } else { " unlisted" },
            if out.jumped { " jumped" } else { "" },
            out.tier.map_or(String::new(), |t| format!(" tier={t}")),
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_movement::math::Plane;

    /// A floor at height zero under everything.
    fn floor(_: &Bounds, _: &Bounds, _: u32, f: &mut Vec<Facet>, i: &mut Vec<u64>) -> bool {
        f.push(Facet {
            plane: Plane::new(MVec3::new(0.0, 0.0, 1.0), 0.0),
            v: [
                MVec3::new(-1000.0, -1000.0, 0.0),
                MVec3::new(1000.0, -1000.0, 0.0),
                MVec3::new(0.0, 1000.0, 0.0),
            ],
        });
        i.push(1);
        true
    }

    fn speeds() -> MoveSpeeds {
        MoveSpeeds {
            walk: 2.5,
            run: 7.0,
            run_back: 4.5,
            swim: 4.7,
            swim_back: 2.5,
            flight: 7.0,
            flight_back: 4.5,
            turn_rate: std::f32::consts::PI,
            pitch_rate: std::f32::consts::PI,
        }
    }

    fn body_at(z: f32, flags: u32) -> UnitBody {
        let mut body = UnitBody::created([0.0, 0.0, z], 0.0, flags, 0, 0.0, &speeds(), None, 0);
        body.block.collision_height = 2.0;
        body.block.collision_radius = 0.5;
        body.block.step_height = 1.0;
        body
    }

    /// One frame of `body` from `last` to `now` over the floor, drawn or not, as the system runs it.
    fn step(body: &mut UnitBody, last: u32, now: u32, drawn: bool) -> Moved {
        step_over(body, last, now, drawn, &mut floor)
    }

    /// [`step`] over `source`, a failed gather held as the system holds it.
    fn step_over(
        body: &mut UnitBody,
        last: u32,
        now: u32,
        drawn: bool,
        source: &mut dyn FacetSource,
    ) -> Moved {
        let mut out = Moved::default();
        let none = |_: u64| None;
        let mut world = Watched {
            world: source,
            failed: false,
        };
        let (before, was_live, repicks) = (body.block, body.path_live(), body.repick);
        {
            let UnitBody {
                block,
                path,
                lists,
                repick,
                ..
            } = body;
            let mut unit = PathUnit {
                path,
                drawn,
                target: &none,
                out: &mut out,
                repick,
                traced: None,
                noted: String::new(),
            };
            Resolve {
                block,
                lists,
                gather: Gather {
                    mover: Mover::default(),
                    transport: None,
                    world: &mut world,
                },
                unit: &mut unit,
            }
            .update(now, last);
        }
        if world.failed {
            hold_unloaded(body, before, was_live, repicks);
        }
        if out.ended {
            unlist(body, true, &mut world);
        }
        out
    }

    /// A still unit is listed by its create's fall (`0x6f1520`) and leaves the list once it lands
    /// on the floor (`0x6f0b78`).
    #[test]
    fn a_still_unit_falls_to_the_floor_and_leaves_the_list() {
        let mut body = body_at(0.5, 0);
        assert!(body.listed && body.block.flags & mf::FALLING != 0);
        let mut t = 0;
        while body.listed && t < 5000 {
            step(&mut body, t, t + 20, true);
            t += 20;
        }
        assert!(!body.listed, "landed and unlisted");
        assert!(
            body.block.position.z.abs() < 1e-3,
            "{:?}",
            body.block.position
        );
    }

    /// A unit with gravity off keeps the Z it was created at: no fall, no list.
    #[test]
    fn a_gravity_off_unit_keeps_its_height() {
        let body = body_at(5.0, mf::DISABLE_GRAVITY);
        assert!(!body.listed);
        assert_eq!(body.block.position.z, 5.0);
    }

    /// A ground path runs the body along its points over its duration and leaves it, stopped, at
    /// the end, off the list.
    #[test]
    fn a_monster_move_walks_its_path_and_stops_at_the_end() {
        let mut body = body_at(0.0, 0);
        body.listed = false;
        body.block.flags = 0;
        let mut world = floor;
        monster_move(
            &mut body,
            [0.0, 0.0, 0.0],
            1,
            false,
            0,
            1000,
            &[[5.0, 0.0, 0.0]],
            MonsterMoveFacing::Angle(1.0),
            None,
            None,
            0,
            |_| None,
            &mut world,
        );
        assert!(body.listed);
        assert!(body.path.as_ref().is_some_and(Path::live));
        let mut t = 0;
        while t < 1500 {
            step(&mut body, t, t + 20, true);
            t += 20;
        }
        assert!(!body.listed);
        assert!(
            (body.block.position.x - 5.0).abs() < 1e-3,
            "{:?}",
            body.block.position
        );
        assert_eq!(body.block.facing, 1.0, "the final angle");
        assert!(body.path.as_ref().is_some_and(|p| !p.live()));
    }

    /// Each move clears the tier-started bit (`0x73c952`): a take-off's tier set at once does not
    /// keep a later landing's delayed tier from firing once its path passes the effect start.
    #[test]
    fn a_later_paths_delayed_tier_fires_after_an_immediate_one() {
        let mut body = body_at(0.0, mf::DISABLE_GRAVITY);
        let mut world = floor;
        let mut fired = Vec::new();
        for (from, to, tier, effect) in [(0.0, 10.0, 2u8, 0u32), (10.0, 0.0, 0, 300)] {
            monster_move(
                &mut body,
                [0.0, 0.0, from],
                1,
                false,
                ANIMATION,
                1000,
                &[[0.0, 0.0, to]],
                MonsterMoveFacing::Angle(1.0),
                None,
                Some((tier, effect)),
                0,
                |_| None,
                &mut world,
            );
            let (tier, effect) = body
                .tier_owed
                .take()
                .expect("an animation path owes its tier");
            let b = &mut body.block;
            if body
                .path
                .as_mut()
                .expect("started")
                .set_animation(b, tier, effect)
            {
                fired.push((tier, 0));
            }
            let mut t = 0;
            while t < 1200 {
                if let Some(tier) = step(&mut body, t, t + 20, false).tier {
                    fired.push((tier, t + 20));
                }
                t += 20;
            }
        }
        assert_eq!(fired, [(2, 0), (0, 320)]);
    }

    /// A path across a step the curve cuts under keeps the body on the floor when drawn, and on
    /// the curve when not (`0x6e9e20`).
    #[test]
    fn a_drawn_path_collides_and_an_undrawn_one_follows_the_curve() {
        for drawn in [true, false] {
            let mut body = body_at(0.0, 0);
            body.listed = false;
            body.block.flags = 0;
            let mut world = floor;
            // A chord dipping a yard under the floor at its middle.
            monster_move(
                &mut body,
                [0.0, 0.0, 0.0],
                1,
                false,
                0,
                2000,
                &[[5.0, 0.0, -1.0], [10.0, 0.0, 0.0]],
                MonsterMoveFacing::None,
                None,
                None,
                0,
                |_| None,
                &mut world,
            );
            let mut lowest = f32::MAX;
            let mut t = 0;
            while t < 900 {
                step(&mut body, t, t + 20, drawn);
                lowest = lowest.min(body.block.position.z);
                t += 20;
            }
            if drawn {
                assert!(lowest > -0.05, "on the floor, {lowest}");
            } else {
                assert!(lowest < -0.5, "on the curve, {lowest}");
            }
        }
    }

    /// A stop beside the body ends its path where it is; a far stop puts it at the stop's point
    /// when 3 yd or more away (`0x73ca2a`, `0x6f11b0`).
    #[test]
    fn a_stop_ends_the_path_where_the_body_is_or_snaps_it() {
        let mut world = floor;
        let mut near = body_at(0.0, 0);
        near.block.flags = 0;
        monster_move(
            &mut near,
            [0.5, 0.0, 0.0],
            2,
            true,
            0,
            0,
            &[],
            MonsterMoveFacing::None,
            None,
            None,
            0,
            |_| None,
            &mut world,
        );
        assert_eq!(near.block.position.x, 0.0, "under 3 yd stays");
        assert!(!near.listed);
        let mut far = body_at(0.0, 0);
        far.block.flags = 0;
        far.listed = false;
        // A rooted body refuses a path and is put at its end when 3 yd off.
        far.block.flags = mf::ROOT;
        monster_move(
            &mut far,
            [0.0, 0.0, 0.0],
            3,
            false,
            0,
            1000,
            &[[8.0, 0.0, 0.0]],
            MonsterMoveFacing::None,
            None,
            None,
            0,
            |_| None,
            &mut world,
        );
        assert_eq!(far.block.position.x, 8.0, "a rooted path snaps to its end");
        assert!(!far.listed);
    }

    /// A monster move's flush clears the blend bits, and no other bit of the second word, whether
    /// it starts a path, stops short or takes none (`0x73c90b` -> `0x6ed7f3`); so does a spline
    /// mode's (`0x740bb4`), on a path or off one.
    #[test]
    fn a_monster_move_and_a_spline_mode_clear_the_blend_bits() {
        let mut world = floor;
        let kept = FLAGS2_FLYER | 0x20;
        for (stop, rooted) in [(false, 0), (true, 0), (false, mf::ROOT)] {
            let mut body = body_at(0.0, 0);
            body.block.flags = rooted;
            body.block.flags2 = BLENDS | kept;
            monster_move(
                &mut body,
                [0.0; 3],
                1,
                stop,
                0,
                2000,
                &[[10.0, 0.0, 0.0]],
                MonsterMoveFacing::None,
                None,
                None,
                0,
                |_| None,
                &mut world,
            );
            assert_eq!(body.block.flags2, kept, "stop {stop}, rooted {rooted:#x}");
            // The body is on a path only from the first case.
            body.block.flags2 = BLENDS | kept;
            spline_mode(&mut body, SplineMode::FeatherFall, true, &mut world);
            assert_eq!(body.block.flags2, kept, "stop {stop}, rooted {rooted:#x}");
        }
    }

    /// The spline root ends a running path at its end and takes the body off the list
    /// (`0x6eb9d0`).
    #[test]
    fn a_spline_root_snaps_a_walker_to_its_path_end() {
        let mut world = floor;
        let mut body = body_at(0.0, 0);
        body.block.flags = 0;
        body.listed = false;
        monster_move(
            &mut body,
            [0.0, 0.0, 0.0],
            1,
            false,
            0,
            2000,
            &[[10.0, 0.0, 0.0]],
            MonsterMoveFacing::None,
            None,
            None,
            0,
            |_| None,
            &mut world,
        );
        step(&mut body, 0, 100, true);
        spline_mode(&mut body, SplineMode::Root, true, &mut world);
        assert_eq!(body.block.position.x, 10.0);
        assert!(body.block.flags & mf::ROOT != 0);
        assert!(!body.listed);
    }

    /// A listed body on the ground sent `[10, 0, 0]` over 2 s by a path of `flags`, a parabola's arc
    /// from its start.
    fn sent(flags: u32, world: &mut dyn FacetSource) -> UnitBody {
        let mut body = body_at(0.0, 0);
        (body.block.flags, body.listed) = (0, false);
        monster_move(
            &mut body,
            [0.0, 0.0, 0.0],
            1,
            false,
            flags,
            2000,
            &[[10.0, 0.0, 0.0]],
            MonsterMoveFacing::None,
            Some((16.0, 0)),
            None,
            0,
            |_| None,
            world,
        );
        body
    }

    /// What `repick` told, once: whether an event, and the landing's loudness and word.
    fn told(repick: &mut Repicks) -> Option<(bool, Option<(bool, u32)>)> {
        let cue = repick.take()?;
        let landed = cue.1.landed.map(|l| (l.loud, l.flags.bits()));
        Some((cue.0 != 0, landed))
    }

    /// A path run out is told as it finishes, not before: a parabola lands loud on the stopped word
    /// (`0x6eb1cc`), any other is an event (`0x6eb1f5`).
    #[test]
    fn a_watched_paths_end_is_told_as_it_finishes() {
        for (flags, want) in [(PARABOLIC, (false, Some((true, 0)))), (0, (true, None))] {
            let mut body = sent(flags, &mut floor);
            let mut t = 0;
            while body.path.as_ref().is_some_and(Path::live) {
                assert_eq!(told(&mut body.repick), None, "{flags:#x} at {t}");
                let up = path_gait(&body).is_some_and(|p| p.arcs);
                assert_eq!(up, flags != 0, "{flags:#x} at {t}");
                step(&mut body, t, t + 100, true);
                t += 100;
                assert!(t < 5000, "ends");
            }
            assert_eq!(told(&mut body.repick), Some(want), "{flags:#x}");
            assert_eq!(path_gait(&body), None);
        }
    }

    /// A parabola that runs out over ground not in yet lands once and leaves the list
    /// (`0x6eb0f8`, `0x6f0b78`), whether or not the ground comes in later.
    #[test]
    fn a_parabola_ending_over_unloaded_ground_lands_once() {
        let mut none = |_: &Bounds, _: &Bounds, _: u32, _: &mut Vec<Facet>, _: &mut Vec<u64>| false;
        let mut body = sent(PARABOLIC, &mut floor);
        let mut landings = 0;
        for t in (0..4000).step_by(100) {
            if (1800..2500).contains(&t) {
                step_over(&mut body, t, t + 100, true, &mut none);
            } else {
                step(&mut body, t, t + 100, true);
            }
            landings += u32::from(told(&mut body.repick).is_some());
        }
        assert_eq!(landings, 1);
        assert!(!body.path_live() && !body.listed);
        assert_eq!(body.block.flags & mf::FORWARD, 0);
        assert!((body.block.position.x - 10.0).abs() < 1e-3);
    }

    /// A frame held back over ground not in yet tells nothing of the move it undoes, and keeps what
    /// was told before it.
    #[test]
    fn a_held_frame_tells_nothing_of_its_own() {
        let mut body = sent(0, &mut floor);
        let (before, mut earlier) = (body.block, Repicks::default());
        earlier.event(true);
        body.block.flags = 0;
        body.repick.stepped(mf::FALLING, &before, true);
        hold_unloaded(&mut body, before, true, earlier);
        assert_eq!(body.block.flags, before.flags);
        assert_eq!(told(&mut body.repick), Some((true, None)));
    }

    /// A root in a parabola is set at once, the path not waiting (`0x98c504`), and takes the body off
    /// the list (`0x6eba0e`), which stops the path (`0x6eafe4`) and lands it loud with no move
    /// (`0x6eae9c`); a walk rooted, or a parabola another path replaces (`0x6eb69a`), has no landing.
    #[test]
    fn a_root_in_a_parabola_lands_and_a_path_over_it_does_not() {
        for (flags, want) in [
            (PARABOLIC, Some((false, Some((true, mf::ROOT))))),
            (0, None),
        ] {
            let mut body = sent(flags, &mut floor);
            step(&mut body, 0, 100, true);
            spline_mode(&mut body, SplineMode::Root, true, &mut floor);
            assert!(body.path.as_ref().is_some_and(|p| !p.live()));
            assert_eq!(told(&mut body.repick), want, "{flags:#x}");
        }
        let mut body = sent(PARABOLIC, &mut floor);
        step(&mut body, 0, 100, true);
        monster_move(
            &mut body,
            [1.0, 0.0, 0.0],
            2,
            false,
            0,
            1000,
            &[[5.0, 0.0, 0.0]],
            MonsterMoveFacing::None,
            None,
            None,
            100,
            |_| None,
            &mut floor,
        );
        assert_eq!(told(&mut body.repick), None, "replaced");
        assert!(path_gait(&body).is_some_and(|p| !p.arcs));
    }

    /// A rooted hoverer off its height keeps its path (`0x6eafba`), in the air on it
    /// (`0x7233a6`) well past the arc's end, and lands once its hover ends.
    #[test]
    fn a_rooted_hoverer_lands_once_it_leaves_the_list() {
        let mut body = sent(PARABOLIC, &mut floor);
        body.block.hover_height = 2.0;
        body.block.flags |= mf::HOVER;
        step(&mut body, 0, 100, true);
        spline_mode(&mut body, SplineMode::Root, true, &mut floor);
        assert_eq!(told(&mut body.repick), None);
        for t in (100..4000).step_by(100) {
            step(&mut body, t, t + 100, true);
            assert!(path_gait(&body).is_some_and(|p| p.arcs), "at {t}");
            assert_eq!(told(&mut body.repick), None, "at {t}");
        }
        body.block.flags &= !mf::HOVER;
        step(&mut body, 4000, 4100, true);
        assert!(!body.listed && path_gait(&body).is_none());
        let (event, landed) = told(&mut body.repick).expect("landed");
        assert_eq!((event, landed.map(|l| l.0)), (false, Some(true)));
    }

    /// A parabolic move that snaps to its end keeps no flags to land by (`0x987113`), and a body still
    /// listed over a parabola done lands at each step's stop of it (`0x6eb222`), over no other path.
    #[test]
    fn a_done_parabola_lands_at_its_stop_and_a_snapped_one_does_not() {
        for (flags, want) in [(PARABOLIC, Some((false, Some((true, 0))))), (0, None)] {
            let mut body = sent(flags | SNAPS, &mut floor);
            assert!(path_gait(&body).is_none() && !body.listed);
            assert_eq!(told(&mut body.repick), None, "{flags:#x} snapped");
            let mut body = sent(flags, &mut floor);
            body.path.as_mut().unwrap().stop(&mut body.block);
            body.block.flags = mf::FORWARD;
            body.listed = true;
            step(&mut body, 0, 100, true);
            let want = want.map(|_| (false, Some((true, mf::FORWARD))));
            assert_eq!(told(&mut body.repick), want, "{flags:#x} done");
        }
    }

    /// A fall gravity's loss ends lands as it fell (`0x6ebafc`): one from rest quiet, a re-pick by
    /// the gravity bit alone (`0x73d33f`).
    #[test]
    fn gravity_off_lands_a_fall() {
        for (speed, loud) in [(0.0, false), (3.0, true)] {
            let mut body = body_at(5.0, 0);
            assert!(body.block.flags & mf::FALLING != 0);
            body.block.fall_velocity = speed;
            body.block.flags |= mf::DISABLE_GRAVITY;
            gravity_changed(&mut body, &mut floor);
            let found = body.repick.take().and_then(|c| c.1.landed).expect("landed");
            assert_eq!((found.loud, found.repicks), (loud, !loud));
        }
    }

    /// A hoverer stays listed until it stands at its hover height over the floor (`0x6eaf50`).
    #[test]
    fn a_hoverer_rises_to_its_height_before_leaving_the_list() {
        let mut world = floor;
        let mut body = body_at(0.0, 0);
        body.block.hover_height = 2.0;
        spline_mode(&mut body, SplineMode::Hover, true, &mut world);
        assert!(body.listed);
        let mut t = 0;
        while body.listed && t < 10_000 {
            step(&mut body, t, t + 20, true);
            t += 20;
        }
        assert!(!body.listed, "settled");
        assert!(
            (body.block.position.z - 2.0).abs() < 0.01,
            "{:?}",
            body.block.position
        );
    }

    /// A rooted unit created up to 0.2 yd over the ground is put on it; higher, or unrooted, it
    /// is not (`0x75efe0`).
    #[test]
    fn a_rooted_unit_snaps_to_ground_just_under_it() {
        for (z, flags, want) in [(0.15, mf::ROOT, 0.0), (0.3, mf::ROOT, 0.3), (0.15, 0, 0.15)] {
            let mut body = body_at(z, flags);
            assert_eq!(body.snap_owed, flags != 0);
            let mut world = floor;
            assert!(snap_to_ground(&mut body.block, &mut world));
            assert!(
                (body.block.position.z - want).abs() < 1e-6,
                "{z} {flags:#x}"
            );
        }
        let mut body = body_at(0.15, mf::ROOT);
        let mut none = |_: &Bounds, _: &Bounds, _: u32, _: &mut Vec<Facet>, _: &mut Vec<u64>| false;
        assert!(!snap_to_ground(&mut body.block, &mut none), "owed on");
    }

    /// `0x71c6c0`: a flying path, or hover, gravity off or the second word's `0x4`; a falling path
    /// asks the hover alone; a `0x400` path asks the body alone.
    #[test]
    fn the_flyer_test_reads_the_path_then_the_body() {
        let mut b = MoveBlock::default();
        assert!(flyer_or_hoverer(&b, FLIES));
        assert!(!flyer_or_hoverer(&b, FLIES | NOT_A_SPLINE));
        assert!(!flyer_or_hoverer(&b, 0));
        b.flags = mf::DISABLE_GRAVITY;
        assert!(flyer_or_hoverer(&b, 0));
        assert!(
            !flyer_or_hoverer(&b, FALLS | FLIES),
            "a falling path asks the hover"
        );
        b.flags = mf::HOVER;
        assert!(flyer_or_hoverer(&b, FALLS));
        b.flags = 0;
        b.flags2 = FLAGS2_FLYER;
        assert!(flyer_or_hoverer(&b, 0));
    }

    /// `0x73b019`: the end drowns once the surface less half the stand height, plus 0.1, reaches
    /// it; NaN is dry.
    #[test]
    fn a_path_end_drowns_under_half_the_stand_height() {
        // Surface 10, stand 4: the line is 8.1.
        assert!(drowns_at(10.0, 4.0, 8.0));
        assert!(drowns_at(10.0, 4.0, 8.05));
        assert!(!drowns_at(10.0, 4.0, 8.2));
        assert!(!drowns_at(f32::NAN, 4.0, 8.0));
        // No model data stands at 0: the end must lie under the surface plus 0.1.
        assert!(drowns_at(10.0, 0.0, 10.05));
    }

    /// A failed gather is seen by the watch.
    #[test]
    fn the_watch_sees_a_failed_gather() {
        let mut none = |_: &Bounds, _: &Bounds, _: u32, _: &mut Vec<Facet>, _: &mut Vec<u64>| false;
        let mut w = Watched {
            world: &mut none,
            failed: false,
        };
        let b = Bounds::default();
        assert!(!w.query_facets(&b, &b, 0, &mut Vec::new(), &mut Vec::new()));
        assert!(w.failed);
    }
}
