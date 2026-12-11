//! The kinematic steps the server-driven and remote movers share: ground classify, fall, the slide,
//! step-up and step-down, over avian's `MoveAndSlide` with one-sided faces (a face blocks only the
//! motion its authored winding opposes, as the reference's face test does). The player's own body
//! moves on the movement block ([`super::driven`]).

use avian3d::character_controller::move_and_slide::MoveHitData;
use avian3d::prelude::*;
use bevy::prelude::*;

use super::{
    CAPSULE_HEIGHT, CAPSULE_RADIUS, FOOT_CONE_HEIGHT, GRAVITY, GROUND_COS, SKIN_WIDTH,
    STEP_SLOPE_RATIO, STEP_SNAP_SLACK, STEP_UP_ADVANCE_PER_YARD, STEP_UP_HEIGHT,
    WATER_WALK_PITCH_FLOOR,
};

/// The trace-mask arm as a predicate: the liquid surface a server ride may stand on this frame, or
/// `None`. Its three gates, in the reference's order:
/// - `water_walking` ORs the two ADT liquid layers into the walk trace's class mask, which is the
///   whole of the flag: the surface is swept geometry at its raw Z.
/// - `!swimming`: the swim trace takes the same layers as a bound above, so the grant does not
///   eject a swimmer, who stands on the water once the depth compare ends SWIMMING under
///   `0.75·h − 1/36`. Levitate still lands a swimmer on the water: the hover grant jumps the body
///   first, clearing SWIMMING.
/// - `mover_pitch` strictly above [`WATER_WALK_PITCH_FLOOR`]: aiming lower drops the layers and
///   sinks the body into the swim, the reference's way back into the water.
pub(super) fn water_floor(
    water_walking: bool,
    swimming: bool,
    mover_pitch: f32,
    surface_y: Option<f32>,
) -> Option<f32> {
    (water_walking && !swimming && mover_pitch > WATER_WALK_PITCH_FLOOR)
        .then_some(surface_y)
        .flatten()
}

/// The body facts [`grounded_step`] cannot work out for itself, passed in by its caller.
#[derive(Clone, Copy)]
pub(crate) struct Support {
    /// The rise budget, the reference's `H` (the step-up height, `0x6e8fc0`), which also scales the
    /// certify reach: [`STEP_UP_HEIGHT`] for a player body, [`super::CREATURE_STEP_UP_HEIGHT`] for
    /// a unit no client controls.
    pub(crate) rise: f32,
    /// How far above the floor the body rests: [`super::HOVER_HEIGHT`] while hovering, else 0.
    pub(crate) offset: f32,
    /// The liquid floor this frame (Bevy Y), [`water_floor`]'s answer. Liquid is queried, not
    /// swept, so every ground question asks this plane as well as the sweep, where the reference's
    /// one masked trace sees both.
    pub(crate) water: Option<f32>,
    /// The support entering the frame is a certified steep contact, the reference's `0x4000000`,
    /// which opens the step-down's deep reach.
    pub(crate) steep: bool,
    /// The feet height a climb in progress began at, the reference's `stepUpStartZ` (`+0x88`,
    /// written at `0x7620c9`): the climb never ends more than [`Self::rise`] above it (the
    /// remaining step-up height, `0x6e9520`). `None` when not climbing.
    pub(crate) step_start: Option<f32>,
}

impl Default for Support {
    /// A player body on an ordinary frame.
    fn default() -> Self {
        Self {
            rise: STEP_UP_HEIGHT,
            offset: 0.0,
            water: None,
            steep: false,
            step_start: None,
        }
    }
}

/// What one [`grounded_step`] resolved.
pub(crate) struct GroundedStep {
    /// The resolved capsule centre.
    pub(crate) center: Vec3,
    /// The walkable floor's collider the snap settled onto; `None` keeps what the caller believed.
    pub(crate) ground: Option<Entity>,
    /// The climb's start height to carry into the next frame's [`Support::step_start`]; the
    /// open-loop callers hold the server's pose instead and drop it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) step_start: Option<f32>,
    /// On a certified steep contact, the reference's `0x4000000`: riding a cone up, or following a
    /// surface down off a ledge. The caller keeps it grounded until a walkable floor takes over.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) steep_support: bool,
    /// The no-floor drop, when the snap found nothing and no ride is in progress; not in
    /// [`Self::center`]. The reference drops by it, then elects a fall, so only a mover with a fall
    /// to elect spends it. The open-loop creature and remote callers hold the server's pose
    /// instead, since spending it would ratchet them down through the world.
    pub(crate) unsupported: Option<f32>,
}

/// One grounded walk step against the world: step-up, slide, then the step-down snap. The reference
/// walks every grounded mover through one surface trace (`0x7620f0`, under the move collision
/// request `0x762e00`), so our mover, the remote dead-reckon and the creature path clamp all walk
/// through here; airborne and swimming frames do not.
pub(crate) fn grounded_step(
    world: &benilla_world::collision::WorldCollision<'_, '_>,
    capsule: &Collider,
    center: Vec3,
    horiz_vel: Vec3,
    dt: std::time::Duration,
    support: Support,
) -> GroundedStep {
    let surface_offset = support.offset;
    let cast = |from: Vec3, disp: Vec3| world.cast_mover(capsule, from, disp, SKIN_WIDTH);
    let floor = |from: Vec3, len: f32| {
        world
            .ray_body(from, Dir3::NEG_Y, len)
            .map(|h| (h.distance, h.normal.y))
    };
    let feet = center.y - CAPSULE_HEIGHT * 0.5;
    let speed = horiz_vel.length();
    let travel = speed * dt.as_secs_f32();
    // The remaining step-up height (`0x6e9520`): the rise budget less what the climb in progress
    // has already gained.
    let remaining = support
        .step_start
        .map_or(support.rise, |s| (support.rise - (feet - s)).max(0.0));
    let attempt = if speed > 1.0e-6 {
        // The look-ahead is this frame's travel; the advance is the certify reach
        // `H · 1.1917536` (`0x761c6b`), or the travel when a long frame covers more.
        step_up_along(
            &cast,
            &floor,
            center,
            horiz_vel / speed,
            travel,
            travel.max(support.rise * STEP_UP_ADVANCE_PER_YARD),
            remaining,
        )
    } else {
        StepAttempt {
            contact: None,
            distance: 0.0,
            verdict: StepVerdict::NoFace,
        }
    };
    if let Some((point, n)) = attempt.contact {
        if benilla_assets::trace::enabled_for("step") {
            let feet_y = center.y - CAPSULE_HEIGHT * 0.5;
            benilla_assets::trace::line(
                "step",
                &format!(
                    "hit ({:8.2},{:7.2},{:8.2}) h={:+.2} n=({:+.2},{:+.2},{:+.2}) {}",
                    point.x,
                    point.y,
                    point.z,
                    point.y - feet_y,
                    n.x,
                    n.y,
                    n.z,
                    attempt.verdict
                ),
            );
        }
    }
    // The regime (the collision volume build, `0x75ca80`): the reference's solid is a cone below
    // [`FOOT_CONE_HEIGHT`] and a box above it, so a certified obstacle whose blocking edge sits
    // inside the cone is ridden up the 61.6° skirt, and one above it is climbed. The certification
    // is the gate, since a wall's capsule contact also sits in the band; and the edge is measured,
    // not the certified rise, which grows with the advance.
    let ride_to = match (attempt.verdict, attempt.contact) {
        (StepVerdict::Commit { landed, .. }, Some((p, _)))
            if p.y - (center.y - CAPSULE_HEIGHT * 0.5) <= FOOT_CONE_HEIGHT =>
        {
            Some(landed.y)
        }
        _ => None,
    };
    // A certified edge above the cone is climbed, never popped: the surface trace (`0x7620f0`)
    // turns the blocked move into a vertical push (the walkable-obstacle push, `0x75e0c0`) and
    // clips every rise in the frame, the cone's ride included, to its climb budget, the travel over
    // the body radius. Short of the landing the frame only rises; the frame that reaches it clears
    // the edge by the snap slack and walks on, the snap settling the slack in the same frame.
    let budget = travel / CAPSULE_RADIUS;
    let lift = match attempt.verdict {
        StepVerdict::Commit { landed, up, .. } if ride_to.is_none() => {
            let need = landed.y - center.y;
            Some(if budget >= need {
                ((need + STEP_SNAP_SLACK).min(up), true)
            } else {
                (budget, false)
            })
        }
        _ => None,
    };
    if let Some((rise, false)) = lift {
        return GroundedStep {
            center: center + Vec3::Y * rise,
            ground: None,
            step_start: Some(support.step_start.unwrap_or(feet)),
            steep_support: true,
            unsupported: None,
        };
    }
    let lifted = lift.map(|(rise, _)| rise);
    let start = center + Vec3::Y * lifted.unwrap_or(0.0);
    let mut rode = false;
    let out = world.slide_mover(
        capsule,
        start,
        horiz_vel,
        dt,
        &MoveAndSlideConfig::default(),
        |hit| {
            if let Some(ride) = walkable_ride_velocity(**hit.normal, *hit.velocity) {
                *hit.velocity = ride;
                return MoveAndSlideHitResponse::Accept;
            }
            // The skirt, on a certified low edge only, up to the certification's landing height;
            // the snap takes back any overshoot.
            if ride_to.is_some_and(|ceiling| hit.position.y < ceiling) {
                if let Some(up) = foot_cone_ride(**hit.normal, *hit.velocity) {
                    *hit.velocity = up;
                    rode = true;
                    return MoveAndSlideHitResponse::Accept;
                }
            }
            if let Some(followed) = steep_contact_shear(**hit.normal, *hit.velocity) {
                *hit.velocity = followed;
            }
            MoveAndSlideHitResponse::Accept
        },
    );
    let mut slid = out.position;
    if rode {
        // The ride ends at its certified landing, a frame's budget at a time.
        let ceiling = ride_to.map_or(f32::MAX, |c| c + STEP_SNAP_SLACK);
        slid.y = slid.y.min(start.y + budget).min(ceiling.max(start.y));
    }
    // The step-down snap, the surface trace's settle (`0x7620f0`, `distance · 1.849399`): it
    // reaches `travel · slope + slack` below, plus `H` on a steep support or a climb, plus the
    // hover offset, and settles only onto a walkable floor. A deeper drop is a fall, and a body at
    // rest reaches only the slack, so it falls instead of being pulled down.
    let d = slid - start;
    let reach = d.x.hypot(d.z) * STEP_SLOPE_RATIO
        + STEP_SNAP_SLACK
        + if support.steep || lifted.is_some() {
            support.rise
        } else {
            0.0
        }
        + surface_offset;
    let hit = cast(slid, Vec3::NEG_Y * reach);
    // The water is one more candidate within the same reach, flat, nearest wins, as in the
    // reference's one masked trace; with no entity it keeps the caller's support.
    let water = support.water.and_then(|s| {
        let d = slid.y - CAPSULE_HEIGHT * 0.5 - s;
        (d <= reach).then_some(d.max(0.0))
    });
    let floor = match (hit, water) {
        (Some(h), Some(w)) if w < h.distance => Some((w, 1.0, None)),
        (Some(h), _) => Some((h.distance, h.normal1.y, Some(h.entity))),
        (None, Some(w)) => Some((w, 1.0, None)),
        (None, None) => None,
    };
    let mut ground = None;
    let mut steep_support = false;
    let mut unsupported = None;
    // A ride's height is earned. The reference's cone rests on the edge it climbs, but our capsule
    // hangs clear of a vertical riser and the snap would find the floor it is leaving, so mid-ride
    // only a floor above the ride's start may end it.
    let ride_rise = (slid.y - start.y).max(0.0);
    // The descent is capped at a cone's worth a frame, which the reference's finalize is not: it
    // descends the whole sweep before classifying, but its foot cone keeps the skirt on the edge,
    // so each sweep is short and the descent comes out at the cone's slope. Our capsule hangs clear
    // and would spend the whole drop at once; the cap ports the cone's effect. A steep landing
    // stays grounded with the steep bit set, as the reference's multipass returns, and the deep
    // reach keeps the ground in sight.
    let cone_reach = d.x.hypot(d.z) * STEP_SLOPE_RATIO + STEP_SNAP_SLACK;
    if let Some((distance, normal_y, entity)) = floor {
        let drop = (distance - surface_offset).max(0.0);
        let walkable = normal_y >= GROUND_COS;
        if !(rode && walkable && drop >= ride_rise) {
            slid.y -= drop.min(cone_reach);
            if drop > cone_reach {
                // Further down than a cone's worth but in sight: a step-down in progress, so stay
                // grounded with the deep reach open and finish it over the next frames.
                steep_support = true;
            } else if walkable {
                ground = entity;
            } else {
                // Support is earned by descending, not by touching: within reach alone would perch
                // a motionless body on a steep bank.
                steep_support = drop > STEP_SNAP_SLACK;
            }
        }
    } else if !rode {
        // Nothing in sight: the reference still descends the whole sweep, then elects a fall.
        // Measured here under the same cap, and spent only by a caller with a fall to elect; a
        // ride is exempt, since mid-ride the body hangs clear by design.
        unsupported = Some((reach - surface_offset).max(0.0).min(cone_reach));
    }
    // A ride or a climb that found no walkable floor is held up by the edge it climbs.
    let steep_support = ((rode || lifted.is_some()) && ground.is_none()) || steep_support;
    GroundedStep {
        center: slid,
        // A walkable floor ends the climb (`0x75d1c0`, the surface trace's settle), as does any
        // frame that is no longer held up by the edge.
        step_start: (steep_support && ground.is_none() && (rode || lifted.is_some()))
            .then(|| support.step_start.unwrap_or(feet)),
        steep_support,
        ground,
        unsupported,
    }
}

/// One frame of the fall, exactly: the end-of-step vertical speed and the mean speed to move at,
/// whose `mean · dt` is the closed form `v₀·dt − ½g·dt²`. The reference evaluates its arc in closed
/// form from the launch every substep (`+0x84 − D(+0x80)`, `0x987050`), so it cannot drift with
/// the frame rate, and nor can this. A step reaching terminal partway is split at `t_c`, since a
/// clamped mean would under-move it.
pub(crate) fn fall_step(v0: f32, dt: f32, terminal: f32) -> (f32, f32) {
    let unclamped = v0 - GRAVITY * dt;
    if unclamped >= -terminal {
        // Wholly inside the clamp: the mean of the endpoints, exact.
        return (unclamped, 0.5 * (v0 + unclamped));
    }
    if v0 <= -terminal {
        // At terminal for the whole step: constant velocity (`0x986e10` holds it).
        return (-terminal, -terminal);
    }
    // The clamp engages partway: accelerate for `t_c`, then coast the remainder.
    let t_c = (v0 + terminal) / GRAVITY;
    let displacement = 0.5 * (v0 - terminal) * t_c - terminal * (dt - t_c);
    (-terminal, displacement / dt)
}

/// One airborne step against the world: the arc's slide alone, with steep faces sheared
/// ([`steep_contact_shear`]); gravity owns the height and the next ground probe the landing.
/// Shared with the remote dead-reckon's arcs ([`crate::net::motion::remote`]).
/// The most movement one frame runs (`0x6f0a12`); only a spline, on absolute time, takes the gap.
pub(crate) const MAX_MOVE_STEP: std::time::Duration = std::time::Duration::from_millis(250);

/// This frame's movement step, under [`MAX_MOVE_STEP`].
pub(crate) fn move_step<T: Default>(time: &Time<T>) -> std::time::Duration {
    time.delta().min(MAX_MOVE_STEP)
}

#[cfg(test)]
#[test]
fn a_long_frame_moves_at_most_the_last_250_ms() {
    let mut time = Time::<()>::default();
    time.advance_by(std::time::Duration::from_millis(16));
    assert_eq!(move_step(&time), std::time::Duration::from_millis(16));
    time.advance_by(std::time::Duration::from_secs(4));
    assert_eq!(move_step(&time), MAX_MOVE_STEP);
}

pub(crate) fn airborne_step(
    world: &benilla_world::collision::WorldCollision<'_, '_>,
    capsule: &Collider,
    center: Vec3,
    velocity: Vec3,
    dt: std::time::Duration,
) -> Vec3 {
    world
        .slide_mover(
            capsule,
            center,
            velocity,
            dt,
            &MoveAndSlideConfig::default(),
            |hit| {
                // A wall met in the air pushes out horizontally alone (`0x75e9c0`).
                if let Some(followed) = steep_contact_shear(**hit.normal, *hit.velocity) {
                    *hit.velocity = followed;
                }
                MoveAndSlideHitResponse::Accept
            },
        )
        .position
}

/// The overhang line, just below zero: an axis-aligned wall's normal has `y = ±0` by rounding, and
/// both signs must read as a wall.
const OVERHANG_EPS: f32 = -1.0e-4;

/// A face the mover meets side-on: too steep to stand on, not a ceiling.
fn is_steep_face(ny: f32) -> bool {
    (OVERHANG_EPS..GROUND_COS).contains(&ny)
}

/// The ride up a walkable slope: keep the horizontal velocity and set the vertical so the motion
/// lies in the plane. The reference's walk step is a horizontal distance, so no walkable slope
/// slows or bends it, where a plane clip would cut it to `h·cos²θ`.
fn walkable_ride_velocity(n: Vec3, v: Vec3) -> Option<Vec3> {
    if n.y < GROUND_COS || v.dot(n) >= 0.0 {
        return None;
    }
    // `n.y ≥ cos 50°` keeps the division safe; a prior facet's vertical is replaced, not stacked.
    Some(Vec3::new(v.x, -(v.x * n.x + v.z * n.z) / n.y, v.z))
}

/// The foot cone's ride: the reference's solid is a box over a cone whose bevels rise
/// `radius · 1.8494` from the foot (`0x75c8f0`), so a low edge meets the skirt and the slide runs
/// the body up it. The lift is the reference's `1.8494 · cosθ · len`, the closing speed times the
/// slope, and it sets the vertical rather than adding to it. Whether the body may climb at all is
/// the caller's certification, since a tall wall's contact sits in the cone band too.
fn foot_cone_ride(n: Vec3, v: Vec3) -> Option<Vec3> {
    if !is_steep_face(n.y) {
        return None;
    }
    // Steepness bounds the horizontal part below by sin 50°, so the normalize is safe.
    let h = Vec3::new(n.x, 0.0, n.z).normalize();
    let into = -(v.x * h.x + v.z * h.z);
    if into <= 0.0 {
        return None;
    }
    Some(Vec3::new(v.x, into * STEP_SLOPE_RATIO, v.z))
}

/// The steep-contact response: a horizontal push-out, the descent untouched. The reference's
/// blocking push writes only an x/y push-out along the normal's horizontal part, which the surface
/// trace adds to `Δx`/`Δy` alone, so `v' = v − (v·n)/|n_h|² · n_h`. No contact can add lift, and a
/// fall along a steep face keeps its full rate, sliding down it faster than an orthogonal clip
/// would. [`is_steep_face`] bounds `|n_h|` below by `sin 50°`, so the reference's degeneracy guard
/// is not needed.
fn steep_contact_shear(n: Vec3, v: Vec3) -> Option<Vec3> {
    if !is_steep_face(n.y) {
        return None;
    }
    let vn = v.dot(n);
    // A contact the motion is leaving is not this response's business.
    if vn >= 0.0 {
        return None;
    }
    let h = Vec3::new(n.x, 0.0, n.z);
    Some(v - (vn / h.length_squared()) * h)
}

/// What one step-up attempt decided; [`super::step_probe`] reads it back off each rung it tries.
#[derive(Clone, Copy, Debug)]
pub(crate) enum StepVerdict {
    /// Nothing steep and opposing within the look-ahead: not a step-up frame.
    NoFace,
    /// The rise found no headroom above the capsule.
    NoHeadroom,
    /// The settle probe found no floor at all under the advanced point.
    NoFloor { up: f32, fwd: f32 },
    /// The settle found a floor, but one too steep to stand on (`ny` under [`GROUND_COS`]).
    SteepFloor {
        up: f32,
        fwd: f32,
        dist: f32,
        ny: f32,
    },
    /// The maneuver gained no height (a graze, a too-tall wall, a pinch's gap floor): the plain
    /// slide keeps the frame.
    NetZero {
        up: f32,
        fwd: f32,
        dist: f32,
        ny: f32,
        dy: f32,
    },
    /// Certified: the obstacle can be cleared, by a ride or a pop of `up` ([`grounded_step`]).
    /// `landed` is the settle's floor a full advance downrange, for the trace only.
    Commit {
        landed: Vec3,
        up: f32,
        fwd: f32,
        dy: f32,
    },
}

impl std::fmt::Display for StepVerdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            StepVerdict::NoFace => write!(f, "no opposing face"),
            StepVerdict::NoHeadroom => write!(f, "up=0.00 NO-HEADROOM -> slide"),
            StepVerdict::NoFloor { up, fwd } => {
                write!(f, "up={up:.2} fwd={fwd:.2} down=miss NO-FLOOR -> slide")
            }
            StepVerdict::SteepFloor { up, fwd, dist, ny } => write!(
                f,
                "up={up:.2} fwd={fwd:.2} down=(d={dist:.2} ny={ny:+.2}) STEEP-FLOOR -> slide"
            ),
            StepVerdict::NetZero {
                up,
                fwd,
                dist,
                ny,
                dy,
            } => write!(
                f,
                "up={up:.2} fwd={fwd:.2} down=(d={dist:.2} ny={ny:+.2}) dy={dy:+.3} NET-ZERO -> slide"
            ),
            StepVerdict::Commit { up, fwd, dy, .. } => {
                write!(f, "up={up:.2} fwd={fwd:.2} dy={dy:+.3} -> COMMIT")
            }
        }
    }
}

/// One step-up attempt: the face that triggered it and the verdict.
pub(crate) struct StepAttempt {
    /// The face's contact point and authored normal; `None` when there was nothing to step.
    pub(crate) contact: Option<(Vec3, Vec3)>,
    /// The travel along the input to the face; 0 when there was none.
    pub(crate) distance: f32,
    pub(crate) verdict: StepVerdict,
}

/// The surface trace's face loop (`0x7620f0`): every steep face the frame's travel meets gets a
/// step-up attempt (`0x76259f`), and a refused one turns the travel left along it (the
/// blocking-obstacle push `0x75e250`, called at `0x762636`) toward the next, so a body pressed into
/// a corner steps onto whichever side certifies. The first certified attempt wins; with none, the
/// last refusal goes to the slide.
fn step_up_along(
    cast: &impl Fn(Vec3, Vec3) -> Option<MoveHitData>,
    floor: &impl Fn(Vec3, f32) -> Option<(f32, f32)>,
    center: Vec3,
    dir_h: Vec3,
    look: f32,
    advance: f32,
    rise: f32,
) -> StepAttempt {
    let (mut from, mut dir, mut look) = (center, dir_h, look);
    let mut attempt = step_up(cast, floor, from, dir, look, advance, rise);
    // The reference runs until the travel is spent; three faces bound a frame's casts.
    for _ in 1..3 {
        let Some((_, n)) = attempt.contact else {
            break;
        };
        if matches!(attempt.verdict, StepVerdict::Commit { .. }) {
            break;
        }
        // The push drops the travel's component into the face and adds the reference's 0.001 yd
        // clearance off it (`0x75e337`).
        let n_h = Vec3::new(n.x, 0.0, n.z).normalize_or_zero();
        let left = (look - attempt.distance).max(0.0);
        let next = (dir - n_h * dir.dot(n_h)) * left + n_h * 0.001;
        let len = next.length();
        if len < 1.0e-3 {
            break;
        }
        from += dir * attempt.distance;
        (dir, look) = (next / len, len);
        let again = step_up(cast, floor, from, dir, look, advance, rise);
        if again.contact.is_none() {
            break;
        }
        attempt = again;
    }
    attempt
}

/// The step-up certification, the mover's step-up attempt (`0x761b00`): against a steep opposing
/// face within `look`, rise by the free headroom (at most `rise`, the remaining step-up height),
/// advance by `advance` into the face, and settle by the snap's reach onto a walkable floor that is
/// higher. It only certifies: the reference restores the position on every exit (`0x762093`,
/// `0x7620b3`). A graze or a wall taller than `rise` lands no higher, and a pinch between trunks
/// only on steep faces, so none commits and the plain slide keeps the frame. [`super::step_probe`]
/// sweeps `advance` to find where a step would clear.
pub(crate) fn step_up(
    cast: &impl Fn(Vec3, Vec3) -> Option<MoveHitData>,
    floor: &impl Fn(Vec3, f32) -> Option<(f32, f32)>,
    center: Vec3,
    dir_h: Vec3,
    look: f32,
    advance: f32,
    rise: f32,
) -> StepAttempt {
    let none = |verdict| StepAttempt {
        contact: None,
        distance: 0.0,
        verdict,
    };
    // A steep, non-overhanging face opposing the motion within `look`. The reference has no
    // incidence gate; a graze nets zero in the settle.
    let Some(ahead) = cast(center, dir_h * look) else {
        return none(StepVerdict::NoFace);
    };
    let n = ahead.normal1;
    if n.y >= GROUND_COS || n.y < OVERHANG_EPS || n.dot(dir_h) >= 0.0 {
        return none(StepVerdict::NoFace);
    }
    let at = |verdict| StepAttempt {
        contact: Some((ahead.point1, n)),
        distance: ahead.distance,
        verdict,
    };
    // The step goes square into the face (`0x761c91`-`0x761d58`): along its inward horizontal
    // normal when a probe that way meets the same face, else along the input.
    let into = Vec3::new(-n.x, 0.0, -n.z).normalize_or_zero();
    let dir_h = cast(center, into * advance)
        .filter(|h| h.entity == ahead.entity && h.normal1.dot(n) > 0.9999)
        .map_or(dir_h, |_| into);

    // Rise: the free headroom, at most `rise`.
    let up = cast(center, Vec3::Y * rise).map_or(rise, |h| h.distance);
    if up < 1e-3 {
        return at(StepVerdict::NoHeadroom);
    }
    // Advance: into the face, swept at the raised height.
    let raised = center + Vec3::Y * up;
    let fwd = cast(raised, dir_h * advance).map_or(advance, |h| h.distance);
    let over = raised + dir_h * fwd;
    // Settle: the rise undone plus the snap's reach, onto a walkable floor only.
    let reach = up + advance * STEP_SLOPE_RATIO + STEP_SNAP_SLACK;
    let Some(down) = cast(over, Vec3::NEG_Y * reach) else {
        return at(StepVerdict::NoFloor { up, fwd });
    };
    let (mut dist, mut ny) = (down.distance, down.normal1.y);
    // The reference judges the landing by the hit facet's own plane (the too-steep test,
    // `0x76205d`); a capsule settled on a tread's edge reports the edge's contact normal instead,
    // which reads steep where every face is flat or plumb. The face under the body's axis decides.
    if ny < GROUND_COS {
        if let Some((d, face_ny)) =
            floor(over, reach + CAPSULE_HEIGHT * 0.5).filter(|&(_, face_ny)| face_ny >= GROUND_COS)
        {
            (dist, ny) = (d - CAPSULE_HEIGHT * 0.5, face_ny);
        }
    }
    if ny < GROUND_COS {
        return at(StepVerdict::SteepFloor { up, fwd, dist, ny });
    }
    let landed = over + Vec3::NEG_Y * dist;
    let dy = landed.y - center.y;
    // Commit only a landing that gained height: a net-zero one belongs to the slide, whose
    // deflection is what sliding along a fence is.
    if dy <= 0.05 {
        return at(StepVerdict::NetZero {
            up,
            fwd,
            dist,
            ny,
            dy,
        });
    }
    at(StepVerdict::Commit {
        landed,
        up,
        fwd,
        dy,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::TERMINAL_VELOCITY;

    /// The jump's take-off speed, `0xc0fe93d8` down-positive (`0x9883f0`).
    const JUMP_SPEED: f32 = 7.955_547;
    use crate::player::state::STEP_UP_ADVANCE;
    use crate::player::CAPSULE_RADIUS;
    use bevy::ecs::system::RunSystemOnce;

    /// A Stormwind Trade District kerb: a 0.28 yd sidewalk behind a ~61° bevel, profiled from a
    /// `stup` scan at the spot.
    fn world_with_kerb() -> App {
        const PROFILE: [(f32, f32); 4] = [(-2.0, 0.0), (0.29, 0.0), (0.446, 0.28), (3.0, 0.28)];
        world_from_profile(&PROFILE)
    }

    /// A headless world from a `(x, y)` polyline extruded across `z`, wound so every face's
    /// authored normal points up and back at the approaching body: faces are one-sided.
    fn world_from_profile(profile: &[(f32, f32)]) -> App {
        const W: f32 = 3.0;
        let (mut verts, mut tris) = (Vec::new(), Vec::new());
        for w in profile.windows(2) {
            let (&(x0, y0), &(x1, y1)) = (&w[0], &w[1]);
            let b = verts.len() as u32;
            verts.extend([
                Vec3::new(x0, y0, -W),
                Vec3::new(x1, y1, -W),
                Vec3::new(x1, y1, W),
                Vec3::new(x0, y0, W),
            ]);
            // (a, c, b) / (a, d, c): normal = (-dy, dx, 0), up for the flats and up-and-back for
            // the riser; the reverse winding would block nothing.
            tris.extend([[b, b + 2, b + 1], [b, b + 3, b + 2]]);
        }
        world_from_trimesh(verts, tris)
    }

    fn world_from_trimesh(verts: Vec<Vec3>, tris: Vec<[u32; 3]>) -> App {
        let mut app = App::new();
        // `WorldCollision` needs the mover's trace exclusions, which the world plugins insert.
        app.init_resource::<benilla_world::collision::MoverTraceExclusions>();
        // avian's collider backend reads `Assets<Mesh>` and `SceneSpawner` even without meshes.
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PhysicsPlugins::new(bevy::app::PostUpdate),
        ));
        app.init_asset::<Mesh>();
        app.world_mut().spawn((
            RigidBody::Static,
            Collider::trimesh(verts, tris),
            Transform::default(),
        ));
        app.update(); // one frame builds Position/Rotation and the spatial-query trees
        app
    }

    fn player_capsule() -> Collider {
        Collider::capsule(CAPSULE_RADIUS, CAPSULE_HEIGHT - 2.0 * CAPSULE_RADIUS)
    }

    /// Walk into the kerb until it stops the body, then run one step-up attempt at `advance`.
    fn step_at(advance: f32) -> StepVerdict {
        world_with_kerb()
            .world_mut()
            .run_system_once(move |world: benilla_world::collision::WorldCollision| {
                let capsule = player_capsule();
                let cast =
                    |from: Vec3, disp: Vec3| world.cast_mover(&capsule, from, disp, SKIN_WIDTH);
                let floor = |from: Vec3, len: f32| {
                    world
                        .ray_body(from, Dir3::NEG_Y, len)
                        .map(|h| (h.distance, h.normal.y))
                };
                let start = Vec3::new(-1.0, CAPSULE_HEIGHT * 0.5, 0.0);
                let run = cast(start, Vec3::X).map_or(1.0, |h| h.distance);
                let center = start + Vec3::X * run;
                step_up(
                    &cast,
                    &floor,
                    center,
                    Vec3::X,
                    TRAVEL_60FPS,
                    advance,
                    STEP_UP_HEIGHT,
                )
                .verdict
            })
            .unwrap()
    }

    /// One frame's travel at a run (7.0 yd/s) and 60 fps.
    const TRAVEL_60FPS: f32 = 7.0 / 60.0;

    /// The Stormwind canal stairs at WoW `(-8798.4, 757.4, 95.8)`: flat treads under 1.2 yd and
    /// vertical risers of 0.43 and 0.70 yd.
    fn world_with_canal_stairs() -> App {
        const P: [(f32, f32); 6] = [
            (-2.0, 0.0),
            (0.35, 0.0),
            (0.35, 0.43),
            (1.20, 0.43),
            (1.20, 1.13),
            (4.0, 1.13),
        ];
        world_from_profile(&P)
    }

    #[test]
    fn a_long_frame_rides_no_faster_than_the_budget() {
        // The canal risers' blocking edges sit inside the foot cone, so they ride; at 18 fps the
        // ride must still keep to `travel / radius` a frame, and never stand above where it ends.
        let dt = std::time::Duration::from_secs_f32(0.056);
        let rows = world_with_canal_stairs()
            .world_mut()
            .run_system_once(move |world: benilla_world::collision::WorldCollision| {
                let capsule = player_capsule();
                let mut center = Vec3::new(-0.5, CAPSULE_HEIGHT * 0.5, 0.0);
                let mut support = Support::default();
                (0..30)
                    .map(|_| {
                        let g = grounded_step(&world, &capsule, center, Vec3::X * 7.0, dt, support);
                        center = g.center;
                        support.steep = g.steep_support;
                        support.step_start = g.step_start;
                        center.y - CAPSULE_HEIGHT * 0.5
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap();
        let budget = 7.0 * 0.056 / CAPSULE_RADIUS;
        let worst = rows.windows(2).map(|w| w[1] - w[0]).fold(rows[0], f32::max);
        assert!(
            worst <= budget + 1.0e-3,
            "no frame may rise more than {budget:.3} yd; worst was {worst:.3}
{rows:?}"
        );
        let end = *rows.last().unwrap();
        assert!(end > 1.10, "the body must reach the landing: {rows:?}");
        for w in rows.windows(2) {
            assert!(
                w[1] >= w[0] - STEP_SNAP_SLACK - 1.0e-3,
                "a climb must never hand back more than the snap slack: {rows:?}"
            );
        }
    }

    #[test]
    fn an_idle_body_is_not_pulled_down_through_open_air() {
        // Standing still the snap reaches only the slack, so a body a yard up keeps its height.
        const P: [(f32, f32); 2] = [(-2.0, 0.0), (3.0, 0.0)];
        let (dy, ground) = world_from_profile(&P)
            .world_mut()
            .run_system_once(move |world: benilla_world::collision::WorldCollision| {
                let capsule = player_capsule();
                let dt = std::time::Duration::from_secs_f32(TRAVEL_60FPS / 7.0);
                let center = Vec3::new(0.0, CAPSULE_HEIGHT * 0.5 + 1.0, 0.0);
                let g = grounded_step(&world, &capsule, center, Vec3::ZERO, dt, Support::default());
                (g.center.y - center.y, g.ground.is_some())
            })
            .unwrap();
        assert!(!ground, "a body a yard up is standing on nothing");
        assert!(
            dy.abs() <= STEP_SNAP_SLACK * 2.0,
            "it must keep its height and fall, not be snapped a yard down: dy={dy:+.3}"
        );
    }

    #[test]
    fn a_step_up_never_outruns_the_frame_it_happens_in() {
        // The reference's walk resolver holds `L / t_remaining` across every hit, so a pop never
        // lunges. A Goldshire table: a slab from 0.62 to 0.737 over legs recessed past a body
        // radius, so the contact sits above the cone and the step pops rather than rides.
        const P: [(f32, f32); 6] = [
            (-2.0, 0.0),
            (0.95, 0.0),
            (0.95, 0.62),
            (0.60, 0.62),
            (0.60, 0.737),
            (3.0, 0.737),
        ];
        let track = world_from_profile(&P)
            .world_mut()
            .run_system_once(move |world: benilla_world::collision::WorldCollision| {
                let capsule = player_capsule();
                let dt = std::time::Duration::from_secs_f32(TRAVEL_60FPS / 7.0);
                let mut center = Vec3::new(-1.0, CAPSULE_HEIGHT * 0.5, 0.0);
                let mut support = Support::default();
                let mut rows = Vec::new();
                for _ in 0..24 {
                    let g = grounded_step(&world, &capsule, center, Vec3::X * 7.0, dt, support);
                    rows.push((g.center.x - center.x, g.center.y - CAPSULE_HEIGHT * 0.5));
                    center = g.center;
                    support.steep = g.steep_support;
                    support.step_start = g.step_start;
                }
                rows
            })
            .unwrap();
        let worst = track.iter().map(|r| r.0).fold(0.0_f32, f32::max);
        assert!(
            worst <= TRAVEL_60FPS + 1.0e-3,
            "no frame may travel further than the {TRAVEL_60FPS:.3} yd it asked to walk; worst \
             was {worst:.3}\n{track:#?}"
        );
        let top = track.last().expect("frames").1;
        assert!(
            top > 0.70,
            "and it still has to get onto the 0.737 yd table: ended at {top:.3}\n{track:#?}"
        );
    }

    #[test]
    fn a_frame_that_finds_nothing_still_spends_only_one_cone() {
        // The no-hit leg with the steep bit set and the floor beyond even the deep reach, which a
        // profiled fence cannot reach: its riser stays under the capsule.
        const P: [(f32, f32); 2] = [(-2.0, 0.0), (3.0, 0.0)];
        let dy = world_from_profile(&P)
            .world_mut()
            .run_system_once(move |world: benilla_world::collision::WorldCollision| {
                let capsule = player_capsule();
                let dt = std::time::Duration::from_secs_f32(TRAVEL_60FPS / 7.0);
                let center = Vec3::new(0.0, CAPSULE_HEIGHT * 0.5 + 1.6, 0.0);
                let g = grounded_step(
                    &world,
                    &capsule,
                    center,
                    Vec3::X * 7.0,
                    dt,
                    Support {
                        steep: true,
                        ..Support::default()
                    },
                );
                g.center.y - center.y
            })
            .unwrap();
        let cone = TRAVEL_60FPS * STEP_SLOPE_RATIO + STEP_SNAP_SLACK;
        assert!(
            -dy <= cone + 1.0e-3,
            "a frame that found nothing may still spend only a cone's worth ({cone:.3}); it spent \
             {:.3}",
            -dy
        );
    }

    #[test]
    fn a_motionless_body_is_never_perched_on_a_steep_slope() {
        // A 60° bank, where a standing body's cone bound is the slack alone.
        const P: [(f32, f32); 3] = [(-2.0, 0.0), (0.0, 0.0), (3.0, -5.196)];
        let out = world_from_profile(&P)
            .world_mut()
            .run_system_once(move |world: benilla_world::collision::WorldCollision| {
                let capsule = player_capsule();
                let dt = std::time::Duration::from_secs_f32(TRAVEL_60FPS / 7.0);
                let mut center = Vec3::new(0.6, CAPSULE_HEIGHT * 0.5 - 1.039, 0.0);
                let mut rows = Vec::new();
                let mut support = Support::default();
                for i in 0..4 {
                    let v = if i < 2 { Vec3::X * 7.0 } else { Vec3::ZERO };
                    let g = grounded_step(&world, &capsule, center, v, dt, support);
                    center = g.center;
                    support.steep = g.steep_support;
                    support.step_start = g.step_start;
                    rows.push((v.length() > 0.0, g.steep_support));
                }
                rows
            })
            .unwrap();
        for (moving, supported) in out {
            assert!(
                moving || !supported,
                "a motionless body must never hold a steep face — it slides off"
            );
        }
    }

    #[test]
    fn the_cone_ride_gains_the_reference_slope() {
        // The reference's `T = 1.8494 · cosθ · len`: head-on, the slope times the speed…
        let head_on = foot_cone_ride(Vec3::new(-1.0, 0.0, 0.0), Vec3::X * 7.0).unwrap();
        assert!(
            (head_on.y - 7.0 * STEP_SLOPE_RATIO).abs() < 1e-4,
            "{head_on:?}"
        );
        assert_eq!(
            head_on.x, 7.0,
            "horizontal speed is never touched by a ride"
        );
        // …and at 60° off the face, exactly cos 60° of it.
        let oblique = foot_cone_ride(
            Vec3::new(-1.0, 0.0, 0.0),
            Vec3::new(7.0 * 0.5, 0.0, 7.0 * 0.866_025_4),
        )
        .unwrap();
        assert!(
            (oblique.y - 7.0 * 0.5 * STEP_SLOPE_RATIO).abs() < 1e-3,
            "{oblique:?}"
        );
    }

    #[test]
    fn the_cone_ride_declines_what_is_not_its_business() {
        let v = Vec3::X * 7.0;
        // A walkable face already had its ride ([`walkable_ride_velocity`])…
        assert!(foot_cone_ride(Vec3::new(-0.5, 0.866, 0.0).normalize(), v).is_none());
        // …an overhang is a ceiling, not a skirt…
        assert!(foot_cone_ride(Vec3::new(-0.5, -0.866, 0.0).normalize(), v).is_none());
        // …and a face we are moving away from is not in the way at all.
        assert!(foot_cone_ride(Vec3::new(1.0, 0.0, 0.0), v).is_none());
    }

    #[test]
    fn the_kerb_is_out_of_reach_of_one_frames_travel() {
        // At one frame's travel the body's axis is still over the street: no gain, no climb.
        let v = step_at(TRAVEL_60FPS);
        assert!(
            !matches!(v, StepVerdict::Commit { .. }),
            "one frame's travel must not certify the kerb, got {v}"
        );
    }

    #[test]
    fn a_body_scaled_advance_climbs_the_kerb() {
        // …and at the certify advance it is over the tread, with `dy` the kerb's height.
        let v = step_at(STEP_UP_ADVANCE);
        let StepVerdict::Commit { dy, .. } = v else {
            panic!("a body-radius advance should reach the tread, got {v}");
        };
        assert!(
            (dy - 0.28).abs() < 0.03,
            "should land on the 0.28 yd tread, gained {dy:+.3}"
        );
    }

    #[test]
    fn the_advance_never_climbs_past_the_rise_ceiling() {
        // The kerb read from 2 yd below is a wall taller than the rise budget: it clips the raised
        // sweep, so the settle lands back on the origin floor.
        let v = world_with_kerb()
            .world_mut()
            .run_system_once(move |world: benilla_world::collision::WorldCollision| {
                let capsule = player_capsule();
                let cast =
                    |from: Vec3, disp: Vec3| world.cast_mover(&capsule, from, disp, SKIN_WIDTH);
                let floor = |from: Vec3, len: f32| {
                    world
                        .ray_body(from, Dir3::NEG_Y, len)
                        .map(|h| (h.distance, h.normal.y))
                };
                let start = Vec3::new(-1.0, CAPSULE_HEIGHT * 0.5 - 2.0, 0.0);
                let run = cast(start, Vec3::X).map_or(1.0, |h| h.distance);
                step_up(
                    &cast,
                    &floor,
                    start + Vec3::X * run,
                    Vec3::X,
                    TRAVEL_60FPS,
                    STEP_UP_ADVANCE,
                    STEP_UP_HEIGHT,
                )
                .verdict
            })
            .unwrap();
        assert!(
            !matches!(v, StepVerdict::Commit { .. }),
            "a face above the rise ceiling must never certify, got {v}"
        );
    }

    /// Outward normal of a face rising toward +x, tilted `deg` from horizontal.
    fn face(deg: f32) -> Vec3 {
        let r = deg.to_radians();
        Vec3::new(-r.sin(), r.cos(), 0.0)
    }

    #[test]
    fn a_walkable_ramp_rides_at_full_horizontal_speed() {
        // A plane clip would cut 45° uphill to `h·cos²45°` = 3.5.
        let n = face(45.0);
        let v = Vec3::new(7.0, 0.0, 0.0);
        let ride = walkable_ride_velocity(n, v).expect("must ride");
        assert_eq!((ride.x, ride.z), (7.0, 0.0));
        assert!(ride.y > 0.0);
        assert!(ride.dot(n).abs() < 1e-6);
    }

    #[test]
    fn a_diagonal_approach_is_not_deflected() {
        let v = Vec3::new(5.0, 0.0, 5.0);
        let ride = walkable_ride_velocity(face(40.0), v).expect("must ride");
        assert_eq!((ride.x, ride.z), (5.0, 5.0));
    }

    #[test]
    fn a_prior_facet_ride_is_recomputed_not_stacked() {
        // The incoming 3.0 is a prior facet's ride vertical.
        let n = face(45.0);
        let ride = walkable_ride_velocity(n, Vec3::new(7.0, 3.0, 0.0)).expect("must ride");
        assert_eq!((ride.x, ride.z), (7.0, 0.0));
        assert!(ride.dot(n).abs() < 1e-6);
    }

    #[test]
    fn steep_flat_and_receding_planes_never_ride() {
        let push = Vec3::new(7.0, 0.0, 0.0);
        assert!(walkable_ride_velocity(face(60.0), push).is_none());
        assert!(walkable_ride_velocity(Vec3::Y, push).is_none());
        assert!(walkable_ride_velocity(face(40.0), -push).is_none());
    }

    #[test]
    fn the_ride_covers_the_walkable_range_up_to_the_gate() {
        let v = Vec3::new(7.0, 0.0, 0.0);
        let ride = walkable_ride_velocity(face(49.9), v).expect("must ride");
        assert_eq!((ride.x, ride.z), (7.0, 0.0));
        assert!(ride.y <= 7.0 * 50.0_f32.to_radians().tan() + 1e-3);
        assert!(walkable_ride_velocity(face(50.1), v).is_none());
        assert!(steep_contact_shear(face(50.1), v).is_some());
    }

    #[test]
    fn walking_into_a_steep_face_spends_the_push_along_it() {
        let v = Vec3::new(7.0, 0.0, 0.0);
        let out = steep_contact_shear(face(60.0), v).expect("must strip");
        assert!(out.x.abs() < 1e-6 && out.y == 0.0);
    }

    #[test]
    fn a_fall_against_a_face_keeps_the_whole_of_its_descent() {
        // Falling at 4.9 yd/s into a 55° face with a run held into it, an orthogonal clip keeps ~1%
        // of the descent, which the wedge rest would read as a landing.
        let (n, v) = (face(55.0), Vec3::new(7.0, -4.9, 0.0));
        let orthogonal = v - v.dot(n) * n;
        assert!(
            orthogonal.y > -0.2,
            "the orthogonal clip must be the near-cancel it was: {:.3}",
            orthogonal.y
        );
        let out = steep_contact_shear(n, v).expect("a steep contact responds");
        assert!(
            (out.y - v.y).abs() < 1.0e-4,
            "the descent passes through untouched: {:.3} vs {:.3}",
            out.y,
            v.y
        );
        // The horizontal is `cot θ` per unit of drop, downhill; the push into the face cancels.
        let cot = 1.0 / 55.0_f32.to_radians().tan();
        assert!(
            (out.x - v.y * cot).abs() < 1.0e-3,
            "downhill drift must be cot55° = {cot:.3} per unit of drop: {:.3}",
            out.x
        );
        // The residual lies in the plane, so nothing further is clipped off it.
        assert!(out.dot(n).abs() < 1.0e-4, "Δ'·A = 0: {:.5}", out.dot(n));
    }

    #[test]
    fn a_plumb_fall_is_carried_down_the_face_at_full_speed() {
        // A plumb fall has no push to remove, yet following the surface is horizontal motion.
        let out = steep_contact_shear(face(60.0), Vec3::new(0.0, -10.0, 0.0))
            .expect("a plumb fall still follows the surface");
        assert!(
            (out.y + 10.0).abs() < 1.0e-4,
            "full free-fall rate: {:.3}",
            out.y
        );
        let cot = 1.0 / 60.0_f32.to_radians().tan();
        assert!(
            (out.x + 10.0 * cot).abs() < 1.0e-3,
            "downhill: {:.3}",
            out.x
        );
        // A contact the motion is leaving is not this response's: no push-out, no drift.
        assert!(steep_contact_shear(face(60.0), Vec3::new(7.0, 20.0, 0.0)).is_none());
    }

    #[test]
    fn a_rising_jump_keeps_its_own_lift() {
        let v = Vec3::new(7.0, 8.0, 0.0);
        let out = steep_contact_shear(face(60.0), v).expect("boost must strip");
        assert!((out.y - v.y).abs() < 1e-6);
        let n = face(60.0);
        // …and the true plane no longer opposes what is left, so nothing further is clipped.
        assert!(out.dot(n) >= -1e-6);
    }

    /// One step of `dt` and `n` steps of `dt/n` land on the same height, as the reference's closed
    /// form does.
    #[test]
    fn the_fall_step_is_frame_rate_independent() {
        let total = 0.5_f32;
        let drop = |steps: u32| {
            let dt = total / steps as f32;
            let (mut v, mut y) = (JUMP_SPEED, 0.0_f32);
            for _ in 0..steps {
                let (end, mean) = fall_step(v, dt, TERMINAL_VELOCITY);
                y += mean * dt;
                v = end;
            }
            y
        };
        let analytic = JUMP_SPEED * total - 0.5 * GRAVITY * total * total;
        for steps in [1_u32, 2, 8, 30, 120] {
            let got = drop(steps);
            assert!(
                (got - analytic).abs() < 1.0e-4,
                "{steps} steps must reproduce the closed form {analytic}, got {got}"
            );
        }
    }

    /// The jump apex is `v₀²/2g` = 1.640 yd at any frame rate.
    #[test]
    fn the_jump_apex_is_the_analytic_one_at_any_frame_rate() {
        let apex = JUMP_SPEED * JUMP_SPEED / (2.0 * GRAVITY);
        for fps in [30.0_f32, 60.0, 144.0] {
            let dt = 1.0 / fps;
            let (mut v, mut y, mut high) = (JUMP_SPEED, 0.0_f32, 0.0_f32);
            while v > -1.0 {
                let (end, mean) = fall_step(v, dt, TERMINAL_VELOCITY);
                y += mean * dt;
                high = high.max(y);
                v = end;
            }
            // The apex falls between frames: a step's worth of sampling, not drift.
            assert!(
                (high - apex).abs() < 0.5 * GRAVITY * dt * dt + 1.0e-4,
                "at {fps} fps the apex should be ~{apex}, got {high}"
            );
        }
    }

    /// A step reaching terminal partway is two regimes; below terminal the clamp changes nothing.
    #[test]
    fn the_terminal_clamp_is_exact_on_the_step_that_reaches_it() {
        let dt = 1.0 / 60.0;
        let (end, mean) = fall_step(0.0, dt, TERMINAL_VELOCITY);
        assert!((end - -GRAVITY * dt).abs() < 1.0e-6);
        assert!((mean - -0.5 * GRAVITY * dt).abs() < 1.0e-6);
        // Straddling terminal: reach it at `t_c`, coast the rest.
        let v0 = -TERMINAL_VELOCITY + 0.5 * GRAVITY * dt;
        let (end, mean) = fall_step(v0, dt, TERMINAL_VELOCITY);
        assert_eq!(end, -TERMINAL_VELOCITY, "the step ends at terminal");
        let t_c = (v0 + TERMINAL_VELOCITY) / GRAVITY;
        let want = (0.5 * (v0 - TERMINAL_VELOCITY) * t_c - TERMINAL_VELOCITY * (dt - t_c)) / dt;
        assert!(
            (mean - want).abs() < 1.0e-6,
            "piecewise, not a clamped mean"
        );
        let (end, mean) = fall_step(-TERMINAL_VELOCITY, dt, TERMINAL_VELOCITY);
        assert_eq!((end, mean), (-TERMINAL_VELOCITY, -TERMINAL_VELOCITY));
    }

    /// The wire's `zspeed` is down-positive: a rising knockback's is negative (stores it in the
    /// movement block's `+0xb8`, where a jump seeds `0xc0fe93d8` = −7.955547), and the ack echoes
    /// it.
    #[test]
    fn a_rising_knockback_carries_negative_wire_zspeed_and_positive_lift() {
        let launch = benilla_protocol::JumpInfo {
            zspeed: -12.0, // down-positive: negative is upward
            cos_angle: 1.0,
            sin_angle: 0.0,
            xy_speed: 25.0,
        };
        // The controller's resolve, verbatim (`player::control`).
        let bevy_launch = benilla_assets::coords::wow_to_bevy([
            launch.cos_angle * launch.xy_speed,
            launch.sin_angle * launch.xy_speed,
            -launch.zspeed,
        ]);
        assert_eq!(bevy_launch.y, 12.0, "a negative wire zspeed lifts the body");

        // Back out as `stream_self_movement` builds the tail, negating the +up `jump_zspeed`.
        let jump_zspeed = bevy_launch.y;
        assert_eq!(
            -jump_zspeed, launch.zspeed,
            "the echo must be bit-identical — the server matches it within 0.01 before relaying"
        );
        let back = benilla_assets::coords::bevy_to_wow(bevy_launch.with_y(0.0));
        assert_eq!(
            [back[0], back[1]],
            [
                launch.cos_angle * launch.xy_speed,
                launch.sin_angle * launch.xy_speed
            ],
            "world XY is absolute and survives WoW → Bevy → WoW"
        );
    }

    /// One airborne frame's readings: `(feet height, vertical velocity, fraction of the descent

    #[test]
    fn walkable_and_overhanging_faces_are_untouched() {
        let push = Vec3::new(7.0, 0.0, 0.0);
        assert!(steep_contact_shear(face(40.0), push).is_none());
        // An overhang keeps the plain ceiling clip.
        assert!(steep_contact_shear(Vec3::new(-0.5, -0.7, 0.0).normalize(), push).is_none());
        assert!(steep_contact_shear(face(60.0), -push).is_none());
    }

    #[test]
    fn a_vertical_wall_takes_the_whole_push_and_no_more() {
        let v = Vec3::new(7.0, -4.0, 0.0);
        let out = steep_contact_shear(face(90.0), v).expect("must strip");
        assert!(out.x.abs() < 1e-6 && (out.y - v.y).abs() < 1e-6);
    }
}
