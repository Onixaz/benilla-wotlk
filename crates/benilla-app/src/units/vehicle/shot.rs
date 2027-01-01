//! A trajectory cast: a spell whose `SpellMissile` row has flag `0x1` leaves with castFlags 2
//! (`0x80b39d`), its caster the active mover. The client flies the missile itself (`0x6fcd60`):
//! from the mover's pitch and launch power, in 0.1 s steps against the world, and sends the launch
//! as SOURCE, the landing as DEST, the pitch and the speed, then the mover's stop report
//! (`0x80b406`-`0x80b46c`).
//!
//! The aim preview with its arc and impact models (`0x6fda20`) is [`super::targeting`]'s, flying
//! this same flight at the rows' middles. An instant cast with a cast animation is held until the
//! animation releases its missile, then aimed and sent (`0x809f80`, `0x80de60`); a cast with a cast
//! time goes at the press and sends its final aim as `CMSG_UPDATE_MISSILE_TRAJECTORY` once its time
//! has run, at the release for a kit with an animation (`0x6fbe50`, `0x6fd6b0`).
//!
//! Not built: the spell visual's launch offset (`0x720bf0`); a sloped mover's tilt of the launch; and the sequence mark the reference writes
//! into the floats' low bits (`0x7fe520`), which AzerothCore does not read. The launch lifts its
//! wall test from the mover's base by half its collision height, where the reference lifts it to
//! the root's model collision-box centre.

use bevy::prelude::*;

use benilla_formats::{SpellMissileRec, VehicleRec};
use benilla_protocol::messages::TrajectoryShot;

use benilla_session::net::ClientCommand;

/// A pet-bar cast whose missile flies an aim, handed from the cast send to be aimed and sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TrajectoryCast {
    pub(crate) caster: u64,
    pub(crate) spell_id: u32,
    /// The cast attempt's record `castCount` (`0x8050dc`).
    pub(crate) count: u8,
}

/// The trajectory casts handed this frame.
#[derive(Resource, Default)]
pub(crate) struct TrajectoryCasts(pub(crate) Vec<TrajectoryCast>);

/// The step the flight is flown in, seconds.
const STEP: f32 = 0.1;
/// The most steps one flight takes, 20 s.
const MAX_STEPS: i32 = 200;

/// What an aim starts from, WoW coordinates (Z up).
pub(crate) struct AimFrom<'a> {
    pub(crate) missile: &'a SpellMissileRec,
    pub(crate) vehicle: Option<&'a VehicleRec>,
    /// The mover's pitch.
    pub(crate) pitch: f32,
    /// `VehicleAimGetNormPower`, 0..1.
    pub(crate) power: f32,
    pub(crate) launch: Vec3,
    pub(crate) facing: f32,
    /// Where the launch's wall test starts.
    pub(crate) body: Vec3,
}

/// A flown aim, WoW coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Aimed {
    pub(crate) launch: Vec3,
    pub(crate) impact: Vec3,
    pub(crate) pitch: f32,
    pub(crate) speed: f32,
    /// Seconds to the impact.
    pub(crate) time: f32,
}

/// `0x6fcd60`'s cast arm: the pitch from a pitching record (`0x10`, clamped under `0x40`) else
/// the row's middle, the speed from a powered record's power (`0x800`) else the row's middle, each
/// spread by the row and a further ±0.01 (the launch by ±0.1 yd across, ±0.01 up); then the
/// flight in 0.1 s steps under the row's gravity, the first to meet the world (`hit`: a segment's
/// point and its fraction) landing. A launch behind a wall lands on itself.
pub(crate) fn fly(
    from: &AimFrom,
    random: impl FnMut() -> f32,
    hit: impl FnMut(Vec3, Vec3) -> Option<(Vec3, f32)>,
) -> Aimed {
    fly_traced(from, random, hit, |_| {})
}

/// [`fly`], handing `point` each step's end short of the landing and then the landing, the
/// preview's point list (`0x6fcd60` with `points`): a walled launch hands the launch alone.
pub(crate) fn fly_traced(
    from: &AimFrom,
    mut random: impl FnMut() -> f32,
    mut hit: impl FnMut(Vec3, Vec3) -> Option<(Vec3, f32)>,
    mut point: impl FnMut(Vec3),
) -> Aimed {
    let m = from.missile;
    let mut spread = |[lo, hi]: [f32; 2]| lo + (hi - lo) * random();
    let mut pitch = match from.vehicle.filter(|v| v.flags & 0x10 != 0) {
        Some(v) if v.flags & 0x40 != 0 => from.pitch.clamp(v.pitch_min, v.pitch_max),
        Some(_) => from.pitch,
        None => (m.pitch_max + m.pitch_min) * 0.5,
    };
    let mut speed = match from.vehicle.filter(|v| v.flags & 0x800 != 0) {
        Some(_) => from.power * (m.speed_max - m.speed_min) + m.speed_min,
        None => (m.speed_max + m.speed_min) * 0.5,
    };
    pitch += spread(m.pitch_spread);
    speed += spread(m.speed_spread);
    let yaw = from.facing + spread(m.facing_spread);
    pitch += spread([-0.01, 0.01]);
    speed += spread([-0.01, 0.01]);
    let launch = from.launch
        + Vec3::new(
            spread([-0.1, 0.1]),
            spread([-0.1, 0.1]),
            spread([-0.01, 0.01]),
        );
    let (impact, time) = land(from, m, pitch, speed, yaw, launch, &mut hit, &mut point);
    // The landing closes the list on every exit.
    point(impact);
    Aimed {
        launch,
        impact,
        pitch,
        speed,
        time,
    }
}

/// The flight from `launch`: the landing and its seconds, handing `point` each step's end short of
/// it.
#[allow(clippy::too_many_arguments)] // the flight's resolved launch, one call site
fn land(
    from: &AimFrom,
    m: &SpellMissileRec,
    pitch: f32,
    speed: f32,
    yaw: f32,
    launch: Vec3,
    hit: &mut impl FnMut(Vec3, Vec3) -> Option<(Vec3, f32)>,
    point: &mut impl FnMut(Vec3),
) -> (Vec3, f32) {
    if hit(from.body, launch).is_some() {
        return (launch, 0.0);
    }
    let gravity = m.gravity * STEP * STEP;
    let reach = speed * STEP;
    let mut velocity = Vec3::new(
        yaw.cos() * pitch.cos() * reach,
        yaw.sin() * pitch.cos() * reach,
        pitch.sin() * reach - gravity * 0.5,
    );
    let max = if m.max_duration <= 1.0e-4 {
        MAX_STEPS
    } else {
        ((m.max_duration * 10.0) as i32).min(MAX_STEPS)
    };
    let mut left = max;
    let mut at = launch;
    loop {
        let to = at + velocity;
        if let Some((landing, t)) = hit(at, to) {
            return (landing, ((max - left) as f32 + t) * STEP);
        }
        left -= 1;
        if left <= 0 {
            return (to, max as f32 * STEP);
        }
        point(to);
        velocity.z -= gravity;
        at = to;
    }
}

/// The aim a mover flies from: `launch` its Bevy-space fire point, the wall test lifted from its
/// base by half its collision height.
pub(super) fn aim_from<'a>(
    missile: &'a SpellMissileRec,
    vehicle: Option<&'a VehicleRec>,
    aim: &super::aim::VehicleAim,
    player: &crate::player::Player,
    launch: Vec3,
    height: Option<&crate::units::entities::CollisionHeight>,
) -> AimFrom<'a> {
    let lift = height.map_or(crate::player::DEFAULT_COLLISION_HEIGHT, |h| h.0) * 0.5;
    AimFrom {
        missile,
        vehicle,
        pitch: player.mover_pitch(),
        power: aim.power,
        launch: to_wow(launch),
        facing: player.facing(),
        body: to_wow(player.pos + Vec3::Y * lift),
    }
}

/// A Bevy point in WoW coordinates.
pub(super) fn to_wow(v: Vec3) -> Vec3 {
    Vec3::from(benilla_assets::coords::bevy_to_wow(v))
}

/// The flight's world test in WoW coordinates: where a segment first meets a body, and its
/// fraction.
pub(super) fn world_hit<'a>(
    world: &'a benilla_world::collision::WorldCollision<'_>,
) -> impl FnMut(Vec3, Vec3) -> Option<(Vec3, f32)> + 'a {
    move |a, b| {
        let (a, b) = (
            benilla_assets::coords::wow_to_bevy(a.to_array()),
            benilla_assets::coords::wow_to_bevy(b.to_array()),
        );
        let (dir, len) = Dir3::new_and_length(b - a).ok()?;
        let d = world
            .ray(a, dir, len, benilla_world::collision::GROUND)?
            .distance;
        Some((to_wow(a + dir * d), d / len))
    }
}

/// Aim and send each handed trajectory cast, from the mover we drive.
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // a Bevy system's full input set
/// An instant trajectory cast held until its cast animation releases the missile (`0x809f80`):
/// the press plays the cast's animation, and the release sends it, aimed then (`0x72df00` →
/// `0x80de60`). A second press while one is held, or while its latched throw plays on, fails
/// (`0x809f80`'s error 105).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct HeldCast {
    cast: TrajectoryCast,
    mover: Entity,
    since_s: f64,
    /// Whether the cast animation one-shot has been observed running on the mover.
    saw_oneshot: bool,
}

/// A trajectory cast with a cast time, whose final aim goes out as
/// `CMSG_UPDATE_MISSILE_TRAJECTORY` once the cast time has run (`0x6fbe50`, `0x6fd6b0`), at its
/// animation's missile release for a cast kit with one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FinalAim {
    caster: u64,
    spell_id: u32,
    mover: Entity,
    due_s: f64,
    /// Waits past the cast time for the animation's release.
    at_release: bool,
    /// Whether the server's `Casting` state was observed for this cast.
    saw_casting: bool,
    /// Whether the release animation one-shot was observed running once `due_s` passed.
    saw_oneshot: bool,
}

/// A locally launched trajectory missile (`0x809f80`, `0x80de60`), drained by
/// [`crate::units::creature_anim::spell_visual::route_cast_visuals`] to fly immediately at release.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LocalTrajectoryLaunch {
    pub(crate) caster: Entity,
    pub(crate) spell_id: u32,
    pub(crate) dest: Vec3,
    pub(crate) trajectory: crate::units::creature_anim::Trajectory,
    pub(crate) seq: u64,
}

/// Our trajectory casts whose visuals and missile launched locally (`0x809f80`, `0x80de60`):
/// their server GO plays no cast kit and spawns no missile (`0x80e1b0`'s trajectory arm).
#[derive(Resource, Default)]
pub(crate) struct LocalTrajectoryGos {
    /// Caster, spell, the send's time and its `PlaySeq` stamp.
    sent: Vec<(Entity, u32, f64, u64)>,
    pub(crate) launches: Vec<LocalTrajectoryLaunch>,
}

impl LocalTrajectoryGos {
    /// Whether a send of `caster`'s `spell_id` awaits its GO.
    pub(crate) fn has(&self, caster: Entity, spell_id: u32) -> bool {
        self.sent
            .iter()
            .any(|&(e, s, ..)| e == caster && s == spell_id)
    }

    /// Whether the cast-kit edge stamped `seq` is the server's GO of one of our sends: only an edge
    /// after the send is. The press's own edge goes ahead of it and plays its kit (`0x809f80`).
    pub(crate) fn answers(&self, caster: Entity, spell_id: u32, seq: u64) -> bool {
        self.sent
            .iter()
            .any(|&(e, s, _, sent)| e == caster && s == spell_id && sent < seq)
    }

    /// Spend the entry the GO consumed.
    pub(crate) fn take(&mut self, caster: Entity, spell_id: u32) -> bool {
        let before = self.sent.len();
        self.sent
            .retain(|&(e, s, ..)| !(e == caster && s == spell_id));
        self.sent.len() != before
    }

    /// Record a locally launched trajectory cast waiting for its server GO.
    pub(crate) fn record(&mut self, caster: Entity, spell_id: u32, at: f64, seq: u64) {
        self.sent.push((caster, spell_id, at, seq));
    }
}

/// How long a sent cast waits for its GO before it is forgotten.
const LOCAL_GO_WAIT_S: f64 = 5.0;

/// Grace window for the cast animation's one-shot to start on the mover before releasing a cast
/// whose rig never started one (matching `units/entities/missile.rs`'s `RELEASE_WAIT_MAX`).
const RELEASE_START_GRACE_S: f64 = 0.25;

/// The casts the send holds between frames.
#[derive(Default)]
pub(super) struct ShotMemory {
    held: Option<HeldCast>,
    final_aim: Option<FinalAim>,
}

/// Whether a held cast or final-aim release should fire this frame: on a release keyframe, when
/// the cast one-shot ends without firing one (`0x72df00`), or after the start grace if no one-shot
/// ever started on the mover.
fn release_ready(
    keyframe: bool,
    live_oneshot: bool,
    saw_oneshot: &mut bool,
    elapsed_s: f64,
) -> bool {
    if keyframe {
        return true;
    }
    *saw_oneshot |= live_oneshot;
    (*saw_oneshot && !live_oneshot) || (!*saw_oneshot && elapsed_s > RELEASE_START_GRACE_S)
}

/// The held press's refusal (`0x809f80`, error 105): a cast already held, or the mover's latched
/// special idle being this cast kit's anim, a throw still playing out past its release.
fn press_in_progress(held: bool, latched: Option<u16>, kit_anim: Option<u16>) -> bool {
    held || kit_anim.is_some_and(|anim| latched == Some(anim))
}

/// A release keyframe on the mover: the spell's cast-hand and target markers, and the bow's.
const RELEASE_IDENTS: [[u8; 4]; 4] = [*b"$CSL", *b"$CSR", *b"$CST", *b"$BWR"];

/// Aim and send the frame's trajectory casts, and the held ones their release frees, as one
/// exclusive step: a refusal's line and the pet's cooldown signals fire before it returns, as the
/// local failure (`0x808200`) raises inside the send.
pub(crate) fn send_trajectory_casts(world: &mut World) {
    if let Err(e) = world.run_system_cached(send_trajectory_casts_body) {
        if !matches!(e, bevy::ecs::system::RegisteredSystemError::Skipped(_)) {
            crate::ui_host::script_calls::step_ran::<(), _>(Err(e));
        }
    }
}

/// [`send_trajectory_casts`]'s body; its commands, the refusals' raises among them, apply as it
/// returns.
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // a Bevy system's full input set
fn send_trajectory_casts_body(
    mut casts: ResMut<TrajectoryCasts>,
    net: Option<Res<benilla_session::net::NetCommands>>,
    mover: Query<
        (
            Entity,
            &benilla_session::net::Guid,
            Option<&super::Vehicle>,
            Option<&super::aim::MoveFlags2>,
            Option<&crate::units::entities::CollisionHeight>,
            Option<&benilla_session::net::ObjectStore>,
            Option<&crate::units::creature_anim::Casting>,
        ),
        With<benilla_session::net::ActiveMover>,
    >,
    player: Option<Res<crate::player::Player>>,
    own: Query<&benilla_session::net::ObjectStore, With<benilla_session::net::SelfPlayer>>,
    self_guid: Option<Res<benilla_session::net::SelfGuid>>,
    tables: Res<super::VehicleTables>,
    aim: Res<super::aim::VehicleAim>,
    spells: Option<Res<crate::windows::action::Spells>>,
    visuals: Option<Res<crate::units::creature_anim::SpellVisuals>>,
    units: crate::units::entities::AttachPosQuery,
    joints: Query<&GlobalTransform>,
    world: benilla_world::collision::WorldCollision,
    (
        mut targeting,
        mods,
        mut memory,
        time,
        mut keys,
        mut anims,
        mut local_gos,
        rigs,
        anim_data,
        anim_clock,
        (mut ecs, pet_bar, index, stores, skill_lines, items),
    ): (
        ResMut<super::targeting::TrajectoryTargeting>,
        Option<Res<crate::spell::SpellModifiers>>,
        Local<ShotMemory>,
        Res<Time<Real>>,
        MessageReader<crate::units::creature_anim::AnimSoundEvent>,
        (
            Option<MessageWriter<crate::units::creature_anim::CastEvent>>,
            Option<ResMut<crate::units::creature_anim::PlaySeq>>,
        ),
        Option<ResMut<LocalTrajectoryGos>>,
        Query<(
            &crate::units::creature_anim::AnimDriver,
            &benilla_world::rig_anim::AnimPlayer,
            &benilla_assets::ModelAnimations,
        )>,
        Option<Res<crate::units::creature_anim::AnimData>>,
        Option<Res<benilla_world::rig_anim::AnimClock>>,
        (
            Commands,
            Option<Res<crate::windows::pet::PetBar>>,
            Option<Res<benilla_session::net::GuidIndex>>,
            Query<&benilla_session::net::ObjectStore>,
            Option<Res<crate::windows::spellbook::SkillLines>>,
            Option<Res<crate::items::Items>>,
        ),
    ),
) {
    let now = time.elapsed_secs_f64();
    let now_ms = anim_clock.map_or((now * 1000.0) as i64, |c| c.now_ms);
    if let Some(l) = local_gos.as_mut().filter(|l| !l.sent.is_empty()) {
        l.sent.retain(|&(_, _, at, _)| now - at < LOCAL_GO_WAIT_S);
    }
    let released = |mover: Entity, keys: &[(Entity, [u8; 4])]| {
        keys.iter()
            .any(|&(e, ident)| e == mover && RELEASE_IDENTS.contains(&ident))
    };
    let catalog = anim_data.as_deref().map(|d| &d.0);
    let oneshot_live = |mover: Entity| {
        rigs.get(mover).ok().is_some_and(|(drv, player, anims)| {
            crate::units::creature_anim::oneshot_is_live(drv, player, anims, catalog, now_ms)
        })
    };
    let keys: Vec<(Entity, [u8; 4])> = keys.read().map(|k| (k.entity, k.ident)).collect();
    let active_mover = mover.single().ok();
    // Clear any held cast or pending final aim if the active mover changed or vanished (`0x80de60`),
    // or if a cast-time trajectory spell was interrupted before finishing.
    if let Some(h) = memory.held {
        if active_mover.is_none_or(|(e, ..)| e != h.mover) {
            memory.held = None;
        }
    }
    if let Some(f) = &mut memory.final_aim {
        match active_mover {
            Some((e, .., casting)) if e == f.mover => {
                if casting.is_some_and(|c| c.spell_id == f.spell_id) {
                    f.saw_casting = true;
                } else if f.saw_casting && now < f.due_s {
                    memory.final_aim = None;
                }
            }
            _ => {
                memory.final_aim = None;
            }
        }
    }
    // The held cast goes on its release, aimed now.
    let mut todo: Vec<(TrajectoryCast, bool)> = std::mem::take(&mut casts.0)
        .into_iter()
        .map(|c| (c, false))
        .collect();
    // Whether a cast was held as this frame's presses ran: the press runs ahead of the release, so
    // it still meets the delayed cast (`0x809f80`, error 105).
    let held_at_press = memory.held.is_some();
    if let Some(h) = &mut memory.held {
        let keyframe = released(h.mover, &keys);
        let live = oneshot_live(h.mover);
        if release_ready(keyframe, live, &mut h.saw_oneshot, now - h.since_s) {
            let h = *h;
            debug!(
                "vehicle: held trajectory cast {} released after {:.3} s{}",
                h.cast.spell_id,
                now - h.since_s,
                if keyframe { "" } else { " (anim end)" }
            );
            memory.held = None;
            todo.push((h.cast, true));
        }
    }
    let final_due = memory.final_aim.as_mut().and_then(|f| {
        if now < f.due_s {
            return None;
        }
        if !f.at_release {
            return Some(*f);
        }
        let keyframe = released(f.mover, &keys);
        let live = oneshot_live(f.mover);
        release_ready(keyframe, live, &mut f.saw_oneshot, now - f.due_s).then_some(*f)
    });
    if todo.is_empty() && final_due.is_none() {
        return;
    }
    let (Some(net), Some(player)) = (net, player) else {
        return;
    };
    let Some((entity, guid, vehicle, flags2, height, store, casting)) = active_mover else {
        memory.final_aim = None;
        debug!("vehicle: {} trajectory casts with no mover", todo.len());
        // `0x80b3a6`: no mover as caster fails each unreported, releasing its record.
        let refused = todo.into_iter().map(|(c, _)| (c, None)).collect();
        refuse_casts(&mut ecs, &mut targeting, refused);
        return;
    };
    // The flight from the mover's aim this frame, for spell `def`'s missile row.
    let fly_now = |missile: &SpellMissileRec| {
        let launch = crate::units::entities::aim_launch_pos(entity, &units, &joints)?;
        let from = aim_from(
            missile,
            vehicle.and_then(|v| tables.vehicle(v.id)),
            &aim,
            &player,
            launch,
            height,
        );
        Some(fly(&from, rand::random::<f32>, world_hit(&world)))
    };
    let pose = (
        player.move_flags(),
        flags2.map_or(0, |f| f.0),
        benilla_assets::coords::bevy_to_wow(player.pos),
        player.facing().rem_euclid(std::f32::consts::TAU),
    );
    // The final aim of a cast whose time has run (`0x6fd6b0`).
    if let Some(f) = final_due {
        memory.final_aim = None;
        let missile = spells
            .as_deref()
            .and_then(|s| s.catalog.get(f.spell_id))
            .zip(visuals.as_deref())
            .and_then(|(d, v)| v.0.missile(d.missile));
        if let Some(shot) = missile.and_then(fly_now).filter(|_| guid.0 == f.caster) {
            debug!(
                "vehicle: trajectory {} final aim pitch {:.3} speed {:.2}",
                f.spell_id, shot.pitch, shot.speed
            );
            let _ = net.0.send(ClientCommand::UpdateMissileTrajectory {
                caster: f.caster,
                spell_id: f.spell_id,
                shot: TrajectoryShot {
                    source: shot.launch.to_array(),
                    dest: shot.impact.to_array(),
                    pitch: shot.pitch,
                    speed: shot.speed,
                },
                flags: pose.0,
                flags2: pose.1,
                pos: pose.2,
                orientation: pose.3,
            });
        }
    }
    // Each refused cast and the reason it reports: its failure releases its record (`0x808200`,
    // `0x8054f0`), as an answer would.
    let mut refused: Vec<(TrajectoryCast, Option<u8>)> = Vec::new();
    // The pet's history as this loop's sends leave it: each send starts its GCD at once
    // (`0x80ac90`'s tail), so a later cast of the frame reads it; the resource's start applies
    // with the frame's commands.
    let mut history = pet_bar.as_deref().map(|b| b.cooldowns.clone());
    let spell_mods = mods.as_deref().cloned().unwrap_or_default();
    let speed = crate::spell::cast_speed(store.map(|s| &s.0));
    // `0x8054c0`-`0x8054e5`: the selection update takes the active player or its controlled unit (`0x7fe8d0`) with a non-zero count.
    let active = self_guid.as_deref().and_then(|g| g.0);
    let controlled = own.iter().next().and_then(|s| s.0.unit_pet_guid());
    let selects = |cast: &TrajectoryCast| {
        crate::spell::selects_unit(active, controlled, Some(cast.caster), cast.count)
    };
    for (cast, freed) in todo {
        // `0x80b3a6`: a caster that is not the active mover fails unreported.
        if guid.0 != cast.caster {
            debug!(
                "vehicle: trajectory cast {} from {:#x}, not the mover",
                cast.spell_id, cast.caster
            );
            refused.push((cast, None));
            continue;
        }
        let Some((def, missile)) = spells
            .as_deref()
            .and_then(|s| s.catalog.get(cast.spell_id))
            .zip(visuals.as_deref())
            .and_then(|(d, v)| Some((d, v.0.missile(d.missile)?)))
        else {
            refused.push((cast, None));
            continue;
        };
        // The not-ready leg (`0x739650`): a released cast is cast anew (`0x80de60`), so a GCD
        // started over the hold refuses it, and a press reads a send this frame made ahead of it.
        let now_i = std::time::Instant::now();
        if history
            .as_ref()
            .is_some_and(|h| h.not_ready(cast.spell_id, 0, Some(def), now_i))
        {
            debug!(
                "vehicle: trajectory cast {} refused, not ready{}",
                cast.spell_id,
                if freed { " at its release" } else { "" }
            );
            refused.push((cast, Some(NOT_READY)));
            continue;
        }
        // A release is a second cast attempt (`0x80de60` -> `0x80cce0`), so it clicks again (`0x80d6de`-`0x80d70f`).
        if freed {
            let click = crate::spell::CastSound::of_spell(def);
            ecs.queue(move |world: &mut World| click.play(world));
        }
        // The trajectory test's cast time (`0x809f80` -> `0x809fd5` -> `0x7ff180`), unclamped.
        let lookup = |guid: u64| {
            let &entity = index.as_deref()?.0.get(&guid)?;
            stores.get(entity).ok().map(|s| &s.0)
        };
        let cast_ms = spells.as_deref().map_or(0, |s| {
            let facts = crate::spell::unit_cast_facts(
                def,
                cast.spell_id,
                store.map_or(0, |s| s.0.unit_pet_number()),
                own.iter().next(),
                pet_bar.as_deref().map_or(0, |b| b.spells.pet_guid),
                skill_lines.as_deref().map(|s| &*s.catalog),
                Some(&s.catalog),
                &lookup,
                items.as_deref(),
            );
            s.cast_time(def, &spell_mods, &facts, true)
        });
        let stages = visuals.as_deref().and_then(|v| {
            v.0.stages(crate::units::creature_anim::spell_visual::spell_visual_id(
                def,
            ))
        });
        let kit = stages.and_then(|st| visuals.as_deref()?.0.kit(st.cast));
        // The aim preview draws the spell sent (`0x6fbf90`), and its cast leg holds a cast the
        // reference holds for its animation (`0x809f80`).
        let instant_missile =
            cast_ms <= 0 && casting.is_none() && stages.is_some_and(|s| s.missile_gate != 0);
        let held =
            cast_ms <= 0 && super::targeting::held_until_release(casting.is_some(), stages, kit);
        if !freed {
            // `0x809f80`: refuse while a cast-time trajectory update is pending (error 105).
            if memory.final_aim.is_some() {
                debug!(
                    "vehicle: trajectory cast {} refused, final aim pending",
                    cast.spell_id
                );
                refused.push((cast, Some(IN_PROGRESS)));
                continue;
            }
            if held {
                let latched = rigs
                    .get(entity)
                    .ok()
                    .and_then(|(drv, ..)| drv.special_idle());
                if press_in_progress(
                    held_at_press || memory.held.is_some(),
                    latched,
                    kit.and_then(|k| k.anim_id),
                ) {
                    debug!(
                        "vehicle: trajectory cast {} refused, one is held or its throw plays",
                        cast.spell_id
                    );
                    refused.push((cast, Some(IN_PROGRESS)));
                    continue;
                }
                // Drop any stale local-GO suppression left behind by a previously failed cast.
                if let Some(l) = local_gos.as_mut() {
                    l.take(entity, cast.spell_id);
                }
                targeting.sent(cast.caster, cast.count, cast.spell_id, true);
                // The press plays the cast's visuals, its kit's animation and sound among them
                // (`0x809f80`), through the GO's own kit play; its release sends the cast.
                let (events, seq) = &mut anims;
                if let Some(events) = events.as_mut() {
                    events.write(crate::units::creature_anim::CastEvent {
                        entity,
                        spell_id: cast.spell_id,
                        kind: crate::units::creature_anim::CastEventKind::Go { ends_cast: false },
                        cast_count: cast.count,
                        seq: seq.as_mut().map_or(0, |s| s.next()),
                    });
                }
                debug!(
                    "vehicle: trajectory cast {} held for its animation's release",
                    cast.spell_id
                );
                memory.held = Some(HeldCast {
                    cast,
                    mover: entity,
                    since_s: now,
                    saw_oneshot: false,
                });
                continue;
            }
            targeting.sent(cast.caster, cast.count, cast.spell_id, false);
        }
        let Some(shot) = fly_now(missile) else {
            // `0x809f80`: no trajectory computes, error 0x1c.
            refused.push((cast, Some(ERROR)));
            continue;
        };
        debug!(
            "vehicle: trajectory cast {} pitch {:.3} speed {:.2} lands in {:.2} s at {:?}",
            cast.spell_id, shot.pitch, shot.speed, shot.time, shot.impact
        );
        // A released held cast (or an unheld instant trajectory cast) flies its missile locally
        // at once (`0x809f80`, `0x80de60`); its server GO skips its cast kit and missile spawn
        // (`0x80e1b0`).
        let launch_local = freed || instant_missile;
        if launch_local {
            if !freed {
                if let Some(l) = local_gos.as_mut() {
                    l.take(entity, cast.spell_id);
                }
                let (events, seq) = &mut anims;
                if let Some(events) = events.as_mut() {
                    events.write(crate::units::creature_anim::CastEvent {
                        entity,
                        spell_id: cast.spell_id,
                        kind: crate::units::creature_anim::CastEventKind::Go { ends_cast: false },
                        cast_count: cast.count,
                        seq: seq.as_mut().map_or(0, |s| s.next()),
                    });
                }
            }
            let seq = anims.1.as_mut().map_or(0, |s| s.next());
            if let Some(l) = local_gos.as_mut() {
                l.record(entity, cast.spell_id, now, seq);
                l.launches.push(LocalTrajectoryLaunch {
                    caster: entity,
                    spell_id: cast.spell_id,
                    dest: benilla_assets::coords::wow_to_bevy(shot.impact.to_array()),
                    trajectory: crate::units::creature_anim::Trajectory {
                        pitch: shot.pitch,
                        speed: shot.speed,
                        delay: shot.time,
                        caster: cast.caster,
                        cast_id: cast.count,
                    },
                    seq,
                });
            }
        }
        // `0x80b4ac`: the stops run in the send, for a held cast at its release.
        crate::spell::stop_for_cast(&mut ecs, Some(cast.caster), cast.spell_id);
        let _ = net.0.send(ClientCommand::PetCastTrajectory {
            count: cast.count,
            pet_guid: cast.caster,
            spell_id: cast.spell_id,
            shot: TrajectoryShot {
                source: shot.launch.to_array(),
                dest: shot.impact.to_array(),
                pitch: shot.pitch,
                speed: shot.speed,
            },
            flags: pose.0,
            flags2: pose.1,
            pos: pose.2,
            orientation: pose.3,
        });
        // `0x805330`'s end (`0x8054c0`-`0x8054e5`) runs the selection update before the cooldown start (`0x80b583`), for a held cast at its release.
        if selects(&cast) {
            ecs.queue(selection_now);
        }
        // The GCD starts at the send (`0x80ac90`'s tail), for a held cast at its release.
        if let Some(h) = history.as_mut() {
            h.start_gcd(cast.spell_id, def, now_i, &spell_mods, speed);
        }
        crate::spell::start_pet_gcd(&mut ecs, cast.spell_id, spell_mods.clone(), speed, None);
        // A cast with a cast time sends its final aim once the time has run (`0x6fbe50`), at the
        // missile's release for a kit with an animation (`0x6fbf90`'s tail).
        if cast_ms > 0 && missile.flags & 0x1 != 0 {
            memory.final_aim = Some(FinalAim {
                caster: cast.caster,
                spell_id: cast.spell_id,
                mover: entity,
                due_s: now + f64::from(cast_ms) / 1000.0,
                at_release: super::targeting::held_until_release(false, stages, kit),
                saw_casting: false,
                saw_oneshot: false,
            });
        }
    }
    refuse_casts(&mut ecs, &mut targeting, refused);
}

/// The send as the cast router's tests run it, after the frame's `Update`.
#[cfg(test)]
pub(crate) fn add_send_for_tests(app: &mut App) {
    app.init_resource::<TrajectoryCasts>()
        .init_resource::<LocalTrajectoryGos>()
        .init_resource::<super::VehicleTables>()
        .init_resource::<super::aim::VehicleAim>()
        .init_resource::<super::targeting::TrajectoryTargeting>()
        .init_resource::<crate::player::Player>()
        .add_message::<crate::units::creature_anim::AnimSoundEvent>()
        .add_systems(Last, send_trajectory_casts);
}

/// `0x53b480`'s selection update, and the listeners it raises, in its own turn.
fn selection_now(world: &mut World) {
    if let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
        crate::windows::action::signals::selection(&mut ui);
    }
    crate::ui_host::script::live::fire_handler_events(world);
}

/// `SPELL_FAILED_NOT_READY`, `SPELL_FAILED_SPELL_IN_PROGRESS` and `SPELL_FAILED_ERROR` on the wire.
const NOT_READY: u8 = 0x3c;
const IN_PROGRESS: u8 = 0x61;
const ERROR: u8 = 0x1c;

/// The local failure of each refused trajectory cast (`0x808200`): the reason shown (`None` is
/// `DONT_REPORT`, which shows nothing), the record's end (`0x808b75`), then its whole finish
/// (`0x808b7f` -> `0x8054f0`: chain, release, gated selection), one finish per refused cast.
fn refuse_casts(
    ecs: &mut Commands,
    targeting: &mut super::targeting::TrajectoryTargeting,
    refused: Vec<(TrajectoryCast, Option<u8>)>,
) {
    if refused.is_empty() {
        return;
    }
    for (cast, _) in &refused {
        targeting.refused(cast.caster, cast.count);
    }
    ecs.queue(move |world: &mut World| {
        let active = world
            .get_resource::<benilla_session::net::SelfGuid>()
            .and_then(|g| g.0);
        let controlled = world
            .query_filtered::<&benilla_session::net::ObjectStore, With<benilla_session::net::SelfPlayer>>()
            .iter(world)
            .next()
            .and_then(|s| s.0.unit_pet_guid());
        let targets: Vec<u64> = refused
            .iter()
            .map(|&(cast, _)| {
                world
                    .get_resource::<crate::spell::PendingCast>()
                    .and_then(|p| p.find(cast.spell_id, cast.count))
                    .map_or(0, |r| r.target)
            })
            .collect();
        {
            let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() else {
                return;
            };
            for (&(cast, reason), target) in refused.iter().zip(targets) {
                let reason = reason.unwrap_or(benilla_ui::frames::action::cast_fail::DONT_REPORT);
                let gate = crate::spell::finishes_for(active, controlled, Some(cast.caster));
                let tail = crate::windows::cast::RefusalTail {
                    caster: cast.caster,
                    count: cast.count,
                    unit: (Some(cast.caster) != active).then_some(cast.caster),
                    gate,
                    target,
                };
                ui.cast_edge(crate::windows::cast::CastBarEdge::Refused {
                    fail: crate::windows::action::CastFail::local(cast.spell_id, reason),
                    tail: Some(tail),
                });
                ui.cast_edge(crate::windows::cast::CastBarEdge::RefusalFinish(
                    crate::spell::RefusalFinish {
                        spell_id: cast.spell_id,
                        cast_count: cast.count,
                        caster: cast.caster,
                        unit: tail.unit,
                        gate,
                        target,
                    },
                ));
            }
        }
        crate::ui_host::script::live::fire_handler_events(world);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refused trajectory cast fails locally (`0x808200`): its record is released, as no answer
    /// comes for a cast never sent, its reason is shown unless it is unreported, and the held cast
    /// it names ends ([`super::super::targeting`]'s own test).
    #[test]
    fn a_refused_cast_releases_its_record_and_shows_its_reason() {
        use crate::spell::{PendingCast, PendingRecord};
        use bevy::ecs::system::RunSystemOnce;
        const PET: u64 = 0xF150_0000_0000_0001;
        const GLAIVE: u32 = 66456;
        let mut world = World::new();
        world.init_resource::<PendingCast>();
        world.init_resource::<crate::spell::QueuedMeleeSpell>();
        world.init_resource::<benilla_session::net::GuidIndex>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<crate::windows::action::RefusalsSeen>();
        world.init_resource::<super::super::targeting::TrajectoryTargeting>();
        let pet = world
            .spawn(benilla_session::net::ObjectStore(
                benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_OBJECT_TYPE,
                    0x9,
                )]),
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(PET, pet);
        {
            let mut pending = world.resource_mut::<PendingCast>();
            for count in [3, 4, 5] {
                pending.file(PendingRecord {
                    pet: true,
                    ..PendingRecord::player(GLAIVE, count, PET)
                });
            }
        }
        world
            .resource_mut::<super::super::targeting::TrajectoryTargeting>()
            .sent(PET, 3, GLAIVE, true);
        let cast = |count| TrajectoryCast {
            caster: PET,
            spell_id: GLAIVE,
            count,
        };
        world
            .run_system_once(
                move |mut ecs: Commands,
                      mut targeting: ResMut<super::super::targeting::TrajectoryTargeting>| {
                    refuse_casts(
                        &mut ecs,
                        &mut targeting,
                        vec![(cast(3), Some(NOT_READY)), (cast(4), None)],
                    );
                },
            )
            .expect("one-shot");
        let left: Vec<u8> = world
            .resource::<PendingCast>()
            .records()
            .iter()
            .map(|r| r.count)
            .collect();
        assert_eq!(
            left,
            vec![5],
            "the refused records are released, the third kept"
        );
        assert_eq!(
            crate::windows::action::take_refusals(&mut world),
            vec![crate::windows::action::CastFail::local(GLAIVE, NOT_READY)],
            "the not-ready refusal shows, the unreported one does not"
        );
    }

    /// `0x805501`-`0x805518`: the finish's chain gate is the caster alone, so a zero-count refused trajectory cast still chains (`0x80551e`), while its selection update stays off (`0x8055ab`).
    #[test]
    fn a_zero_count_refused_trajectory_cast_still_chains() {
        use benilla_protocol::field::FIELD_OBJECT_TYPE;
        use bevy::ecs::system::RunSystemOnce;
        const SHOT: u32 = 9501;
        const NEXT: u32 = 9502;
        const ME: u64 = 0x5E1F;
        let mut app = crate::game_plugins::schedule_tests::headless_client();
        let (tx, rx) = crossbeam_channel::unbounded();
        {
            let world = app.world_mut();
            world.insert_resource(benilla_session::net::NetCommands(tx));
            world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
            world.insert_resource(crate::windows::action::Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(
                    [
                        (
                            SHOT,
                            benilla_formats::SpellDisplay {
                                name: "Shot".into(),
                                modal_next_spell: NEXT,
                                ..Default::default()
                            },
                        ),
                        (
                            NEXT,
                            benilla_formats::SpellDisplay {
                                name: "Next".into(),
                                targets: 0,
                                ..Default::default()
                            },
                        ),
                    ]
                    .into_iter()
                    .collect(),
                ),
                ..crate::windows::action::Spells::empty_for_tests()
            });
            let me = world
                .spawn((
                    benilla_session::net::SelfPlayer,
                    benilla_session::net::Guid(ME),
                    benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(
                        &[(FIELD_OBJECT_TYPE, 0x19)],
                    )),
                ))
                .id();
            world
                .resource_mut::<benilla_session::net::GuidIndex>()
                .0
                .insert(ME, me);
            world
                .resource_mut::<super::super::targeting::TrajectoryTargeting>()
                .sent(ME, 0, SHOT, true);
        }
        let cast = TrajectoryCast {
            caster: ME,
            spell_id: SHOT,
            count: 0,
        };
        app.world_mut()
            .run_system_once(
                move |mut ecs: Commands,
                      mut targeting: ResMut<super::super::targeting::TrajectoryTargeting>| {
                    refuse_casts(&mut ecs, &mut targeting, vec![(cast, Some(NOT_READY))]);
                },
            )
            .expect("one-shot");
        let sent: Vec<benilla_session::net::ClientCommand> = rx.try_iter().collect();
        assert!(
            sent.iter().any(|c| matches!(
                c,
                benilla_session::net::ClientCommand::CastSpell { spell_id, .. } if *spell_id == NEXT
            )),
            "the chain runs at count 0: {sent:?}"
        );
    }

    const SIGNAL_SHOT: u32 = 62306;
    const SIGNAL_VISUAL: u32 = 70;
    const SIGNAL_KIT: u32 = 40;
    const SIGNAL_MISSILE: u32 = 5;
    const SIGNAL_ANIM: u16 = 107;
    const SIGNAL_PET: u64 = 0xF150_0000_0000_0001;
    const SIGNAL_ME: u64 = 0x1;

    /// The cast-signal events a Lua listener saw, in order.
    fn seen(app: &App) -> String {
        app.world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .eval::<String>("return table.concat(Seen, ',')")
            .unwrap()
    }

    /// A bare app carrying the trajectory send, with our controlled pet or another unit the active mover; `held` holds the cast for its animation.
    fn trajectory_signal_app(
        held: bool,
        controlled: bool,
    ) -> (App, crossbeam_channel::Receiver<ClientCommand>, Entity) {
        use bevy::prelude::*;
        use std::collections::HashMap;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_message::<crate::units::creature_anim::CastEvent>()
            .add_message::<crate::units::creature_anim::AnimSoundEvent>();
        app.add_plugins((
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
        ));
        app.init_asset::<Mesh>()
            .init_resource::<crate::units::creature_anim::PlaySeq>();
        app.finish();
        app.cleanup();
        crate::units::vehicle::add_send_for_tests(&mut app);
        let (net, sent) = crossbeam_channel::unbounded();
        app.insert_resource(benilla_session::net::NetCommands(net));
        app.insert_resource(crate::units::creature_anim::SpellVisuals(
            benilla_formats::SpellVisualCatalog::from_tables(
                HashMap::from([(
                    SIGNAL_VISUAL,
                    benilla_formats::VisualStages {
                        cast: SIGNAL_KIT,
                        missile_gate: 1,
                        flags: if held { 0 } else { 0x4 },
                        ..Default::default()
                    },
                )]),
                HashMap::from([(
                    SIGNAL_KIT,
                    benilla_formats::VisualKit {
                        anim_id: Some(SIGNAL_ANIM),
                        ..Default::default()
                    },
                )]),
            )
            .with_missile(
                SIGNAL_MISSILE,
                SpellMissileRec {
                    flags: 0x1,
                    pitch_min: 0.4,
                    pitch_max: 0.6,
                    speed_min: 10.0,
                    speed_max: 50.0,
                    gravity: 20.0,
                    ..Default::default()
                },
            ),
        ));
        app.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(
                    SIGNAL_SHOT,
                    benilla_formats::SpellDisplay {
                        visual: SIGNAL_VISUAL,
                        missile: SIGNAL_MISSILE,
                        speed: 24.0,
                        flies_aim: true,
                        start_recovery_category: 133,
                        start_recovery_ms: 1500,
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            ),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        app.init_resource::<crate::windows::pet::PetBar>();
        app.init_resource::<crate::windows::action::usable_cache::UsableCaches>();
        app.init_resource::<crate::ui_host::script::live::UiEvents>();
        app.init_resource::<benilla_session::net::GuidIndex>();
        app.init_resource::<crate::spell::PendingCast>();
        app.init_resource::<crate::spell::QueuedMeleeSpell>();
        app.init_resource::<crate::windows::cast::UnitCasts>();
        app.init_resource::<crate::ui_host::script::UiClock>();
        app.init_resource::<crate::units::names::NameCache>();
        app.world_mut()
            .insert_resource(benilla_session::net::SelfGuid(Some(SIGNAL_ME)));
        let script = benilla_ui::script::UiScript::new().expect("a VM");
        script
            .run(
                r#"Seen = {}
                   local l = CreateFrame("Frame")
                   for _, e in ipairs({'ACTIONBAR_UPDATE_STATE', 'CURRENT_SPELL_CAST_CHANGED',
                                       'ACTIONBAR_UPDATE_COOLDOWN', 'SPELL_UPDATE_COOLDOWN',
                                       'PET_BAR_UPDATE_COOLDOWN', 'UNIT_SPELLCAST_FAILED_QUIET'}) do
                       l:RegisterEvent(e)
                   end
                   l:SetScript("OnEvent", function(_, e, ...)
                       if e == 'UNIT_SPELLCAST_FAILED_QUIET' then
                           local unit, name, rank, count = ...
                           table.insert(Seen, e .. ':' .. tostring(unit) .. ':' .. tostring(name) .. ':' .. tostring(count))
                       else
                           table.insert(Seen, e)
                       end
                   end)"#,
            )
            .expect("the listener registers");
        app.world_mut().insert_non_send_resource(script);
        let mover =
            app.world_mut()
                .spawn((
                    Transform::default(),
                    GlobalTransform::default(),
                    benilla_session::net::Guid(SIGNAL_PET),
                    benilla_session::net::ActiveMover,
                    benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(
                        &[(benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9)],
                    )),
                ))
                .id();
        let pet = if controlled { SIGNAL_PET } else { 0x99 };
        let me = app
            .world_mut()
            .spawn((
                benilla_session::net::SelfPlayer,
                benilla_session::net::Guid(SIGNAL_ME),
                Transform::default(),
                GlobalTransform::default(),
                benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_UNIT_SUMMON, pet as u32),
                    (
                        benilla_protocol::field::FIELD_UNIT_SUMMON + 1,
                        (pet >> 32) as u32,
                    ),
                ])),
            ))
            .id();
        let index = &mut app
            .world_mut()
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0;
        index.insert(SIGNAL_ME, me);
        index.insert(SIGNAL_PET, mover);
        (app, sent, mover)
    }

    /// `0x8054c0`-`0x8054e5`: an unheld aimed pet send runs the selection update before the cooldown start (`0x80b583`).
    #[test]
    fn an_unheld_trajectory_send_runs_the_selection_update_before_its_cooldown() {
        let (mut app, sent, _mover) = trajectory_signal_app(false, true);
        app.world_mut()
            .resource_mut::<crate::units::vehicle::TrajectoryCasts>()
            .0
            .push(crate::units::vehicle::TrajectoryCast {
                caster: SIGNAL_PET,
                spell_id: SIGNAL_SHOT,
                count: 1,
            });
        app.update();
        assert!(matches!(
            sent.try_recv(),
            Ok(benilla_session::net::ClientCommand::PetCastTrajectory { spell_id, .. }) if spell_id == SIGNAL_SHOT
        ));
        assert_eq!(
            seen(&app),
            "ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,ACTIONBAR_UPDATE_COOLDOWN,SPELL_UPDATE_COOLDOWN,PET_BAR_UPDATE_COOLDOWN"
        );
    }

    /// `0x80a183`, `0x80a190`, `0x80de60`: a held press fires no selection update; its release does, before the cooldown signals.
    #[test]
    fn a_held_trajectory_press_runs_the_selection_update_at_its_release() {
        let (mut app, sent, mover) = trajectory_signal_app(true, true);
        app.world_mut()
            .resource_mut::<crate::units::vehicle::TrajectoryCasts>()
            .0
            .push(crate::units::vehicle::TrajectoryCast {
                caster: SIGNAL_PET,
                spell_id: SIGNAL_SHOT,
                count: 1,
            });
        crate::sound::ui::played::take();
        app.update();
        assert!(sent.try_recv().is_err(), "the held press sends nothing");
        assert_eq!(seen(&app), "", "the held press runs no selection update");
        assert!(crate::sound::ui::played::take().is_empty());
        app.world_mut()
            .write_message(crate::units::creature_anim::AnimSoundEvent {
                entity: mover,
                ident: *b"$CSL",
                data: 0,
                anim_id: 0,
                pos: None,
                effect: None,
            });
        app.update();
        // The release is a second cast attempt (`0x80de60`), which clicks.
        assert_eq!(
            crate::sound::ui::played::take(),
            ["KitName(\"GAMESPELLACTIVATE\")"]
        );
        assert!(matches!(
            sent.try_recv(),
            Ok(benilla_session::net::ClientCommand::PetCastTrajectory { spell_id, .. }) if spell_id == SIGNAL_SHOT
        ));
        assert_eq!(
            seen(&app),
            "ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,ACTIONBAR_UPDATE_COOLDOWN,SPELL_UPDATE_COOLDOWN,PET_BAR_UPDATE_COOLDOWN"
        );
    }

    /// `0x809fcc`-`0x809fe1`, `0x80a05f`: an aimed press is held for its animation when its live, unclamped cast time is at or below zero, and sent at once otherwise.
    #[test]
    fn an_aimed_press_is_held_by_its_live_cast_time() {
        use benilla_protocol::field as f;
        // Our speed, the mover's, and the mover's pet number.
        for (name, base_ms, attributes, speeds, pet_number, held) in [
            ("a cast time", 1500, 0, (1.0f32, 1.0f32), 0, false),
            ("below zero", -100, 0, (1.0, 1.0), 0, true),
            ("hasted to nothing", 1, 0, (0.3, 1.0), 0, true),
            ("a ranged instant", 0, 0x2, (1.0, 1.0), 0, false),
            ("a numbered mover, our haste", 1, 0, (0.3, 1.0), 7, false),
            ("a numbered mover, its haste", 1, 0, (1.0, 0.3), 7, true),
        ] {
            let (mut app, sent, mover) = trajectory_signal_app(true, true);
            let world = app.world_mut();
            {
                let mut spells = world.resource_mut::<crate::windows::action::Spells>();
                let def = benilla_formats::SpellDisplay {
                    visual: SIGNAL_VISUAL,
                    missile: SIGNAL_MISSILE,
                    speed: 24.0,
                    flies_aim: true,
                    casting_time_index: 7,
                    attributes,
                    ..Default::default()
                };
                spells.catalog = benilla_formats::SpellCatalog::from_displays(
                    [(SIGNAL_SHOT, def)].into_iter().collect(),
                );
                spells.cast_times = benilla_formats::SpellCastTimeCatalog::from_rows([(
                    7,
                    benilla_formats::SpellCastTime {
                        base_ms,
                        per_level_ms: 0,
                        minimum_ms: -1000,
                    },
                )]);
            }
            let store = |pairs: &[(u16, u32)]| {
                benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs))
            };
            world.entity_mut(mover).insert(store(&[
                (f::FIELD_OBJECT_TYPE, 0x9),
                (f::FIELD_UNIT_PETNUMBER, pet_number),
                (f::FIELD_UNIT_MOD_CAST_SPEED, speeds.1.to_bits()),
            ]));
            let me = world.resource::<benilla_session::net::GuidIndex>().0[&SIGNAL_ME];
            world.entity_mut(me).insert(store(&[
                (f::FIELD_OBJECT_TYPE, 0x19),
                (f::FIELD_UNIT_MOD_CAST_SPEED, speeds.0.to_bits()),
                (f::FIELD_UNIT_SUMMON, SIGNAL_PET as u32),
                (f::FIELD_UNIT_SUMMON + 1, (SIGNAL_PET >> 32) as u32),
            ]));
            world
                .resource_mut::<crate::units::vehicle::TrajectoryCasts>()
                .0
                .push(crate::units::vehicle::TrajectoryCast {
                    caster: SIGNAL_PET,
                    spell_id: SIGNAL_SHOT,
                    count: 1,
                });
            app.update();
            let casts = sent
                .try_iter()
                .filter(|c| {
                    matches!(
                        c,
                        ClientCommand::PetCastTrajectory { spell_id, .. } if *spell_id == SIGNAL_SHOT
                    )
                })
                .count();
            assert_eq!(casts, usize::from(!held), "{name}");
            app.world_mut()
                .write_message(crate::units::creature_anim::AnimSoundEvent {
                    entity: mover,
                    ident: *b"$CSL",
                    data: 0,
                    anim_id: 0,
                    pos: None,
                    effect: None,
                });
            app.update();
            assert_eq!(
                sent.try_iter()
                    .filter(|c| matches!(c, ClientCommand::PetCastTrajectory { .. }))
                    .count(),
                usize::from(held),
                "{name}, at the release"
            );
        }
    }

    /// `0x808b7f` -> `0x8054f0` -> `0x8055b5`: a refused aimed pet cast runs the selection update for our controlled unit with a non-zero count alone.
    #[test]
    fn a_refused_trajectory_cast_runs_the_selection_update_for_our_controlled_unit() {
        let refused = |controlled: bool, count: u8| -> String {
            let (mut app, sent, _mover) = trajectory_signal_app(false, controlled);
            app.world_mut()
                .resource_mut::<crate::units::vehicle::TrajectoryCasts>()
                .0
                .push(crate::units::vehicle::TrajectoryCast {
                    caster: SIGNAL_PET,
                    spell_id: 0xDEAD,
                    count,
                });
            app.update();
            assert!(sent.try_recv().is_err(), "the refused cast sends nothing");
            seen(&app)
        };
        assert_eq!(
            refused(true, 1),
            "UNIT_SPELLCAST_FAILED_QUIET:pet::1,\
             ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED",
            "our controlled unit"
        );
        assert_eq!(refused(false, 1), "", "another caster");
        assert_eq!(
            refused(true, 0),
            "UNIT_SPELLCAST_FAILED_QUIET:pet::0",
            "a zero count still ends the cast, with no selection update"
        );
    }

    /// Two aimed casts refused in one frame each end and finish on their own, the first whole before the second (`0x808b75`, `0x808b7f`).
    #[test]
    fn each_refused_trajectory_cast_ends_and_finishes_in_turn() {
        let (mut app, _sent, _mover) = trajectory_signal_app(false, true);
        for count in [1, 2] {
            app.world_mut()
                .resource_mut::<crate::units::vehicle::TrajectoryCasts>()
                .0
                .push(crate::units::vehicle::TrajectoryCast {
                    caster: SIGNAL_PET,
                    spell_id: 0xDEAD,
                    count,
                });
        }
        app.update();
        assert_eq!(
            seen(&app),
            "UNIT_SPELLCAST_FAILED_QUIET:pet::1,\
             ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED,\
             UNIT_SPELLCAST_FAILED_QUIET:pet::2,\
             ACTIONBAR_UPDATE_STATE,CURRENT_SPELL_CAST_CHANGED"
        );
    }

    /// A released cast's GO is ours once: it is found by caster and spell, then spent.
    #[test]
    fn a_released_cast_s_go_is_spent_once() {
        let mut w = World::new();
        let caster = w.spawn_empty().id();
        let mut gos = LocalTrajectoryGos::default();
        gos.record(caster, 47801, 1.0, 7);
        assert!(gos.has(caster, 47801));
        assert!(!gos.answers(caster, 47801, 6), "the press's own edge");
        assert!(gos.answers(caster, 47801, 8), "the server's GO");
        assert!(!gos.has(caster, 1));
        assert!(gos.take(caster, 47801));
        assert!(!gos.take(caster, 47801), "spent");
    }

    /// A held cast waits through an arbitrarily long live one-shot, releases as soon as the
    /// one-shot ends or a release keyframe fires, and falls back after the start grace if no
    /// one-shot ever started.
    /// `0x809f80`: a held press refuses a second while one is held, and after its release while the
    /// mover's latch is still this kit's anim; another latched anim, or none, lets it through.
    #[test]
    fn a_press_waits_for_a_held_cast_and_its_latched_throw() {
        const THROW: u16 = 107;
        assert!(press_in_progress(true, None, Some(THROW)), "one held");
        assert!(
            press_in_progress(false, Some(THROW), Some(THROW)),
            "its throw still plays"
        );
        assert!(!press_in_progress(false, Some(61), Some(THROW)));
        assert!(!press_in_progress(false, None, Some(THROW)));
        assert!(!press_in_progress(false, Some(THROW), None));
    }

    #[test]
    fn release_ready_tracks_keyframe_anim_end_and_start_grace() {
        let mut saw = false;
        // One-shot running: stays held even well past 2 s.
        assert!(!release_ready(false, true, &mut saw, 0.05));
        assert!(saw);
        assert!(!release_ready(false, true, &mut saw, 3.5));
        // One-shot ends: releases immediately.
        assert!(release_ready(false, false, &mut saw, 3.6));

        // Keyframe fires mid-animation: releases immediately.
        let mut saw_kf = false;
        assert!(!release_ready(false, true, &mut saw_kf, 0.1));
        assert!(release_ready(true, true, &mut saw_kf, 0.2));

        // No one-shot ever starts: waits during grace, releases once grace elapses.
        let mut saw_none = false;
        assert!(!release_ready(false, false, &mut saw_none, 0.1));
        assert!(release_ready(false, false, &mut saw_none, 0.3));
    }

    fn missile() -> SpellMissileRec {
        SpellMissileRec {
            flags: 0x1,
            pitch_min: 0.4,
            pitch_max: 0.6,
            speed_min: 10.0,
            speed_max: 50.0,
            gravity: 20.0,
            ..Default::default()
        }
    }

    fn from<'a>(m: &'a SpellMissileRec, v: Option<&'a VehicleRec>) -> AimFrom<'a> {
        AimFrom {
            missile: m,
            vehicle: v,
            pitch: 1.2,
            power: 0.25,
            launch: Vec3::new(0.0, 0.0, 2.0),
            facing: 0.0,
            body: Vec3::ZERO,
        }
    }

    /// The flat ground at z = 0 as a segment test.
    fn ground(a: Vec3, b: Vec3) -> Option<(Vec3, f32)> {
        (b.z <= 0.0 && a.z > 0.0).then(|| {
            let t = a.z / (a.z - b.z);
            (a.lerp(b, t), t)
        })
    }

    /// Without a pitching or powered record the aim takes the row's middles; with the spread at
    /// its midpoint nothing moves them.
    #[test]
    fn a_plain_caster_flies_the_row_s_middles() {
        let m = missile();
        let shot = fly(&from(&m, None), || 0.5, ground);
        assert!((shot.pitch - 0.5).abs() < 1.0e-6);
        assert!((shot.speed - 30.0).abs() < 1.0e-5);
        assert_eq!(shot.launch, Vec3::new(0.0, 0.0, 2.0));
    }

    /// A pitching, clamping, powered record flies the mover's clamped pitch and its power's speed.
    #[test]
    fn a_vehicle_flies_its_pitch_and_power() {
        let m = missile();
        let v = VehicleRec {
            flags: 0x10 | 0x40 | 0x800,
            pitch_min: -0.5,
            pitch_max: 1.0,
            ..Default::default()
        };
        let shot = fly(&from(&m, Some(&v)), || 0.5, ground);
        assert!((shot.pitch - 1.0).abs() < 1.0e-6, "{}", shot.pitch);
        assert!((shot.speed - 20.0).abs() < 1.0e-5, "{}", shot.speed);
    }

    /// The stepped flight lands near the ballistic range on flat ground, along the facing.
    #[test]
    fn the_flight_lands_where_the_arc_meets_the_ground() {
        let m = missile();
        let shot = fly(&from(&m, None), || 0.5, ground);
        let (s, c) = 0.5f32.sin_cos();
        let (vh, vz) = (30.0 * c, 30.0 * s);
        let t = (vz + (vz * vz + 2.0 * 20.0 * 2.0).sqrt()) / 20.0;
        assert!(
            (shot.impact.x - vh * t).abs() < 0.5,
            "{:?} vs {}",
            shot.impact,
            vh * t
        );
        assert!(shot.impact.y.abs() < 1.0e-4 && shot.impact.z.abs() < 1.0e-4);
        assert!((shot.time - t).abs() < 0.1, "{} vs {t}", shot.time);
    }

    /// A launch behind a wall lands on the launch at once.
    #[test]
    fn a_walled_launch_lands_on_itself() {
        let m = missile();
        let shot = fly(&from(&m, None), || 0.5, |_, b| Some((b, 0.5)));
        assert_eq!((shot.impact, shot.time), (shot.launch, 0.0));
    }

    /// A flight that never lands ends at its last step, the row's longest flight.
    #[test]
    fn an_endless_flight_stops_at_its_longest() {
        let mut m = missile();
        m.max_duration = 1.0;
        let shot = fly(&from(&m, None), || 0.5, |_, _| None);
        assert!((shot.time - 1.0).abs() < 1.0e-6);
    }
}
