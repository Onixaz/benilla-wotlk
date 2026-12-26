//! Object effect sounds: a unit or a GameObject whose display carries an `ObjectEffectPackage`
//! plays its package's sounds by state, an Isle of Conquest Demolisher's engine idle while it
//! stands and its run loop and gear shift while it moves, a Deeprun Tram car's start and stop, a
//! gunship's engines. A manager per owner holds the entered states and the live loops (`0x6f7270`
//! enter, `0x6f61d0` exit, `0x6f6420` the loop's reference count) and starts in states 1 and 38
//! (`0x6f7420`).
//!
//! A unit's starts on a display change (`0x725df0`), then follows its movement flags and gait
//! (`0x721300`) and the three sequences its models play (`0x71e5b0`). A GameObject's starts once
//! with the object, off its template's display (`0x712400`); a type-11 car feeds it the sequence
//! of its path's span (`0x70daa0` -> `0x70bb10`), a boat its ship state (`0x7134a0` ->
//! `0x70b390`), and a transport's model or world-object prop its ship keys (`0x7bd5a0`).
//!
//! Each sound sits at its effect's attachment and offset and follows it (`0x6f1d70`, `0x6f1fb0`,
//! `0x6f39b0`); an effect with a modifier sets its pitch from the owner's speed, a transport's
//! distance over its frame, anything else's -1 (`0x6f1790`).
//!
//! A loop fades. One whose kit has a `SoundEntriesAdvanced` row, as 74 of the 80 loop effects'
//! kits do, the engines' among them, is an advanced sound ([`super::advanced`]): it fades out over
//! 0.7 s (`0x6f61d0`), and an enter during the fade-out takes the same sound back (`0x6f6420`). A
//! loop whose kit has no row fades in and out over 0.7 s (`0x6f1ef0`), its stop lets go of the
//! sound (`0x879840`), and an enter starts a second copy beside it.
//!
//! Deviation: an enter in the very frame of the exit also starts the loop where the reference's
//! handle is gone or its sound not yet begun, and leaves it silent until the next exit: that is a
//! bug.

use crate::creature_anim::move_flags::MoveFlags;
use bevy::animation::graph::AnimationNodeIndex;
use bevy::ecs::entity::{EntityHashMap, EntityHashSet};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_formats::{ObjectEffect, ObjectEffectCatalog};
use benilla_protocol::EntityKind;

use crate::creature_anim::select::{unify, DEFAULT_WALK_SPEED};
use crate::creature_anim::{move_flags, AnimDriver, AnimSoundEvent, MovementState};
use crate::entities::mount::{MountBody, MountChild};
use crate::entities::{BoneAttach, VisualAttached};
use crate::go_templates::GameObjectTemplates;
use crate::net::{
    CreatureSwimming, Guid, NetEntity, RemoteMotion, Spline, UnitMoveModes, UnitSpeeds,
};
use crate::transport::{CarSequence, ShipProps, Transport, TransportAnchor};
use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_assets::{AssetSet, LockRecover, ModelAnimations, WorldAssets};
use benilla_world::rig_anim::RigPose;
use benilla_world::schedule::WorldStage;
use benilla_world::world_map::CurrentMap;

use super::advanced;
use super::kit::{
    play_kit_ext, stop_source_kit, ActiveChannel, ChannelFade, KitRef, PlayExtras, SoundCategory,
    SoundKits, Tag,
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
    /// A transport's ship states: waiting, accelerating, moving, decelerating.
    pub const SHIP_WAIT: u32 = 2;
    pub const SHIP_ACCELERATE: u32 = 3;
    pub const SHIP_MOVE: u32 = 4;
    pub const SHIP_DECELERATE: u32 = 5;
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

/// The animation → state map (`0x6f1820`), read by `0x6f17f0`: variation 1 takes the alternate
/// column, which only Stand (41) and SwimIdle (42) fill; 0 for none.
fn anim_state(anim: u16, variation: u16) -> u32 {
    if variation == 1 {
        return match anim {
            0 => 41,  // Stand's alternate
            41 => 42, // SwimIdle's alternate
            _ => 0,
        };
    }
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

/// What the manager asks of the sound output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cue {
    OneShot {
        effect: u32,
        kit: u32,
    },
    /// Keep an effect's loop sounding: fade its channel back in, or start one.
    Loop {
        effect: u32,
        kit: u32,
    },
    /// Fade out the loop of an effect that lost its last hold.
    Release(u32),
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

/// A played sequence: its `AnimationData.dbc` id and its variation.
type Played = (u16, u16);

/// One owner's package state, a unit's or a GameObject's (`[+0xcc]`).
struct EffectManager {
    package: u32,
    /// Bit `n`: state `n` entered (82 states).
    states: u128,
    loops: Vec<LiveLoop>,
    /// The state each animation slot last entered (mount, base, torso; `[unit+0x958]`).
    slot_states: [u32; 3],
    /// The movement flags and walk-speed test last fed, and the played sequences, so a feed runs
    /// on a change.
    fed_motion: (MoveFlags, bool),
    fed_slots: Option<[Option<Played>; 3]>,
    /// A GameObject's animation state (`[GO+0x214]`).
    go_state: u32,
    /// The car sequence and the ship state last fed, so a feed runs on a change.
    fed_car: Option<u16>,
    fed_ship: Option<u16>,
    /// The owner's speed, the modifiers' input: a transport's distance over its frame
    /// (`0x70c550`), -1 for anything else (`0x6f1700`, `0x712f00`).
    speed: f32,
    last_pos: Option<Vec3>,
}

impl EffectManager {
    /// Start on `package` in states 1 and 38, then take the movement flags (`0x6f7420`, `0x725df0`).
    fn start(
        cat: &ObjectEffectCatalog,
        package: u32,
        (flags, fast): (MoveFlags, bool),
        cues: &mut Vec<Cue>,
    ) -> Self {
        let mut m = Self::init(cat, package, cues);
        m.fed_motion = (flags, fast);
        m.movement(cat, flags, fast, cues);
        m
    }

    /// The manager's own start, in states 1 and 38 (`0x6f7420`): a GameObject's, created once with
    /// its object (`0x712400`).
    fn init(cat: &ObjectEffectCatalog, package: u32, cues: &mut Vec<Cue>) -> Self {
        let mut m = Self {
            package,
            states: 0,
            loops: Vec::new(),
            slot_states: [0; 3],
            fed_motion: (MoveFlags::empty(), false),
            fed_slots: None,
            go_state: 0,
            fed_car: None,
            fed_ship: None,
            speed: -1.0,
            last_pos: None,
        };
        m.enter(cat, state::STARTED, cues);
        m.enter(cat, state::STILL, cues);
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
            cues.extend(group.enter.iter().filter_map(one_shot));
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
                cues.extend(group.exit.iter().filter_map(one_shot));
            }
            self.loops.retain_mut(|l| {
                if l.group != group.id {
                    return true;
                }
                l.holds = l.holds.saturating_sub(1);
                if l.holds > 0 {
                    return true;
                }
                cues.extend(l.kit.map(|_| Cue::Release(l.effect)));
                false
            });
        }
    }

    /// The movement feed (`0x721300`): the moving, climbing, turning, flying and gait states from
    /// the flags, then the exits of those they no longer hold. `fast` is the walk-speed test
    /// (`0x71c8b0`): twice the walk speed below the base speed, or unordered; otherwise
    /// (`0x716fa0`) the slow gait states. A unit at rest has base speed 0, so it enters the slow
    /// gait state (55) and leaves it again in the same call, sound and all.
    fn movement(
        &mut self,
        cat: &ObjectEffectCatalog,
        flags: MoveFlags,
        fast: bool,
        cues: &mut Vec<Cue>,
    ) {
        use move_flags as f;
        let moving = flags.intersects(f::FORWARD | f::BACKWARD | f::STRAFE_LEFT | f::STRAFE_RIGHT);
        let turning = flags.intersects(f::LEFT | f::RIGHT);
        let flying = flags.intersects(f::FLYING);
        let ahead = flags.intersects(f::FORWARD | f::BACKWARD);
        let strafing = flags.intersects(f::STRAFE_LEFT | f::STRAFE_RIGHT);
        let forward = flags.intersects(f::FORWARD);
        let left = flags.intersects(f::STRAFE_LEFT);
        self.enter(cat, if moving { state::MOVING } else { state::STILL }, cues);
        if flags.intersects(f::ASCENDING) {
            self.enter(cat, state::ASCENDING, cues);
        } else if flags.intersects(f::DESCENDING) {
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
        if flags.intersects(f::BACKWARD) {
            self.enter(cat, gait.back(), cues);
        }
        if strafing {
            self.enter(cat, gait.strafe(), cues);
            if left {
                self.enter(cat, gait.left(), cues);
            }
            if flags.intersects(f::STRAFE_RIGHT) {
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
        if !flags.intersects(f::ASCENDING) {
            self.exit(cat, state::ASCENDING, true, cues);
        }
        if !flags.intersects(f::DESCENDING) {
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

    /// The animation feed (`0x71e5b0`): each playing slot's sequence enters its state, a death or
    /// dead pose leaves the movement states, and a state no slot plays any more is left. A slot
    /// with no sequence (`None`, the reader's -1) takes no part.
    fn animation(
        &mut self,
        cat: &ObjectEffectCatalog,
        slots: [Option<Played>; 3],
        cues: &mut Vec<Cue>,
    ) {
        let mut now = [(0u32, 0usize); 3];
        let mut count = 0;
        for (slot, played) in slots.iter().enumerate() {
            if let Some(&(id, variation)) = played.as_ref() {
                now[count] = (anim_state(id, variation), slot);
                count += 1;
            }
        }
        let now = &now[..count];
        let previous = self.slot_states;
        for s in &mut self.slot_states {
            if *s != 0 && !now.iter().any(|&(n, _)| n == *s) {
                *s = 0;
            }
        }
        for &(s, slot) in now {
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

    /// A GameObject's animation feed (`0x70bb10`): the sequence's state at variation 0 replaces
    /// the last one, leaving it with its exit sound; a death or dead pose leaves the movement
    /// states. No state, or the one held, changes nothing.
    fn go_animation(&mut self, cat: &ObjectEffectCatalog, sequence: u16, cues: &mut Vec<Cue>) {
        let s = anim_state(sequence, 0);
        if s == 0 || s == self.go_state {
            return;
        }
        self.exit(cat, self.go_state, true, cues);
        self.enter(cat, s, cues);
        if s == state::DEATH || s == state::DEAD {
            DEATH_LEAVES
                .iter()
                .for_each(|&d| self.exit(cat, d, true, cues));
        }
        self.go_state = s;
    }

    /// A transport's ship state (2-5): entered, and the other three left (`0x70b390`, `0x7bd5a0`).
    fn ship_state(&mut self, cat: &ObjectEffectCatalog, s: u32, cues: &mut Vec<Cue>) {
        let others: [u32; 3] = match s {
            state::SHIP_WAIT => [3, 4, 5],
            state::SHIP_ACCELERATE => [2, 4, 5],
            state::SHIP_MOVE => [3, 2, 5],
            state::SHIP_DECELERATE => [3, 4, 2],
            _ => return,
        };
        self.enter(cat, s, cues);
        others.iter().for_each(|&o| self.exit(cat, o, true, cues));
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

/// An enter or exit effect's one-shot cue, for a sound effect.
fn one_shot(e: &ObjectEffect) -> Option<Cue> {
    e.sound_kit().map(|kit| Cue::OneShot { effect: e.id, kit })
}

/// A transport's ship sequence → its state (`0x70b390`): Stand waits, ShipStart accelerates,
/// ShipMoving moves, ShipStop decelerates.
fn ship_sequence_state(sequence: u16) -> Option<u32> {
    match sequence {
        0 => Some(state::SHIP_WAIT),
        162 => Some(state::SHIP_ACCELERATE),
        163 => Some(state::SHIP_MOVE),
        164 => Some(state::SHIP_DECELERATE),
        _ => None,
    }
}

/// A transport model's event key → its ship state (`0x7bd5a0`).
fn ship_event_state(ident: &[u8; 4]) -> Option<u32> {
    match ident {
        b"$EWT" => Some(state::SHIP_WAIT),
        b"$EAC" => Some(state::SHIP_ACCELERATE),
        b"$EMV" => Some(state::SHIP_MOVE),
        b"$EDC" => Some(state::SHIP_DECELERATE),
        _ => None,
    }
}

/// The movement feed's inputs: the flags, and whether twice the walk speed falls below the base
/// speed (`0x71c8b0`), the reference's `fcompp` taking an unordered compare as below. The base
/// speed is the movement's (`0x987570`): 0 with no direction or climb bit, a spline's own speed,
/// else the flags' pick of the unit's speeds.
// The negated compare is the reference's: an unordered speed counts as below.
#[allow(clippy::neg_cmp_op_on_partial_ord)]
fn motion_of(
    state: MovementState,
    on_spline: bool,
    speeds: Option<&UnitSpeeds>,
) -> (MoveFlags, bool) {
    use move_flags as f;
    let flags = state.flags;
    let base = if !flags.intersects(f::ANY_MOVE | f::ASCENDING | f::DESCENDING) {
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

/// A unit's or mount's model: its sequences, its player and its base slot.
type ModelView<'a> = (
    &'a ModelAnimations,
    &'a AnimationPlayer,
    Option<&'a AnimationTransitions>,
);

/// The played sequence on `node`: its id and its variation, the variations being the sequences
/// sharing the id in file order, as [`ModelAnimations::pick_variation`] walks them. A masked
/// upper-body arm is the clip's own sequence.
fn played(anims: &ModelAnimations, node: AnimationNodeIndex) -> Option<Played> {
    let i = anims
        .clips
        .iter()
        .position(|c| c.node == node || c.upper_node == Some(node))?;
    let id = anims.clips[i].anim_id;
    let variation = anims.clips[..i].iter().filter(|c| c.anim_id == id).count();
    Some((id, variation as u16))
}

/// The three slots the animation feed reads (`0x7173f0`, kept finished, then `0x71e5b0`'s load
/// tests): the mount model's base sequence, -1 with no mount or a finished one; the unit's base
/// sequence; and the key bone's (SpineLow, else Head; `[unit+0xb84]`), the overlay over the base
/// where it plays one, or Stand at variation 0 on a model with neither bone. `None` while the unit's
/// or its mount's model is not loaded: the feed returns.
fn played_slots(
    unit: Option<ModelView<'_>>,
    mount: Option<Option<ModelView<'_>>>,
    overlay: Option<AnimationNodeIndex>,
) -> Option<[Option<Played>; 3]> {
    let mount = match mount {
        None => None,
        Some(None) => return None,
        Some(Some((anims, player, transitions))) => transitions
            .and_then(|t| t.get_main_animation())
            .filter(|&n| player.animation(n).is_some_and(|a| !a.is_finished()))
            .and_then(|n| played(anims, n)),
    };
    let (anims, _, transitions) = unit?;
    let base = played(anims, transitions?.get_main_animation()?)?;
    let key_bone = anims.clips.iter().any(|c| c.upper_node.is_some());
    let torso = if key_bone {
        overlay.and_then(|n| played(anims, n)).unwrap_or(base)
    } else {
        (0, 0)
    };
    Some([mount, Some(base), Some(torso)])
}

/// The world frames an effect sits in: a rigged model's posed attachment, else the owner's frame.
#[derive(SystemParam)]
struct EffectFrames<'w, 's> {
    anchors: Query<'w, 's, &'static BoneAttach>,
    poses: Query<'w, 's, &'static RigPose>,
    globals: Query<'w, 's, &'static GlobalTransform>,
    transforms: Query<'w, 's, &'static Transform>,
}

impl EffectFrames<'_, '_> {
    /// The world position of `effect` on `owner` (`0x6f1d70`): its offset in the frame of the
    /// model's attachment where the model has it, else in the model's own frame.
    fn point(&self, owner: Entity, effect: &ObjectEffect) -> Option<Vec3> {
        let offset = wow_to_bevy(effect.offset);
        let posed = self.anchors.get(owner).ok().and_then(|a| {
            let &(bone, at) = a.points.get(&(effect.attachment as u16))?;
            let pose = self.poses.get(owner).ok()?;
            pose.posed_point(self.globals.get(pose.joints_root).ok()?, bone, at + offset)
        });
        posed.or_else(|| Some(self.transforms.get(owner).ok()?.transform_point(offset)))
    }
}

/// The sound side of the system: the kits, the output and where the listener stands.
#[derive(SystemParam)]
struct EffectSound<'w> {
    kits: Option<ResMut<'w, SoundKits>>,
    assets: Option<Res<'w, WorldAssets>>,
    out: NonSendMut<'w, SoundOutput>,
    config: Res<'w, SoundConfig>,
    listener: Res<'w, AudioListener>,
}

/// The GameObjects' packages, each decided once as the object's base load reads its template's
/// display (`0x712400`).
#[derive(Default)]
struct GoPackages {
    /// The objects with a package, and it.
    owners: EntityHashMap<u32>,
    /// The objects whose template has not come back yet.
    waiting: EntityHashSet,
}

/// The objects whose effect manager may start, swap or drop this frame.
#[derive(SystemParam)]
struct EffectOwners<'w, 's> {
    #[allow(clippy::type_complexity)]
    units: Query<
        'w,
        's,
        Entity,
        (
            Without<MountBody>,
            Or<(Changed<NetEntity>, Changed<MountChild>)>,
        ),
    >,
    mounts: Query<'w, 's, &'static MountBody, Changed<NetEntity>>,
    dismounted: RemovedComponents<'w, 's, MountChild>,
    objects: Query<'w, 's, (Entity, &'static NetEntity), Added<NetEntity>>,
    /// Whether the last run had sound: a change seen without it is spent, so the first run with
    /// it asks every object.
    primed: Local<'s, bool>,
    due: Local<'s, EntityHashSet>,
}

/// Runs each owner's manager, and nothing for an object without one, as the visible objects' walk
/// does (`0x744140` -> `0x744100`, which tests the manager's pointer): a package is looked up when
/// a display or a mount changes. A unit's starts, swaps or drops on its display or despawn and
/// takes its movement flags and played sequences when they change; a GameObject's starts once on its
/// template's display and takes a car's sequence, a ship's state and its model's ship keys. Each
/// cue plays, each held loop keeps sounding (starting again one whose channel is gone, culled out
/// of range or never opened), and every effect sound follows its attachment and its modifier, as
/// the per-frame update does (`0x6f39b0`, `0x6f1fb0`).
#[allow(clippy::type_complexity, clippy::too_many_arguments)] // one Bevy system's full input set
fn run_object_effects(
    units: Query<
        (
            Entity,
            &NetEntity,
            Option<&MountChild>,
            Option<&AnimDriver>,
            Option<ModelView>,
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
    mounts: Query<(&NetEntity, Option<ModelView>), With<MountBody>>,
    objects: Query<(
        Entity,
        &NetEntity,
        &Guid,
        &Transform,
        Option<(&Transport, &TransportAnchor)>,
        Option<&CarSequence>,
        Has<VisualAttached>,
    )>,
    ship_props: Query<(Entity, &ShipProps), With<Transport>>,
    mut keys: MessageReader<AnimSoundEvent>,
    templates: Option<Res<GameObjectTemplates>>,
    current_map: Option<Res<CurrentMap>>,
    time: Res<Time>,
    frames: EffectFrames,
    mut managers: Local<EntityHashMap<EffectManager>>,
    mut go_packages: Local<GoPackages>,
    mut scratch: Local<(EntityHashSet, Vec<Cue>)>,
    mut next_sample: Local<f32>,
    effects: Res<ObjectEffects>,
    mut sound: EffectSound,
    mut owners: EffectOwners,
) {
    let EffectSound {
        kits,
        assets,
        out,
        config,
        listener,
    } = &mut sound;
    let (Some(kits), Some(assets)) = (kits.as_deref_mut(), assets.as_deref()) else {
        *owners.primed = false;
        return;
    };
    let out = &mut **out;
    let EffectOwners {
        units: changed_units,
        mounts: changed_mounts,
        dismounted,
        objects: new_objects,
        primed,
        due,
    } = &mut owners;
    due.clear();
    if std::mem::replace(&mut **primed, true) && !effects.is_changed() {
        due.extend(changed_units.iter());
        due.extend(changed_mounts.iter().map(|m| m.host));
        due.extend(dismounted.read());
        due.extend(managers.keys());
        go_packages.waiting.extend(
            new_objects
                .iter()
                .filter(|(_, net)| net.kind == EntityKind::GameObject)
                .map(|(entity, _)| entity),
        );
    } else {
        dismounted.clear();
        due.extend(units.iter().map(|u| u.0));
        *go_packages = GoPackages::default();
        go_packages.waiting.extend(
            objects
                .iter()
                .filter(|o| o.1.kind == EntityKind::GameObject)
                .map(|o| o.0),
        );
    }
    let traced = benilla_assets::trace::enabled_for("ofx");
    let play = Play {
        assets,
        config,
        listener: listener.pos,
        traced,
    };
    let cat = &effects.0;
    let (seen, cues) = &mut *scratch;
    seen.clear();
    for (
        entity,
        net,
        mount_child,
        driver,
        model,
        (movement, remote, spline, swim, modes, speeds),
    ) in units.iter_many(due.iter())
    {
        if !matches!(net.kind, EntityKind::Unit | EntityKind::Player) {
            continue;
        }
        let mount = mount_child.and_then(|mc| mounts.get(mc.0).ok());
        let display = mount.and_then(|(m, _)| m.display_id).or(net.display_id);
        let package = package_of(cat, display);
        let on_spline = movement.is_none() && remote.is_none() && spline.is_some();
        let motion = motion_of(
            unify(movement, remote, spline, None, swim, modes),
            on_spline,
            speeds,
        );
        cues.clear();
        if managers.get(&entity).is_some_and(|m| m.package != package) {
            if let Some(mut old) = managers.remove(&entity) {
                old.tear_down(cat, cues);
            }
        }
        if package != 0 {
            seen.insert(entity);
            if traced && !managers.contains_key(&entity) {
                let line = format!("start unit {entity} package {package}");
                benilla_assets::trace::line("ofx", &line);
            }
            let m = managers
                .entry(entity)
                .or_insert_with(|| EffectManager::start(cat, package, motion, cues));
            if m.fed_motion != motion {
                m.fed_motion = motion;
                m.movement(cat, motion.0, motion.1, cues);
            }
            let overlay = driver.and_then(AnimDriver::overlay_node);
            let slots = played_slots(model, mount.map(|(_, view)| view), overlay);
            if let Some(slots) = slots.filter(|s| m.fed_slots.as_ref() != Some(s)) {
                m.fed_slots = Some(slots);
                m.animation(cat, slots, cues);
            }
        }
        play.cues(cues, entity, kits, out, &frames, cat);
    }
    let here = current_map.map(|m| m.0);
    let dt = time.delta_secs();
    let GoPackages {
        owners: go_owners,
        waiting,
    } = &mut *go_packages;
    waiting.retain(|&entity| {
        let Ok((_, _, guid, ..)) = objects.get(entity) else {
            return false;
        };
        let template = templates.as_deref().and_then(|t| t.get(guid.0));
        // One whose template has not come back yet is asked again next frame.
        let Some(display) = template.map(|t| t.display_id) else {
            return true;
        };
        let package = cat
            .package_for_go_display(display)
            .filter(|&p| cat.has_package(p));
        if let Some(package) = package.filter(|&p| p != 0) {
            go_owners.insert(entity, package);
        }
        false
    });
    go_owners.retain(|&entity, _| objects.contains(entity));
    for (&entity, &package) in go_owners.iter() {
        let Ok((_, _, _, transform, transport, car, attached)) = objects.get(entity) else {
            continue;
        };
        seen.insert(entity);
        cues.clear();
        if traced && !managers.contains_key(&entity) {
            let at = bevy_to_wow(transform.translation);
            let line = format!("start go {entity} package {package} at {at:.1?}");
            benilla_assets::trace::line("ofx", &line);
        }
        let m = managers
            .entry(entity)
            .or_insert_with(|| EffectManager::init(cat, package, cues));
        if let Some((transport, anchor)) = transport {
            // The transport's speed off its frame's move (`0x70c550`), from rest at its creation.
            let pos = transform.translation;
            if let Some(last) = m.last_pos.replace(pos) {
                if dt > 0.0 {
                    m.speed = last.distance(pos) / dt;
                }
            } else {
                m.speed = 0.0;
            }
            // A boat's world object shows its ship state once loaded (`0x7134a0` -> `0x70b390`).
            let ship = here.and_then(|h| transport.ship_sequence(anchor, h));
            if let Some(sequence) = ship.filter(|&s| attached && m.fed_ship != Some(s)) {
                m.fed_ship = Some(sequence);
                if traced {
                    let line = format!("ship {entity} sequence {sequence} speed {:.2}", m.speed);
                    benilla_assets::trace::line("ofx", &line);
                }
                if let Some(s) = ship_sequence_state(sequence) {
                    m.ship_state(cat, s, cues);
                }
            }
        }
        // A car's sequence change (`0x70daa0` -> `0x70bb10`); a manager made after the car's first
        // set still takes it, as the reference's manager always predates it.
        if let Some(&CarSequence(sequence)) = car.filter(|c| m.fed_car != Some(c.0)) {
            m.fed_car = Some(sequence);
            if traced {
                let line = format!("car {entity} sequence {sequence} speed {:.2}", m.speed);
                benilla_assets::trace::line("ofx", &line);
            }
            m.go_animation(cat, sequence, cues);
        }
        play.cues(cues, entity, kits, out, &frames, cat);
    }
    // A transport's ship keys, from its own model or a prop of its world object (`0x7bd5a0`).
    for key in keys.read() {
        let Some(s) = ship_event_state(&key.ident) else {
            continue;
        };
        let owner = if objects.get(key.entity).is_ok_and(|o| o.4.is_some()) {
            Some(key.entity)
        } else {
            ship_props
                .iter()
                .find(|(_, props)| props.0.contains(&key.entity))
                .map(|(boat, _)| boat)
        };
        let Some((owner, m)) = owner.and_then(|o| Some((o, managers.get_mut(&o)?))) else {
            continue;
        };
        cues.clear();
        if traced {
            let tag = String::from_utf8_lossy(&key.ident);
            benilla_assets::trace::line("ofx", &format!("key {owner} {tag} state {s}"));
        }
        m.ship_state(cat, s, cues);
        play.cues(cues, owner, kits, out, &frames, cat);
    }
    for (&owner, m) in managers.iter() {
        cues.clear();
        m.keep_playing(cues);
        play.cues(cues, owner, kits, out, &frames, cat);
    }
    shut_down_gone(&mut managers, seen, out);
    follow_owners(out, &managers, &frames, cat, traced);
    // Once a second, each held loop's place and pitch as the manager computes them, which needs
    // no sound device.
    if traced && time.elapsed_secs() >= *next_sample {
        *next_sample = time.elapsed_secs() + 1.0;
        for (&owner, m) in managers.iter() {
            for l in &m.loops {
                let Some(effect) = cat.effect(l.effect) else {
                    continue;
                };
                let at = frames.point(owner, effect).map(bevy_to_wow);
                let pitch = effect.modifier.and_then(|md| md.pitch(m.speed));
                let line = format!(
                    "loop {owner} effect {} kit {:?} at {at:.1?} speed {:.2} pitch {pitch:?}",
                    l.effect, l.kit, m.speed
                );
                benilla_assets::trace::line("ofx", &line);
            }
        }
    }
}

/// Each effect sound's position and pitch, every frame (`0x6f1fb0`, `0x6f39b0`): at its owner's
/// attachment and offset, and at the pitch its modifier maps the owner's speed to. A one-shot's
/// pitch is set as it starts and again as the speed changes, which writing only a change is.
fn follow_owners(
    out: &mut SoundOutput,
    managers: &EntityHashMap<EffectManager>,
    frames: &EffectFrames,
    cat: &ObjectEffectCatalog,
    traced: bool,
) {
    for s in out.advanced.sounds_mut() {
        let (Some(owner), Some(effect)) = (s.tag.source, s.tag.effect) else {
            continue;
        };
        if let Some(p) = cat.effect(effect).and_then(|e| frames.point(owner, e)) {
            s.pos = p;
        }
    }
    for c in out.channels.iter_mut() {
        let (Some(owner), Some(id)) = (c.source(), c.effect) else {
            continue;
        };
        let Some(effect) = cat.effect(id) else {
            continue;
        };
        if let Some(p) = frames.point(owner, effect) {
            c.place(p);
        }
        let speed = managers.get(&owner).map_or(-1.0, |m| m.speed);
        if let Some(pitch) = effect.modifier.and_then(|m| m.pitch(speed)) {
            if c.set_pitch(pitch) && traced {
                benilla_assets::trace::line(
                    "ofx",
                    &format!(
                        "pitch {owner} effect {id} kit {} {pitch:.3} speed {speed:.2}",
                        c.kit
                    ),
                );
            }
        }
    }
}

/// Shut down the managers of units that are gone: their loops fade where they stood, cut loose
/// before the despawn reaper would stop them.
fn shut_down_gone(
    managers: &mut EntityHashMap<EffectManager>,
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

/// The channels of `owner`'s loop effects; its one-shots carry their effect too, and are cut, not
/// faded.
fn loop_channels(out: &mut SoundOutput, owner: Entity) -> impl Iterator<Item = &mut ActiveChannel> {
    out.channels
        .iter_mut()
        .filter(move |c| c.held() && c.source() == Some(owner))
}

/// Whether a sound is `owner`'s loop of `effect`.
fn is_loop(owner: Entity, effect: u32) -> impl Fn(&Tag) -> bool {
    move |t| t.held && t.source == Some(owner) && t.effect == Some(effect)
}

/// Fade `owner`'s loop of `effect` back in from wherever its fade stands (`0x6f6420`, `0x6f1fb0`);
/// `false` when nothing plays it.
fn fade_loop_in(out: &mut SoundOutput, owner: Entity, effect: u32) -> bool {
    let mut found = advanced::take_back(out, is_loop(owner, effect));
    for c in loop_channels(out, owner).filter(|c| c.effect == Some(effect)) {
        if let Some(fade) = c.fade.as_mut() {
            fade.fade_in();
        }
        found = true;
    }
    found
}

/// Fade out `owner`'s loop of `effect` (`0x6f61d0`). An advanced one stays the effect's own, to take
/// back (`0x6f6394`); the stop of any other lets go of it (`0x879840`).
fn release_loop(out: &mut SoundOutput, owner: Entity, effect: u32) {
    let kept = advanced::release(out, LOOP_FADE_SECS, is_loop(owner, effect));
    for c in loop_channels(out, owner).filter(|c| c.effect == Some(effect)) {
        if let Some(fade) = c.fade.as_mut() {
            fade.fade_out_over(LOOP_FADE_SECS);
        }
        if !kept {
            c.detach();
        }
    }
}

/// Fade out every loop of `owner` and cut it loose, as a manager's shutdown leaves them
/// (`0x6f70b0`).
fn orphan_loops(out: &mut SoundOutput, owner: Entity) {
    out.advanced
        .remove(|s| s.tag.held && s.tag.source == Some(owner));
    for c in loop_channels(out, owner) {
        if let Some(fade) = c.fade.as_mut() {
            fade.fade_out_over(LOOP_FADE_SECS);
        }
        c.detach();
    }
}

/// How an effect plays its kit: a loop effect loops it, unless its advanced row comes again on its
/// own (`0x6f1f64`), and a one-shot plays it once; neither minds a sound of its row nearby.
fn extras(kits: &SoundKits, owner: Entity, effect: u32, kit: u32, held: bool) -> PlayExtras {
    PlayExtras {
        source: Some(owner),
        force_loop: held && kits.usage(kit) != advanced::USAGE_REPEAT,
        once: !held,
        fade: held.then(|| ChannelFade::from_silence(LOOP_FADE_SECS, LOOP_FADE_SECS)),
        effect: Some(effect),
        held,
        stacks: true,
        ..default()
    }
}

/// The play path's fixed inputs for a frame.
struct Play<'a> {
    assets: &'a WorldAssets,
    config: &'a SoundConfig,
    listener: Vec3,
    traced: bool,
}

impl Play<'_> {
    /// Play `owner`'s cues: a one-shot and a new loop open at the effect's place, tagged with the
    /// effect so [`follow_owners`] keeps them there.
    fn cues(
        &self,
        cues: &[Cue],
        owner: Entity,
        kits: &mut SoundKits,
        out: &mut SoundOutput,
        frames: &EffectFrames,
        cat: &ObjectEffectCatalog,
    ) {
        for &cue in cues {
            if self.traced && !matches!(cue, Cue::Loop { .. }) {
                benilla_assets::trace::line("ofx", &format!("{owner} {cue:?}"));
            }
            let (effect, kit, looped) = match cue {
                Cue::Stop(kit) => {
                    stop_source_kit(out, owner, kit);
                    continue;
                }
                Cue::Release(effect) => {
                    release_loop(out, owner, effect);
                    continue;
                }
                Cue::Orphan => {
                    orphan_loops(out, owner);
                    continue;
                }
                Cue::OneShot { effect, kit } => (effect, kit, false),
                Cue::Loop { effect, kit } => {
                    if fade_loop_in(out, owner, effect) {
                        continue;
                    }
                    (effect, kit, true)
                }
            };
            // A kit absent from SoundEntries is silent, as the kit play returns on it.
            if kits.catalog().get(kit).is_none() {
                continue;
            }
            let pos = cat.effect(effect).and_then(|e| frames.point(owner, e));
            // A loop re-asks every frame until it opens: the once-a-second loop line covers it.
            if self.traced && !looped {
                benilla_assets::trace::line(
                    "ofx",
                    &format!(
                        "play {owner} effect {effect} kit {kit} loop={looped} at {:.1?}",
                        pos.map(bevy_to_wow)
                    ),
                );
            }
            let extras = extras(kits, owner, effect, kit, looped);
            if let Err(e) = play_kit_ext(
                kits,
                self.assets,
                out,
                self.config,
                self.listener,
                KitRef::Id(kit),
                pos,
                SoundCategory::Sfx,
                extras,
            ) {
                warn!("object effect sound (kit {kit}): {e:#}");
            }
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_systems(Startup, load_object_effects.after(AssetSet::Open))
        .add_systems(
            PostUpdate,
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
