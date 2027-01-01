//! The mover's side of the `WOW_MOVE_TRACE` debug trace ([`benilla_assets::trace`]), one tag per
//! question a live run answers in numbers:
//!
//! - `blk`: the movement block into and out of each frame's update ([`block`]), bit exact.
//! - `mvf`: each frame of the move inside the update ([`frame`]), its block before and after in
//!   full, as JSON.
//! - `uap`: each move of a unit we watch ([`unit_apply`]), its block before and after in full and
//!   its path or queued status, as JSON.
//! - `swim`: a frame over liquid ([`swim`]): the depth against the two latch thresholds.
//! - `liq`: the player's liquid claim when it changes ([`liquid_claim`]): which room's water answers.
//! - `mvr`: a mover-claim packet ([`mover_claim`]), which decides whether the server accepts `snd`.
//! - `sit`: a stand-state decision ([`posture`]), committed or refused, from `X` or `/sit`.
//! - `gait`: a walk/run toggle decision ([`gait`]), committed or refused.
//! - `knb`: a knockback ([`knockback`]), flown or refused.
//! - `snd`: an outbound `MSG_MOVE_*` ([`sent`]), diffable against a 1.12.1 capture's client
//!   stream; `net::motion`'s `rly` is the receive side.
//! - `sett`: how the settle hold ended ([`settle`]) and the time it skipped ([`skipped_time`]).
//! - `rid`: a path on the unit we drive: its build ([`ride_built`]), each frame ([`ride`]) and its
//!   done ([`ride_done`]).
//! - `sync`: a time-sync request answered ([`time_sync`]).
//! - `auto`: an auto-move edge ([`auto_move`]); `ring`: a frame of its destination ring.
//!
//! The anim driver writes `anim` lines into the same file on the same clock, and
//! [`super::ride`] writes the transport carry's `ride`.

use crate::units::creature_anim::move_flags::MoveFlags;

use benilla_assets::trace;

/// One `blk` line: the block's position, facing, pitch, flags, second flags, fall clock and
/// speeds as their bits, and its transport, with the frame's clock and whether it goes `in` or
/// `out` of the update.
pub(super) fn block(dir: &str, now_ms: u32, b: &benilla_movement::block::MoveBlock) {
    if !trace::enabled_for("blk") {
        return;
    }
    let x = |v: f32| v.to_bits();
    trace::line(
        "blk",
        &format!(
            "{dir} t={now_ms} pos=[{:08x},{:08x},{:08x}] o={:08x} p={:08x} flags={:#010x} \
             flags2={:#06x} fall={} fallv={:08x} speed={:08x} speeds=[{:08x},{:08x},{:08x},\
             {:08x},{:08x},{:08x},{:08x}] tr={:#x} ({:.3},{:.3},{:.3})",
            x(b.position.x),
            x(b.position.y),
            x(b.position.z),
            x(b.facing),
            x(b.pitch),
            b.flags,
            b.flags2,
            b.fall_time_ms,
            x(b.fall_velocity),
            x(b.current_speed),
            x(b.walk_speed),
            x(b.run_speed),
            x(b.run_back_speed),
            x(b.swim_speed),
            x(b.swim_back_speed),
            x(b.flight_speed),
            x(b.flight_back_speed),
            b.transport,
            b.position.x,
            b.position.y,
            b.position.z,
        ),
    );
}

/// Whether `mvf` lines are on.
pub(super) fn frames_on() -> bool {
    trace::enabled_for("mvf")
}

/// One `mvf` line per frame of the move (`0x762e00`): its time, ms and delta, and every field of
/// the block before and after as bits, as one JSON object.
pub(super) fn frame(
    before: &benilla_movement::block::MoveBlock,
    time: u32,
    ms: u32,
    delta: benilla_movement::math::Vec3,
    after: &benilla_movement::block::MoveBlock,
    used: u32,
) {
    trace::line(
        "mvf",
        &format!(
            "{{\"t\":{time},\"ms\":{ms},\"d\":[{}],\"in\":{},\"out\":{},\"used\":{used}}}",
            bits(&[delta.x, delta.y, delta.z]),
            block_json(before),
            block_json(after),
        ),
    );
}

/// Whether `uap` lines are on.
pub(crate) fn unit_applies_on() -> bool {
    trace::enabled_for("uap")
}

/// One `uap` line per move of a watched unit (`0x6eac40`): its guid, time and ms, whether it was
/// drawn, its block before and after, and `extra`, a JSON object of its path or queued status.
pub(crate) fn unit_apply(
    guid: u64,
    time: u32,
    ms: u32,
    drawn: bool,
    before: &benilla_movement::block::MoveBlock,
    after: &benilla_movement::block::MoveBlock,
    extra: &str,
) {
    trace::line(
        "uap",
        &format!(
            "{{\"g\":\"{guid:#018x}\",\"t\":{time},\"ms\":{ms},\"drawn\":{},\"in\":{},\"out\":{},\"x\":{extra}}}",
            u8::from(drawn),
            block_json(before),
            block_json(after),
        ),
    );
}

/// A path's fields as `uap` writes them.
pub(crate) fn path_json(p: &benilla_movement::spline::Path) -> String {
    let d = p.destination;
    format!(
        "{{\"flags\":{},\"start\":{},\"elapsed\":{},\"duration\":{},\"id\":{},\"dest\":[{}],\"dmod\":{},\"ndmod\":{},\"accel\":{},\"effect\":{},\"points\":{},\"pts\":[{}]}}",
        p.flags,
        p.start_ms,
        p.elapsed_ms,
        p.duration_ms,
        p.id,
        bits(&[d.x, d.y, d.z]),
        bits(&[p.duration_mod]),
        bits(&[p.next_duration_mod]),
        bits(&[p.vertical_acceleration]),
        p.effect_start_ms,
        p.curve.points.len(),
        bits(&p.curve.points.iter().flat_map(|v| [v.x, v.y, v.z]).collect::<Vec<_>>()),
    )
}

/// A queued status's fields as `uap` writes them.
pub(crate) fn status_json(s: Option<&benilla_movement::blend::Status>) -> String {
    s.map_or("null".to_string(), |s| {
        let p = s.position;
        format!(
            "{{\"time\":{},\"flags\":{},\"flags2\":{},\"pos\":[{}],\"facing\":{},\"pitch\":{},\"blends\":{}}}",
            s.time,
            s.flags,
            s.flags2,
            bits(&[p.x, p.y, p.z]),
            bits(&[s.facing]),
            bits(&[s.pitch]),
            u8::from(s.blends),
        )
    })
}

fn bits(v: &[f32]) -> String {
    v.iter()
        .map(|x| format!("\"{:#010x}\"", x.to_bits()))
        .collect::<Vec<_>>()
        .join(",")
}

fn block_json(b: &benilla_movement::block::MoveBlock) -> String {
    let v = |p: benilla_movement::math::Vec3| bits(&[p.x, p.y, p.z]);
    let one = |x: f32| bits(&[x]);
    let sp = b.spline.map_or(String::new(), |s| {
        format!(
            ",\"sp\":{{\"flags\":{},\"time\":{},\"len\":{},\"accel\":{},\"start\":{}}}",
            s.flags,
            s.time_ms,
            one(b.spline_length),
            one(s.vertical_acceleration),
            s.effect_start_ms
        )
    });
    format!(
        "{{\"tr\":\"{:#018x}\",\"pos\":[{}],\"facing\":{},\"pitch\":{},\"fn\":[{}],\"flags\":{},\
         \"flags2\":{},\"anchor\":[{}],\"afacing\":{},\"apitch\":{},\"elapsed\":{},\"dir\":[{}],\
         \"dir2\":[{}],\"pcos\":{},\"psin\":{},\"fall\":{},\"fallz\":{},\"climbz\":{},\"speed\":{},\
         \"speeds\":[{}],\"turn\":{},\"prate\":{},\"hover\":{},\"fallv\":{},\"spline\":{},\"r\":{},\
         \"h\":{},\"step\":{},\"b4\":{}{sp}}}",
        b.transport,
        v(b.position),
        one(b.facing),
        one(b.pitch),
        v(b.floor_normal),
        b.flags,
        b.flags2,
        v(b.anchor_position),
        one(b.anchor_facing),
        one(b.anchor_pitch),
        b.anchor_elapsed_ms,
        v(b.move_dir),
        bits(&[b.move_dir_2d.x, b.move_dir_2d.y]),
        one(b.pitch_cos),
        one(b.pitch_sin),
        b.fall_time_ms,
        one(b.fall_start_z),
        one(b.climb_start_z),
        one(b.current_speed),
        bits(&[
            b.walk_speed,
            b.run_speed,
            b.run_back_speed,
            b.swim_speed,
            b.swim_back_speed,
            b.flight_speed,
            b.flight_back_speed,
        ]),
        one(b.turn_rate),
        one(b.pitch_rate),
        one(b.hover_height),
        one(b.fall_velocity),
        u8::from(b.spline.is_some()),
        one(b.collision_radius),
        one(b.collision_height),
        one(b.step_height),
        u8::from(b.boarded),
    )
}

/// One `snd` line per outbound movement packet: the opcode, the move flags, facing and position,
/// and the packet clock's time it carries where it carries one.
pub(super) fn sent(
    kind: benilla_session::net::MoveKind,
    flags: MoveFlags,
    flags2: u16,
    pitch: f32,
    facing: f32,
    pos: [f32; 3],
    time: Option<u32>,
) {
    if !trace::enabled() {
        return;
    }
    trace::line(
        "snd",
        &format!(
            "{kind:?} flags={flags:#x} o={facing:.4} pos=[{:.2},{:.2},{:.2}] flags2={flags2:#06x} \
             pitch={pitch:.4} time={time:?}",
            pos[0], pos[1], pos[2]
        ),
    );
}

/// One `sit` line per stand-state decision. `what` is `commit` or `REFUSED`, `state` the
/// `UnitStandStateType` asked for (0 STAND, 1 SIT, 2 SIT_CHAIR, 3 SLEEP, 8 KNEEL), `from` the
/// current one, and `flags` the movement-block word the reference's gate reads
/// (`[[this+0xd8]+0x44]`), its swim and move bits spelled out. The reference refuses silently.
pub(super) fn posture(what: &str, state: u8, from: u8, flags: MoveFlags) {
    if !trace::enabled() {
        return;
    }
    use crate::units::creature_anim::move_flags as f;
    trace::line(
        "sit",
        &format!(
            "{what} state={state} from={from} flags={flags:#x} swim={} moving={}",
            u8::from(flags.intersects(f::SWIMMING)),
            u8::from(flags.intersects(f::ANY_MOVE)),
        ),
    );
}

/// One `gait` line per walk/run toggle: `commit` or `REFUSED`, the gait asked for, and the three
/// silent gates of the reference's chain one by one.
pub(super) fn gait(what: &str, to: bool, dead: bool, rooted: bool, on_spline: bool) {
    if !trace::enabled() {
        return;
    }
    trace::line(
        "gait",
        &format!(
            "{what} to={} dead={} rooted={} spline={}",
            if to { "walk" } else { "run" },
            u8::from(dead),
            u8::from(rooted),
            u8::from(on_spline),
        ),
    );
}

/// One `knb` line per knockback, flown or refused, with the launch quad as it arrived. Nothing else
/// shows one: the ack is not a `MSG_MOVE_*`, the reference discards the record under a root, and
/// vmangos drops a wrong ack (`OnWrongAckData`) without relaying the knockback. `up` is the +Z
/// takeoff speed beside the wire's down-positive `zspeed`; the two always read as negatives.
pub(super) fn knockback(flown: bool, launch: benilla_protocol::JumpInfo) {
    if !trace::enabled() {
        return;
    }
    trace::line(
        "knb",
        &format!(
            "{} cos={:.4} sin={:.4} xy={:.3} zspeed={:.3} up={:.3}",
            if flown { "flown" } else { "REFUSED" },
            launch.cos_angle,
            launch.sin_angle,
            launch.xy_speed,
            launch.zspeed,
            -launch.zspeed,
        ),
    );
}

/// One `fly` line per flight edge, a take-off or a landing, with the feet where the check ran.
pub(super) fn flight(took_off: bool, feet: bevy::prelude::Vec3) {
    if !trace::enabled() {
        return;
    }
    let wow = benilla_assets::coords::bevy_to_wow(feet);
    trace::line(
        "fly",
        &format!(
            "{} pos=[{:.2},{:.2},{:.2}]",
            if took_off { "take-off" } else { "land" },
            wow[0],
            wow[1],
            wow[2]
        ),
    );
}

/// One `auto` line per auto-move edge: why, the feet, the goal, and the flat and true distance.
pub(super) fn auto_move(what: &str, feet: bevy::prelude::Vec3, goal: bevy::prelude::Vec3) {
    if !trace::enabled_for("auto") {
        return;
    }
    let (a, b) = (
        benilla_assets::coords::bevy_to_wow(feet),
        benilla_assets::coords::bevy_to_wow(goal),
    );
    let delta = goal - feet;
    trace::line(
        "auto",
        &format!(
            "{what} pos=[{:.2},{:.2},{:.2}] goal=[{:.2},{:.2},{:.2}] flat={:.3} d3={:.3}",
            a[0],
            a[1],
            a[2],
            b[0],
            b[1],
            b[2],
            delta.with_y(0.0).length(),
            delta.length(),
        ),
    );
}

/// One `mvr` line per `CMSG_SET_ACTIVE_MOVER` or `CMSG_MOVE_NOT_ACTIVE_MOVER`. vmangos checks every
/// movement packet against the confirmed mover and logs a mismatch only server-side.
pub(super) fn mover_claim(what: &str, guid: u64) {
    if !trace::enabled() {
        return;
    }
    trace::line("mvr", &format!("{what} guid={guid:#x}"));
}

/// One `liq` line whenever the player's liquid claim, or whether a surface answers it, changes:
/// the claim names the room whose MLIQ the swim query reads, so a dry verdict in visible water
/// reads apart into a wrong room and a missing surface. `wow` is the feet in WoW coordinates.
pub(super) fn liquid_claim(claim: &str, wow: [f32; 3], surface_y: Option<f32>) {
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    if !trace::enabled() {
        return;
    }
    let key = format!("{claim} wet={}", surface_y.is_some());
    let Ok(mut last) = LAST.lock() else {
        return;
    };
    if *last == key {
        return;
    }
    trace::line(
        "liq",
        &format!(
            "feet [{:.2} {:.2} {:.2}] {claim} surface={surface_y:?}",
            wow[0], wow[1], wow[2]
        ),
    );
    *last = key;
}

/// One `swim` line per frame over liquid: waterline, feet, depth, the two latch thresholds and the
/// regime, `<` or `>` marking a depth past a threshold. The thresholds derive from `h`, the
/// avatar's own collision height, which the line echoes.
pub(super) fn swim(feet_y: f32, surface_y: f32, swimming: bool, h: f32) {
    if !trace::enabled() {
        return;
    }
    let (enter, exit) = (
        super::swim::swim_enter_depth(h),
        super::swim::swim_exit_depth(h),
    );
    let depth = super::swim::depth_over_feet(surface_y, feet_y);
    let band = if super::swim::deep_enough_to_start(depth, h) {
        '>'
    } else if !super::swim::deep_enough_to_stay(Some(depth), h) {
        '<'
    } else {
        '='
    };
    trace::line(
        "swim",
        &format!(
            "y {feet_y:9.3} surf {surface_y:9.3} depth {depth:6.3} {band} [{exit:.3}..{enter:.3}] h {h:.3} mode={}",
            if swimming { "swim" } else { "walk" }
        ),
    );
}

/// One `sync` line per `SMSG_TIME_SYNC_REQ` answered: its counter and the clock we sent.
pub(super) fn time_sync(counter: u32, client_ms: u32) {
    if !trace::enabled() {
        return;
    }
    trace::line(
        "sync",
        &format!("answered counter {counter} at client {client_ms} ms"),
    );
}

/// One `sett` line per `CMSG_MOVE_TIME_SKIPPED` we send: the ms the settle hold skipped, and whose.
pub(super) fn skipped_time(guid: u64, lag_ms: u32) {
    if !trace::enabled() {
        return;
    }
    trace::line(
        "sett",
        &format!("skipped {lag_ms:5} ms for mover {guid:#x}"),
    );
}

/// How the post-teleport settle hold ended: `resident`, the destination's world arrived (scene
/// spawned, its ground in); otherwise the [`super::SETTLE_TIMEOUT`] backstop, a stream with
/// no progress for the whole budget. `waited` runs from the snap. The two look alike in game, so a
/// timeout also warns on the ordinary log.
pub(super) fn settle(resident: bool, waited: f32, pos: bevy::prelude::Vec3) {
    if !resident {
        bevy::log::warn!(
            "settle: TIMED OUT {waited:.2}s after the snap with the stream stalled and the world \
             never resident at ({:.1},{:.1},{:.1}) — releasing anyway. If a building stands \
             here, its faces never streamed and the body is about to fall through it.",
            pos.x,
            pos.y,
            pos.z,
        );
    }
    if !trace::enabled() {
        return;
    }
    trace::line(
        "sett",
        &format!(
            "{} after {waited:6.2}s at ({:8.2},{:7.2},{:8.2})",
            if resident {
                "world resident"
            } else {
                "TIMED OUT     "
            },
            pos.x,
            pos.y,
            pos.z,
        ),
    );
}

/// One `rid` line per frame of a path on the unit we drive: its clock, the block's position and
/// facing, its floor normal (the bank a flying path writes) and its flags; `end` once it is gone.
pub(super) fn ride(
    now_ms: u32,
    path: Option<&benilla_movement::spline::Path>,
    b: &benilla_movement::block::MoveBlock,
) {
    if !trace::enabled_for("rid") {
        return;
    }
    let p = b.position;
    let n = b.floor_normal;
    trace::line(
        "rid",
        &format!(
            "t={now_ms} {} pos=({:.3},{:.3},{:.3}) o={:.4} pitch={:.4} n=({:.4},{:.4},{:.4}) flags={:#x} speed={:.3}",
            path.map_or("end".to_string(), |p| format!(
                "id={} {}/{}ms sflags={:#x}",
                p.id, p.elapsed_ms, p.duration_ms, p.flags
            )),
            p.x,
            p.y,
            p.z,
            b.facing,
            b.pitch,
            n.x,
            n.y,
            n.z,
            b.flags,
            b.move_speed(false),
        ),
    );
}

/// One `rid` build line per monster move on the unit we drive: the packet's start, the drawn
/// position it was built against, and the path's first walked point, length and capped duration
/// against the packet's, or `none` when it did not start.
pub(super) fn ride_built(
    m: &benilla_session::net::DrivenMove,
    path: Option<&benilla_movement::spline::Path>,
    b: &benilla_movement::block::MoveBlock,
) {
    if !trace::enabled_for("rid") {
        return;
    }
    let at = b.position;
    let started = path.filter(|p| p.live());
    trace::line(
        "rid",
        &format!(
            "build id={} stop={} sflags={:#x} start=({:.3},{:.3},{:.3}) at=({:.3},{:.3},{:.3}) wire={}ms {}",
            m.spline_id,
            m.stop,
            m.flags,
            m.start[0],
            m.start[1],
            m.start[2],
            at.x,
            at.y,
            at.z,
            m.duration_ms,
            started.map_or("none".to_string(), |p| {
                let first = p.curve.points.get(1).copied().unwrap_or_default();
                format!(
                    "first=({:.3},{:.3},{:.3}) len={:.3} built={}ms pts={}",
                    first.x,
                    first.y,
                    first.z,
                    p.curve.length,
                    p.duration_ms,
                    p.curve.points.len()
                )
            }),
        ),
    );
}

/// One `rid` line per `CMSG_MOVE_SPLINE_DONE` the mover sends: the id and the status it carries.
pub(super) fn ride_done(id: u32, b: &benilla_movement::block::MoveBlock) {
    if !trace::enabled_for("rid") {
        return;
    }
    let p = b.position;
    trace::line(
        "rid",
        &format!(
            "done id={id} pos=({:.3},{:.3},{:.3}) o={:.4} flags={:#x} transport={:#x}",
            p.x, p.y, p.z, b.facing, b.flags, b.transport
        ),
    );
}
