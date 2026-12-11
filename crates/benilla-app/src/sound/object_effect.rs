//! Object effect sounds: a unit whose display carries an `ObjectEffectPackage` plays its package's
//! sounds by state, an Isle of Conquest Demolisher's engine idle while it stands and its run loop
//! and gear shift while it moves, its launch and load as it throws. A per-unit manager holds the
//! entered states and the live loops (`0x6f7270` enter, `0x6f61d0` exit, `0x6f6420` the loop's
//! reference count); it starts on a display change (`0x725df0`) in states 1 and 38 (`0x6f7420`),
//! then follows the unit's movement flags (`0x721300`) and its animation (`0x71e5b0`).
//!
//! A loop fades. One whose kit has a `SoundEntriesAdvanced` row, as 74 of the 80 loop effects'
//! kits do, the engines' among them, plays through the reference's advanced-sound layer
//! (`0x4c6a40`): it fades in over 3.0 s (`0x4c9dc0`) and out over 0.7 s (`0x6f61d0`), and an enter
//! during the fade-out takes the same sound back (`0x6f6420`). A loop whose kit has no row fades
//! in and out over 0.7 s (`0x6f1ef0`), its stop lets go of the sound (`0x879840`), and an enter
//! starts a second copy beside it.
//!
//! Deviations, each with its reason:
//! - an enter in the very frame of the exit also starts the loop where the reference's handle is
//!   gone or its sound not yet begun, and leaves it silent until the next exit: that is a bug;
//! - the speed → pitch modifier (11 rows, none a siege engine's) is not applied: a live channel
//!   has no pitch control here;
//! - the sounds play at the unit's origin, not at the effect's attachment and offset, and a
//!   one-shot stays where it started;
//! - a loop always loops: the `SoundEntriesAdvanced` row itself is not read, so its usage, which
//!   can make the kit play once now and then, and its change of take over time are missing;
//! - the animation feed reads the driver's requested mount, base and overlay ids, not the three
//!   played sequences after their fallback, and never a variation, so Stand's and SwimIdle's
//!   alternate states (41, 42) are not entered.
//!
//! GameObject packages (a transport's states 2-5, a door's 71-74) are not built.

use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::prelude::*;

use benilla_formats::ObjectEffectCatalog;
use benilla_protocol::EntityKind;

use crate::creature_anim::select::{unify, DEFAULT_WALK_SPEED};
use crate::creature_anim::{move_flags, AnimDriver, MovementState};
use crate::entities::mount::{MountBody, MountChild};
use crate::net::{CreatureSwimming, NetEntity, RemoteMotion, Spline, UnitMoveModes, UnitSpeeds};
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_world::schedule::WorldStage;

use super::kit::{
    play_kit_ext, stop_source_kit, ActiveChannel, ChannelFade, KitRef, PlayExtras, SoundCategory,
    SoundKits,
};
use super::{AudioListener, SoundConfig, SoundOutput};

/// The display → package → effect tables.
#[derive(Resource)]
pub(super) struct ObjectEffects(pub(super) ObjectEffectCatalog);

fn load_object_effects(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_object_effects(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!("sound: {} object effect packages", cat.len());
            commands.insert_resource(ObjectEffects(cat));
        }
        Err(e) => warn!("sound: object effects failed to load: {e:#}"),
    }
}

/// The states this port enters, by the reference's numbers.
mod state {
    /// Entered when the manager starts and never left by a unit (`0x6f7420`).
    pub const STARTED: u32 = 1;
    pub const ASCENDING: u32 = 6;
    pub const DESCENDING: u32 = 7;
    pub const DEATH: u32 = 15;
    /// Any of forward, back or strafe.
    pub const MOVING: u32 = 37;
    pub const STILL: u32 = 38;
    pub const TURNING: u32 = 47;
    pub const NOT_TURNING: u32 = 48;
    pub const DEAD: u32 = 81;
}

/// The animation → state map (`0x6f1820`, read by `0x6f17f0` at variation 0); 0 for none.
fn anim_state(anim: u16) -> u32 {
    match anim {
        107 => 8,  // AttackThrown
        111 => 9,  // HoldThrown
        112 => 10, // LoadThrown
        108 => 11, // ReadyThrown
        5 => 12,   // Run
        4 => 13,   // Walk
        9 => 14,   // CombatWound
        1 => state::DEATH,
        6 => state::DEAD,
        53 => 16,                              // SpellCastDirected
        8 => 17,                               // StandWound
        25 => 18,                              // ReadyUnarmed
        0 => 19,                               // Stand
        11 => 20,                              // ShuffleLeft
        12 => 21,                              // ShuffleRight
        13 => 22,                              // Walkbackwards
        37 => 23,                              // JumpStart
        39 => 24,                              // JumpEnd
        40 => 25,                              // Fall
        41 => 26,                              // SwimIdle
        42 => 27,                              // Swim
        43 => 28,                              // SwimLeft
        44 => 29,                              // SwimRight
        45 => 30,                              // SwimBackwards
        93 => 31,                              // RunLeft
        92 => 32,                              // RunRight
        135 => 33,                             // Fly
        143 => 34,                             // Sprint
        187 => 35,                             // JumpLandRun
        38 => 36,                              // Jump
        10 => 39,                              // CombatCritical
        16 => 40,                              // AttackUnarmed
        97 => 43,                              // SitGround
        98 => 44,                              // SitGroundUp
        96 => 45,                              // SitGroundDown
        193 => 46,                             // Hover
        226 => 67,                             // Grab
        162 => 68,                             // ShipStart
        163 => 69,                             // ShipMoving
        164 => 70,                             // ShipStop
        148 => 71,                             // Open
        149 => 72,                             // Opened
        146 => 73,                             // Close
        147 => 74,                             // Closed
        150 => 75,                             // Destroy
        151 => 76,                             // Destroyed
        153..=156 => 77 + (anim - 153) as u32, // Custom0..3
        _ => 0,
    }
}

/// The states a death leaves (`0x71e5b0`): moving, still, climbing, turning and every gait.
const DEATH_LEAVES: [u32; 24] = [
    37, 38, 6, 7, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66,
];

/// One gait's states (`0x721300`), each a base state and the five after it: forward, back, left,
/// right and strafe. Flying is 61, the fast gait 49 and the slow one 55.
#[derive(Clone, Copy)]
struct Gait {
    base: u32,
    /// The bases of the gaits whose base, forward and back states a forward or back move leaves,
    /// in order.
    ahead_others: [u32; 2],
    /// The bases of the gaits whose side states a strafe leaves, in order.
    side_others: [u32; 2],
}

impl Gait {
    const FAST: Gait = Gait {
        base: 49,
        ahead_others: [55, 61],
        side_others: [55, 61],
    };
    const SLOW: Gait = Gait {
        base: 55,
        ahead_others: [61, 49],
        side_others: [49, 61],
    };
    const FLY: Gait = Gait {
        base: 61,
        ahead_others: [55, 49],
        side_others: [49, 55],
    };
    /// The order a stop leaves every gait in.
    const ALL: [u32; 3] = [49, 55, 61];

    fn forward(self) -> u32 {
        self.base + 1
    }
    fn back(self) -> u32 {
        self.base + 2
    }
    fn left(self) -> u32 {
        self.base + 3
    }
    fn right(self) -> u32 {
        self.base + 4
    }
    fn strafe(self) -> u32 {
        self.base + 5
    }
}

/// A loop's fade-out, and its fade-in where its kit has no advanced row (`0x6f1ef0`, `0x6f61d0`).
const LOOP_FADE_SECS: f32 = 0.7;
/// The fade-in of a loop whose kit has an advanced row, which the advanced layer gives it in place
/// of the 0.7 s the effect asked for (`0x4c9dc0`).
const ADVANCED_FADE_IN_SECS: f32 = 3.0;

/// What the manager asks of the sound output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cue {
    OneShot(u32),
    /// Keep an effect's loop sounding: fade its channel back in, or start one.
    Loop {
        effect: u32,
        kit: u32,
    },
    /// Fade out the loop of an effect that lost its last hold.
    Release {
        effect: u32,
        kit: u32,
    },
    /// Fade out the owner's loops and cut them loose, as the manager shuts down.
    Orphan,
    /// Cut the owner's one-shots on a kit.
    Stop(u32),
}

/// A playing loop: one per group and effect, held by each entered state naming the group.
struct LiveLoop {
    group: u32,
    effect: u32,
    kit: Option<u32>,
    holds: u32,
}

/// One unit's package state.
struct UnitEffects {
    package: u32,
    /// Bit `n`: state `n` entered (82 states).
    states: u128,
    loops: Vec<LiveLoop>,
    /// The state each animation slot last entered (mount, base, overlay).
    slot_states: [u32; 3],
    /// The movement flags and walk-speed test last fed, and the animation ids, so a feed runs on
    /// a change.
    fed_motion: (u32, bool),
    fed_anims: [Option<u16>; 3],
}

impl UnitEffects {
    /// Start on `package` in states 1 and 38, then take the movement flags (`0x6f7420`, `0x725df0`).
    fn start(
        cat: &ObjectEffectCatalog,
        package: u32,
        (flags, fast): (u32, bool),
        cues: &mut Vec<Cue>,
    ) -> Self {
        let mut m = Self {
            package,
            states: 0,
            loops: Vec::new(),
            slot_states: [0; 3],
            fed_motion: (flags, fast),
            fed_anims: [None; 3],
        };
        m.enter(cat, state::STARTED, cues);
        m.enter(cat, state::STILL, cues);
        m.movement(cat, flags, fast, cues);
        m
    }

    fn has(&self, state: u32) -> bool {
        state < 128 && self.states & (1 << state) != 0
    }

    /// Enter `state`: its groups' enter one-shots, then their loops (`0x6f7270`).
    fn enter(&mut self, cat: &ObjectEffectCatalog, state: u32, cues: &mut Vec<Cue>) {
        if state >= 128 || self.has(state) {
            return;
        }
        self.states |= 1 << state;
        for group in cat.state_groups(self.package, state) {
            cues.extend(
                group
                    .enter
                    .iter()
                    .filter_map(|e| e.sound_kit())
                    .map(Cue::OneShot),
            );
            for effect in &group.looping {
                // A loop the group already plays takes one more hold (`0x6f6420`).
                if let Some(live) = self
                    .loops
                    .iter_mut()
                    .find(|l| l.group == group.id && l.effect == effect.id)
                {
                    live.holds += 1;
                    continue;
                }
                let kit = effect.sound_kit();
                self.loops.push(LiveLoop {
                    group: group.id,
                    effect: effect.id,
                    kit,
                    holds: 1,
                });
                cues.extend(kit.map(|kit| Cue::Loop {
                    effect: effect.id,
                    kit,
                }));
            }
        }
    }

    /// Leave `state`: its groups' exit one-shots when asked, and each loop its last hold stops
    /// (`0x6f61d0`).
    fn exit(
        &mut self,
        cat: &ObjectEffectCatalog,
        state: u32,
        play_exit: bool,
        cues: &mut Vec<Cue>,
    ) {
        if !self.has(state) {
            return;
        }
        self.states &= !(1 << state);
        for group in cat.state_groups(self.package, state) {
            if play_exit {
                cues.extend(
                    group
                        .exit
                        .iter()
                        .filter_map(|e| e.sound_kit())
                        .map(Cue::OneShot),
                );
            }
            self.loops.retain_mut(|l| {
                if l.group != group.id {
                    return true;
                }
                l.holds = l.holds.saturating_sub(1);
                if l.holds > 0 {
                    return true;
                }
                cues.extend(l.kit.map(|kit| Cue::Release {
                    effect: l.effect,
                    kit,
                }));
                false
            });
        }
    }

    /// The movement feed (`0x721300`): the moving, climbing, turning, flying and gait states from
    /// the flags, then the exits of those they no longer hold. `fast` is the walk-speed test
    /// (`0x71c8b0`): twice the walk speed below the base speed, or unordered; otherwise
    /// (`0x716fa0`) the slow gait states. A unit at rest has base speed 0, so it enters the slow
    /// gait state (55) and leaves it again in the same call, sound and all.
    fn movement(&mut self, cat: &ObjectEffectCatalog, flags: u32, fast: bool, cues: &mut Vec<Cue>) {
        use move_flags as f;
        let moving = flags & (f::FORWARD | f::BACKWARD | f::STRAFE_LEFT | f::STRAFE_RIGHT) != 0;
        let turning = flags & (f::TURN_LEFT | f::TURN_RIGHT) != 0;
        let flying = flags & f::FLYING != 0;
        let ahead = flags & (f::FORWARD | f::BACKWARD) != 0;
        let strafing = flags & (f::STRAFE_LEFT | f::STRAFE_RIGHT) != 0;
        let forward = flags & f::FORWARD != 0;
        let left = flags & f::STRAFE_LEFT != 0;
        self.enter(cat, if moving { state::MOVING } else { state::STILL }, cues);
        if flags & f::ASCENDING != 0 {
            self.enter(cat, state::ASCENDING, cues);
        } else if flags & f::DESCENDING != 0 {
            self.enter(cat, state::DESCENDING, cues);
        }
        let turn = if turning {
            state::TURNING
        } else {
            state::NOT_TURNING
        };
        self.enter(cat, turn, cues);
        // Flying, else the fast gait, else the slow one: each a base state, then forward, back,
        // and a strafe state ahead of its side.
        let gait = if flying {
            Gait::FLY
        } else if fast {
            Gait::FAST
        } else {
            Gait::SLOW
        };
        self.enter(cat, gait.base, cues);
        if forward {
            self.enter(cat, gait.forward(), cues);
        }
        if flags & f::BACKWARD != 0 {
            self.enter(cat, gait.back(), cues);
        }
        if strafing {
            self.enter(cat, gait.strafe(), cues);
            if left {
                self.enter(cat, gait.left(), cues);
            }
            if flags & f::STRAFE_RIGHT != 0 {
                self.enter(cat, gait.right(), cues);
            }
        }
        // The other gaits' ahead states, in the reference's order, then this gait's opposite.
        let others = if ahead {
            &gait.ahead_others[..]
        } else {
            &Gait::ALL[..]
        };
        for &b in others {
            for s in [b, b + 1, b + 2] {
                self.exit(cat, s, true, cues);
            }
        }
        if ahead {
            let opposite = if forward { gait.back() } else { gait.forward() };
            self.exit(cat, opposite, true, cues);
        }
        let others = if strafing {
            &gait.side_others[..]
        } else {
            &Gait::ALL[..]
        };
        for &b in others {
            for s in [b + 3, b + 4, b + 5] {
                self.exit(cat, s, true, cues);
            }
        }
        if strafing {
            let opposite = if left { gait.right() } else { gait.left() };
            self.exit(cat, opposite, true, cues);
        }
        let still = if moving { state::STILL } else { state::MOVING };
        self.exit(cat, still, true, cues);
        let turn = if turning {
            state::NOT_TURNING
        } else {
            state::TURNING
        };
        self.exit(cat, turn, true, cues);
        if flags & f::ASCENDING == 0 {
            self.exit(cat, state::ASCENDING, true, cues);
        }
        if flags & f::DESCENDING == 0 {
            self.exit(cat, state::DESCENDING, true, cues);
        }
    }

    /// The per-frame cues of the held loops (`0x6f39b0`).
    fn keep_playing(&self, cues: &mut Vec<Cue>) {
        cues.extend(self.loops.iter().filter_map(|l| {
            l.kit.map(|kit| Cue::Loop {
                effect: l.effect,
                kit,
            })
        }));
    }

    /// The animation feed (`0x71e5b0`): each slot's anim enters its state, a death or dead pose
    /// leaves the movement states, and a state no slot plays any more is left.
    fn animation(
        &mut self,
        cat: &ObjectEffectCatalog,
        anims: [Option<u16>; 3],
        cues: &mut Vec<Cue>,
    ) {
        let now: Vec<(u32, usize)> = anims
            .iter()
            .enumerate()
            .filter_map(|(slot, a)| a.map(|a| (anim_state(a), slot)))
            .collect();
        let previous = self.slot_states;
        for s in &mut self.slot_states {
            if *s != 0 && !now.iter().any(|&(n, _)| n == *s) {
                *s = 0;
            }
        }
        for &(s, slot) in &now {
            // A state a slot already holds, 0 included, is skipped (`j != 3`).
            if self.slot_states.contains(&s) {
                continue;
            }
            if s != 0 {
                self.enter(cat, s, cues);
                if s == state::DEATH || s == state::DEAD {
                    DEATH_LEAVES
                        .iter()
                        .for_each(|&d| self.exit(cat, d, true, cues));
                }
            }
            self.slot_states[slot] = s;
        }
        for p in previous {
            if p != 0 && !now.iter().any(|&(n, _)| n == p) {
                self.exit(cat, p, true, cues);
            }
        }
    }

    /// Shut down, playing no exit effect (`0x6f70b0`): the loops fade where they are left, and the
    /// one-shots are cut.
    fn tear_down(&mut self, cat: &ObjectEffectCatalog, cues: &mut Vec<Cue>) {
        for s in 0..128 {
            self.exit(cat, s, false, cues);
        }
        cues.push(Cue::Orphan);
        for group in cat.package_groups(self.package) {
            let one_shots = group.enter.iter().chain(&group.exit);
            cues.extend(one_shots.filter_map(|e| e.sound_kit()).map(Cue::Stop));
        }
    }
}

/// The movement feed's inputs: the flags, and whether twice the walk speed falls below the base
/// speed (`0x71c8b0`), the reference's `fcompp` taking an unordered compare as below. The base
/// speed is the movement's (`0x987570`): 0 with no direction or climb bit, a spline's own speed,
/// else the flags' pick of the unit's speeds.
// The negated compare is the reference's: an unordered speed counts as below.
#[allow(clippy::neg_cmp_op_on_partial_ord)]
fn motion_of(state: MovementState, on_spline: bool, speeds: Option<&UnitSpeeds>) -> (u32, bool) {
    use move_flags as f;
    let flags = state.flags;
    let base = if flags & (f::ANY_MOVE | f::ASCENDING | f::DESCENDING) == 0 {
        0.0
    } else {
        match speeds {
            Some(s) if !on_spline => crate::net::current_speed(&s.0, flags),
            _ => state.speed,
        }
    };
    let walk = speeds.map_or(DEFAULT_WALK_SPEED, |s| s.0.walk);
    (flags, !(2.0 * walk >= base))
}

/// The package a unit's display carries: the mount's display first, as the reference's
/// `+0x9c0 ?: +0x9d4` / `UNIT_FIELD_DISPLAYID` (`0x725df0`); 0 for none or a package with no row.
fn package_of(cat: &ObjectEffectCatalog, display: Option<u32>) -> u32 {
    display
        .and_then(|d| cat.package_for_display(d))
        .filter(|&p| cat.has_package(p))
        .unwrap_or(0)
}

/// Runs each unit's manager: start, swap or drop it on its display or despawn, feed it the movement
/// flags and animation when they change, play its cues, and keep each held loop sounding, starting
/// again one whose channel is gone (culled out of range or never opened), as the per-frame update
/// does (`0x6f39b0`).
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn run_object_effects(
    units: Query<
        (
            Entity,
            &NetEntity,
            &Transform,
            Option<&MountChild>,
            Option<&AnimDriver>,
            (
                Option<&MovementState>,
                Option<&RemoteMotion>,
                Option<&Spline>,
                Has<CreatureSwimming>,
                Option<&UnitMoveModes>,
                Option<&UnitSpeeds>,
            ),
        ),
        Without<MountBody>,
    >,
    mounts: Query<(&NetEntity, Option<&AnimDriver>), With<MountBody>>,
    mut managers: Local<EntityHashMap<UnitEffects>>,
    effects: Res<ObjectEffects>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    let (Some(mut kits), Some(assets)) = (kits, assets) else {
        return;
    };
    let cat = &effects.0;
    let listener = listener.pos;
    let mut seen = EntityHashSet::default();
    let mut cues = Vec::new();
    for (
        entity,
        net,
        transform,
        mount_child,
        driver,
        (movement, remote, spline, swim, modes, speeds),
    ) in &units
    {
        if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            continue;
        }
        let mount = mount_child.and_then(|mc| mounts.get(mc.0).ok());
        let display = mount.and_then(|(m, _)| m.display_id).or(net.display_id);
        let package = package_of(cat, display);
        let on_spline = movement.is_none() && remote.is_none() && spline.is_some();
        let motion = motion_of(
            unify(movement, remote, spline, swim, modes),
            on_spline,
            speeds,
        );
        cues.clear();
        if managers.get(&entity).is_some_and(|m| m.package != package) {
            if let Some(mut old) = managers.remove(&entity) {
                old.tear_down(cat, &mut cues);
            }
        }
        if package != 0 {
            seen.insert(entity);
            let m = managers
                .entry(entity)
                .or_insert_with(|| UnitEffects::start(cat, package, motion, &mut cues));
            if m.fed_motion != motion {
                m.fed_motion = motion;
                m.movement(cat, motion.0, motion.1, &mut cues);
            }
            let (base, overlay) = driver.map_or((None, None), |d| d.playing());
            let mount_anim = mount.and_then(|(_, d)| d).and_then(|d| d.playing().0);
            let anims = [mount_anim, base, overlay];
            if m.fed_anims != anims {
                m.fed_anims = anims;
                m.animation(cat, anims, &mut cues);
            }
        }
        play_cues(
            &cues,
            entity,
            transform.translation,
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
        );
        let Some(m) = managers.get(&entity) else {
            continue;
        };
        cues.clear();
        m.keep_playing(&mut cues);
        play_cues(
            &cues,
            entity,
            transform.translation,
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
        );
    }
    shut_down_gone(&mut managers, &seen, &mut out);
}

/// Shut down the managers of units that are gone: their loops fade where they stood, cut loose
/// before the despawn reaper would stop them.
fn shut_down_gone(
    managers: &mut EntityHashMap<UnitEffects>,
    seen: &EntityHashSet,
    out: &mut SoundOutput,
) {
    managers.retain(|&entity, _| {
        let live = seen.contains(&entity);
        if !live {
            orphan_loops(out, entity);
        }
        live
    });
}

/// The channels looping `owner`'s object effects.
fn loop_channels(out: &mut SoundOutput, owner: Entity) -> impl Iterator<Item = &mut ActiveChannel> {
    out.channels
        .iter_mut()
        .filter(move |c| c.effect.is_some() && c.source() == Some(owner))
}

/// Fade `owner`'s loop of `effect` back in from wherever its fade stands (`0x6f6420`, `0x6f1fb0`);
/// `false` when no channel plays it.
fn fade_loop_in(out: &mut SoundOutput, owner: Entity, effect: u32) -> bool {
    let mut found = false;
    for c in loop_channels(out, owner).filter(|c| c.effect == Some(effect)) {
        if let Some(fade) = c.fade.as_mut() {
            fade.fade_in();
        }
        found = true;
    }
    found
}

/// Fade out `owner`'s loop of `effect` (`0x6f61d0`). `kept` leaves it the effect's own, to take
/// back; otherwise the stop lets go of it (`0x879840`).
fn release_loop(out: &mut SoundOutput, owner: Entity, effect: u32, kept: bool) {
    for c in loop_channels(out, owner).filter(|c| c.effect == Some(effect)) {
        if let Some(fade) = c.fade.as_mut() {
            fade.fade_out();
        }
        if !kept {
            c.detach();
        }
    }
}

/// Fade out every loop of `owner` and cut it loose, as a manager's shutdown leaves them
/// (`0x6f70b0`).
fn orphan_loops(out: &mut SoundOutput, owner: Entity) {
    for c in loop_channels(out, owner) {
        if let Some(fade) = c.fade.as_mut() {
            fade.fade_out();
        }
        c.detach();
    }
}

/// Whether a loop on `kit` goes through the advanced layer.
fn is_advanced(kits: &SoundKits, kit: u32) -> bool {
    kits.catalog().get(kit).is_some_and(|k| k.advanced_id != 0)
}

/// The fade a loop's channel opens with.
fn loop_fade(advanced: bool) -> ChannelFade {
    let fade_in = if advanced {
        ADVANCED_FADE_IN_SECS
    } else {
        LOOP_FADE_SECS
    };
    ChannelFade::from_silence(fade_in, LOOP_FADE_SECS)
}

#[allow(clippy::too_many_arguments)] // the play path's inputs, as `play_kit_ext` takes them
fn play_cues(
    cues: &[Cue],
    entity: Entity,
    pos: Vec3,
    kits: &mut SoundKits,
    assets: &WorldAssets,
    out: &mut SoundOutput,
    config: &SoundConfig,
    listener: Vec3,
) {
    for &cue in cues {
        let (kit, looped) = match cue {
            Cue::Stop(kit) => {
                stop_source_kit(out, entity, kit);
                continue;
            }
            Cue::Release { effect, kit } => {
                release_loop(out, entity, effect, is_advanced(kits, kit));
                continue;
            }
            Cue::Orphan => {
                orphan_loops(out, entity);
                continue;
            }
            Cue::OneShot(kit) => (kit, None),
            Cue::Loop { effect, kit } => {
                if fade_loop_in(out, entity, effect) {
                    continue;
                }
                (kit, Some(effect))
            }
        };
        // A kit absent from SoundEntries is silent, as the kit play returns on it.
        if kits.catalog().get(kit).is_none() {
            continue;
        }
        let extras = PlayExtras {
            source: Some(entity),
            force_loop: looped.is_some(),
            fade: looped.map(|_| loop_fade(is_advanced(kits, kit))),
            effect: looped,
            ..default()
        };
        if let Err(e) = play_kit_ext(
            kits,
            assets,
            out,
            config,
            listener,
            KitRef::Id(kit),
            Some(pos),
            SoundCategory::Sfx,
            extras,
        ) {
            warn!("object effect sound (kit {kit}): {e:#}");
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_systems(Startup, load_object_effects.after(AssetSet::Open))
        .add_systems(
            Update,
            run_object_effects
                .run_if(resource_exists::<ObjectEffects>)
                .before(super::kit::pump_channels)
                // A despawned unit's loops are cut loose before the reaper reaches them.
                .before(super::greeting::stop_on_despawn)
                .in_set(super::SoundPlays)
                .in_set(WorldStage::Present),
        );
}

#[cfg(test)]
mod tests;
