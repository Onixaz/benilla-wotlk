//! Spell missiles: the projectile a cast with a `Spell.dbc` Speed above 0 flies at each target, and
//! the hand-off when it arrives. The router emits one [`MissileSpawn`] per GO; this module owns
//! launch and flight.
//!
//! Launch is release-keyed: a GO whose cast kit plays a body animation parks its projectiles on the
//! caster ([`PendingMissiles`]) until the animation's `$CSL`/`$CSR`/`$CST` (casting hand) or `$BWR`
//! (ranged) event latches where it fired, or `$BWR` its bow's HandArrow or rifle's Bullet
//! attachment ([`ReleaseLatches`]), and the caster's next display update launches them from there
//! (`0x734390`). A GO with no cast-kit animation launches at
//! once, and a queue whose event never fires launches when the one-shot ends, both from the `$CSL`
//! → `$CSR` → `$CST` → base cascade.
//!
//! The arrival deadline is fixed at GO: the launch flies `distance / Speed` less the time queued,
//! and a release already past it, as at melee range, shows only the impact. In flight the missile
//! homes on the target's live attachment and arrives on time.
//!
//! On arrival the reference picks an arm by whether the target guid still resolves, then by the hit
//! bit `[missile+0x38] & 1`, set only at the spawn:
//! - A live target hit: wound, flinch and impact visual, no word; here [`CastEventKind::Impact`].
//! - A live target missed: the outcome word, `UNIT_COMBAT` and chat, then the disposition; here the
//!   defense clip and [`MissileMiss`].
//! - No live target: the area kit on the caster, then each unit of the missile's list: its kits
//!   ([`CastEventKind::AreaImpact`]), or with outcomes its miss word; here
//!   [`CastEventKind::GroundImpact`] first. A target gone mid-flight lands here at its last aim, and
//!   a missile at an object that is not a unit lands here at once.
//!
//! A multi-target spell's one missile hops its list instead, from each unit landing to the next
//! ([`TargetList::bounce`]).
//!
//! With no visual-chain model a missile flies the wire's ammo (Auto Shot, Shoot, Throw: all
//! `SpellVisual` 0), an `ItemDisplayInfo` row resolved by shape: a model in the right slot is
//! `Item\ObjectComponents\Ammo\`, in the left `…\Weapon\` (thrown), each with its object skin. The
//! reference resolves the row, forking on the wire's ammo InventoryType (`0x19`, thrown), and the
//! shape rule matches it on every shipped row. A model id of -1 to -3 flies the caster's main, off
//! or ranged item, -4 and -5 the wire's ammo, each from its `InventoryType`'s folder (`0x732100`).
//! An item that makes no model flies the error cube (`0x7339e1`).
//!
//! A GO with no unit targets but a point flies one projectile at it (the reference's
//! empty-hit-array arm spawns one, unit slot −1): the Flare, a bomb thrown at empty ground. It aims
//! at a fixed point ([`Aim::Ground`]), arrives as [`CastEventKind::GroundImpact`] on the caster and
//! flies the same straight, arrive-on-time line as a unit missile: the reference's flight is
//! linear, with no gravity.
//!
//! A GO that names a trajectory flies the arc [`trajectory`] describes instead, landing at the
//! packet's delay.
//!
//! The spell's visual rows shape the flight ([`MissileShape`]): the release point gives way to
//! `SpellVisual` column 16's attachment plus the cast offset (`0x72e1b6`), the aim takes the
//! impact offset in the destination attachment's frame (`0x6ff6d0`), a follow flag hugs the ground
//! (`0x6fffc0`), a motion script moves the model off its path ([`motion`]), with one copy per
//! `SpellMissileMotion` count, and a targeting kit rides the target from launch to the flight's
//! end (`0x702986`).
//!
//! A row with flag `0x20` holds its model on the caster from cast start ([`PrecastHolds`]): the
//! first missile made after it takes it and leaves from where it was held, and every launch drops
//! it (`0x72df00`). A [`MissileRelease`] launches a queue at once (an interrupt, our own start, a
//! GO with no cast animation) or drops one cast's hold (the end-cast).
//!
//! A trajectory cast of ours ending any way but in success fizzles its missiles in flight: they
//! fade over half a second and play no impact (`0x6ff250`). Its GO re-times them (`0x6ff210`).
//!
//! A miss ends by its outcome ([`disposition`]): it flies past and fades, sticks in the shield,
//! bursts, glances off at half speed or flies back at the caster.
//!
//! Not built: homing aims at the attachment point, not
//! the ray-sphere intercept, the same body point in practice; and a ground aim on a moving
//! transport stays where it was, as the GO's dest is read in world space.

use benilla_world::rig_anim::{AnimClock, AnimPlayer, ArmParams};
use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;

use crate::units::creature_anim::spell_visual::{MissileItem, ERROR_CUBE};
use crate::units::creature_anim::ItemModel;
use crate::units::creature_anim::{
    oneshot_is_live, AnimData, AnimDriver, AnimSoundEvent, CastEvent, CastEventKind, DefenseAnim,
    FxClass, MissileRelease, MissileSpawn, ReleaseKind, SpellKitFx, SpellKitSound, SpellVisuals,
};
use benilla_assets::m2_url;

use super::equipment::{HeldWeapons, ItemDisplays};

mod cast_end;
mod disposition;
mod motion;
mod shape;
mod trajectory;
use super::spell_fx::{
    attach_effect_visuals, ensure_model, EffectHost, FxMaterials, PrecastDrop, SpellFx,
};
use super::{BoneAttach, DisplayModel, ModelHandle};
pub(super) use cast_end::end_cast_missiles;
use disposition::{DeckChase, MissKind};
pub(crate) use motion::{run_missile_motion, MissileMotion, MotionScripts};
pub(crate) use shape::MissileShape;
use shape::{FaceMotion, FollowGround, MissileSource};

/// The release events whose dispatcher arms drain the queue.
const RELEASE_IDENTS: [[u8; 4]; 4] = [*b"$CSL", *b"$CSR", *b"$CST", *b"$BWR"];

/// The launch cascade when no release event names a point, before the unit's base.
const MARKER_CASCADE: [[u8; 4]; 3] = [*b"$CSL", *b"$CSR", *b"$CST"];

/// Seconds a queue waits for a one-shot that never starts, well above the frame or two a release
/// animation takes to arm. The reference's per-animation finish callback always fires; here the end
/// is a polled edge, and a kit animation that never resolves on the model would hang the queue.
const RELEASE_WAIT_MAX: f32 = 0.25;

/// Seconds a latched special idle holds a queue: past it the release goes ahead (`0x734406`).
const SPECIAL_IDLE_HOLD_MAX: f32 = 2.0;

/// The destination attachments tried after the spawn's own tag, as the reference cascades.
const DEST_FALLBACKS: [u16; 2] = [0xf, 0x13];

/// `AnimationData.dbc` Stuck, what a missile lodged in its victim plays (`0x6fee00`).
const STUCK_ANIM: u16 = 191;

/// `AnimationData.dbc` the glancing missile's sequence (`0x702fc0`).
const GLANCE_ANIM: u16 = 198;

/// How long a blocked missile stays in the shield (`0x702fc0`).
const STUCK_SECS: f32 = 5.0;

/// The victim's ShieldBlock and Dodge clips, a miss's own (`0x7022d0`, `0x7030d7`).
const BLOCK_CLIP: u16 = 24;
const DODGE_CLIP: u16 = 30;

/// The burst a resisted missile leaves, hardcoded index 10 (`0x70318d`).
const RESIST_EFFECT: &str = "HARDCODED Resist Spell";

/// `AnimationData.dbc` InFlight, the sequence a projectile model plays in flight: a thrown weapon
/// tumbles end over end and shows its trail only here; a model without it plays its first clip.
const INFLIGHT_ANIM: u16 = 144;

/// The missile's orientation for flight direction `f`, the reference's frame: model +X along the
/// flight, side = up × dir, up = dir × side, so it never rolls however the flight pitches. In Bevy,
/// local −Z (wow +X) maps to `f` and local +Y (wow +Z) to that up.
fn missile_facing(f: Vec3) -> Quat {
    let side = Vec3::Y.cross(f);
    if side.length_squared() < 1e-6 {
        // Straight up or down: any roll will do.
        return Quat::from_rotation_arc(-Vec3::Z, f);
    }
    let up = f.cross(side.normalize()).normalize();
    // Columns are the images of local X, Y, Z: `f × up` (−side, the image of wow +Y), `up`, `−f`.
    Quat::from_mat3(&Mat3::from_cols(f.cross(up), up, -f))
}

/// The projectile's looping flight sound, `SpellVisual` field 10: the reference's first flight step
/// starts it and every later step moves it with the missile. Written by [`spawn_missiles`] and
/// [`move_missiles`] for `crate::sound::missile`.
#[derive(Message, Clone, Copy)]
pub(crate) enum MissileSound {
    /// Start `kit_sound` on the launched `entity`, born at `pos`, the launch point, since the new
    /// entity's `Transform` may not have flushed yet.
    Start {
        entity: Entity,
        kit_sound: u32,
        pos: Vec3,
        /// The unit it comes from and the one it flies at.
        ends: [Option<Entity>; 2],
    },
    /// The projectile arrived or streamed out.
    Stop { entity: Entity },
}

/// What a projectile flies at, the reference's two missile kinds: an owning unit slot, or −1 for
/// the location fallback.
#[derive(Clone, Copy)]
enum Aim {
    /// A unit target, homed to its live attachment, so a moving target bends the path.
    Unit {
        target: Entity,
        /// The attachment it homes to (`SpellVisual` column 10); `None` is the base.
        dest_tag: Option<u16>,
        /// The impact offset in that attachment's frame, Bevy model space (`0x6ff6d0`).
        offset: Vec3,
        /// The wire's `SpellMissInfo` code for a miss, which arrives as the victim's defense clip
        /// instead of the impact; `None` for a hit.
        miss: Option<u8>,
    },
    /// The GO's destination point; arrival is the ground hand-off on the caster.
    Ground(Vec3),
}

/// One projectile in flight.
#[derive(Component)]
pub(super) struct Missile {
    spell_id: u32,
    /// A ground arrival plays on the caster, a unit arrival on the target.
    caster: Entity,
    aim: Aim,
    /// The [`SpellFx`] cache key; `None` flies invisible and still impacts.
    path: Option<String>,
    /// Remaining flight time in seconds, the arrive-on-time integrator's state.
    arrive_in: f32,
    /// The flight time at launch, a scripted arc's progress clock (`0x7015d0`).
    flight_time: f32,
    parts_spawned: bool,
    /// The item glow still to hang on the model once it has built, 0 for none.
    glow: i32,
    /// A trajectory GO's flight.
    flight: Option<Flight>,
    /// The flight's own position; the model draws here plus a motion script's offset.
    pos: Vec3,
    /// Where the flight left from, and the aim of its last step.
    launch: Vec3,
    impact: Vec3,
    /// The share of the flight flown, in 3D and over the ground (`0x6ffed0`).
    progress: f32,
    h_progress: f32,
    /// `Spell.dbc` Speed, which a motion script's scalar and offset are relative to.
    base_speed: f32,
    /// A motion script's speed: the flight then closes at it, not on its deadline (`0x7004cd`).
    speed_override: Option<f32>,
    /// Columns 17-20 when the flight hugs the ground.
    follow: Option<FollowGround>,
    /// The model turns with its own motion, not toward the aim (`0x701230`).
    face: Option<FaceMotion>,
    /// A motion script moved the model off its path: the hit kit plays at the model (`0x702e5a`).
    off_path: bool,
    /// The copy's index among a motion's copies; only copy 0 floats a miss word (`0x703017`).
    index: u32,
    /// The unit owning the targeting kit, reaped when the flight ends (`0x6ff410`).
    targeting: Option<Targeting>,
    /// A motion script's last offset, turn and scale for the model (`0x700550`, `0x6feb20`).
    pose: Option<MotionPose>,
    /// How a miss ends; `None` for a hit (`0x6fefb0`). A listed flight asks its listed unit
    /// instead (`0x6feff0`, `0x6ff030`, `0x6ff070`).
    kind: Option<MissKind>,
    /// The outcome on the caster of the flight a reflect sends back; 0 is a hit.
    reflect_outcome: u8,
    /// Whether the miss's word and log have gone out (`0x100`).
    spent: bool,
    /// Seconds left of a failed cast's fade-out (`0x6ff250`).
    fizzle: Option<f32>,
    /// A flight no longer homing: past the target or glancing away.
    fixed_aim: Option<Vec3>,
    /// The last stretch of a fixed flight the model fades over, yards (`0x6ffcd0`).
    fade_over: Option<f32>,
    /// Seconds until the victim's defense clip, and the state that plays it (`0x7015d0`).
    victim_clip: Option<(f32, u32)>,
    /// The flight's yards per second, as launched.
    speed: f32,
    /// The time this cast was launched, a reflect's clock.
    cast_at: f32,
    /// Column 22's kit, re-armed when a reflect turns the flight.
    targeting_kit: u32,
    /// A targeting kit's models held at a ground aim, reaped with the flight (`0x702941`).
    targeting_points: Vec<Entity>,
    /// The carry along the target's transport (`0x6ffd70`).
    deck: DeckChase,
    /// The launch point rides the deck as well, a motion or follow flight (`0x7015d0`).
    launch_rides_deck: bool,
    /// The model's `SpellVisualEffectName` scale (`0x701230`).
    scale: f32,
    /// The targets it carries, and the listed unit it is on.
    list: Option<Box<ListFlight>>,
    /// A ground aim local to a transport, re-placed through it every step (`0x6ff320`).
    aim_deck: Option<(Entity, Vec3)>,
    /// The flight loop, restarted by each new flight off a landing (`0x702a3f`).
    sound: Option<u32>,
}

impl Missile {
    /// The unit it comes from and the one it flies at.
    fn ends(&self) -> [Option<Entity>; 2] {
        let target = match self.aim {
            Aim::Unit { target, .. } => Some(target),
            Aim::Ground(_) => None,
        };
        [Some(self.caster), target]
    }
}

/// The targets one missile carries (`0x733600`): it lands on them at its point, or hops them.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TargetList {
    pub(crate) units: Vec<ListedUnit>,
    /// The outcomes came with the list: a landing words its misses and plays no kits (`0x700fc3`).
    pub(crate) results: bool,
    /// Flag `0x200`: a unit landing hops on to the next listed unit (`0x702a60`).
    pub(crate) bounce: bool,
    /// The extra points; a landing plays the target kit at each (`0x701150`).
    pub(crate) points: Vec<DeckPoint>,
}

/// An extra target point (`0x80e44f`): local to its transport when it has one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DeckPoint {
    /// Bevy coords, local to `deck` when set.
    pub(crate) at: Vec3,
    pub(crate) deck: Option<Entity>,
    /// The world point at the GO, kept once the transport is gone (`0x80e570`).
    pub(crate) world: Vec3,
}

impl DeckPoint {
    /// Where it is now: through its transport while that is here, else its world point.
    pub(crate) fn place(&self, decks: &Query<&GlobalTransform>) -> Vec3 {
        self.deck
            .and_then(|d| decks.get(d).ok())
            .map_or(self.world, |g| deck_place(self.at, g))
    }
}

/// A transport-local point in the world: the transport's turn, then its place (`0x6ff320`).
pub(crate) fn deck_place(local: Vec3, deck: &GlobalTransform) -> Vec3 {
    deck.translation() + deck.rotation() * local
}

/// A world point in a transport's frame, the inverse of [`deck_place`].
pub(crate) fn deck_local(world: Vec3, deck: &GlobalTransform) -> Vec3 {
    deck.rotation().inverse() * (world - deck.translation())
}

/// One listed target, resolved by guid where the missile meets it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ListedUnit {
    pub(crate) guid: u64,
    /// Its `SpellMissInfo`, 0 for a hit.
    pub(crate) result: u8,
    /// A reflect's outcome on the caster.
    pub(crate) reflect: u8,
}

/// A missile's list and the unit it is on (`0x702a60`), with what a hop re-aims by.
#[derive(Clone, Debug)]
struct ListFlight {
    list: TargetList,
    current: usize,
    dest_tag: Option<u16>,
    offset: Vec3,
    reflect_glances: bool,
}

/// A blocked missile lodged in its victim: it rides the attachment until it expires (`0x6fee00`).
#[derive(Component)]
pub(super) struct StuckMissile {
    target: Entity,
    tag: u16,
    /// Its place and turn against the attachment and the victim's facing.
    local: Vec3,
    turn: Quat,
    until: f32,
    spell_id: u32,
    targeting: Option<Targeting>,
}

/// A targeting kit a unit wears for a flight, with the fade stamp its clear matches (`0x6ff410`).
#[derive(Clone, Copy, Debug)]
struct Targeting {
    unit: Entity,
    fade: u32,
    /// The kit cleared at the flight's end (`0x744bd0`, type 7).
    kit: u32,
}

/// A flight's fade stamp: the fire time in ms its targeting kit is played and cleared by.
fn fade_stamp(now: f32) -> u32 {
    (now * 1000.0) as u32
}

/// Clear a targeting kit off its unit by spell and fade stamp: its models alone carry the stamp,
/// so its beams and anim rate stay (`0x6ff410`, `0x744cc8`), as does an anim-kit effect whose own
/// fade stamp differs.
fn reap_targeting(
    t: Targeting,
    spell_id: u32,
    kit_fx: &mut MessageWriter<SpellKitFx>,
    kit_clears: &mut MessageWriter<crate::units::creature_anim::KitEffectClear>,
) {
    kit_fx.write(SpellKitFx::Reap {
        entity: t.unit,
        spell_id,
        class: FxClass::Targeting(t.fade),
    });
    kit_clears.write(crate::units::creature_anim::KitEffectClear {
        entity: t.unit,
        kit_id: t.kit,
        spell_id: Some(spell_id),
        fade: Some(t.fade),
    });
}

/// How a motion script draws the model against its flight.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MotionPose {
    /// Off the flight's position, Bevy space.
    pub(crate) offset: Vec3,
    /// In the model's frame, after it faces its motion.
    pub(crate) turn: Quat,
    pub(crate) scale: f32,
}

/// A trajectory missile's flight state.
struct Flight {
    /// `None` when no arc solves: the missile flies straight and lands on time.
    arc: Option<trajectory::Arc>,
    /// The caster and cast id a server hit names the missile by (`0x6ff2c0`).
    caster: u64,
    cast_id: u8,
    /// The server's hit point (`SMSG_SET_PROJECTILE_POSITION`).
    remote: Option<Vec3>,
    collider: Collider,
}

/// A trajectory missile's unit collision (`0x6fcb60`).
enum Collider {
    Off,
    /// Built on the first flight step, from the units then near the path.
    Pending {
        flags: u32,
        radius: f32,
        impact: Vec3,
    },
    Units {
        units: Vec<Entity>,
        dir: Vec2,
        radius: f32,
    },
}

/// The unit-side inputs of an attachment or marker position read: the base frame, the tables and
/// the pose, read through `RigPose::posed_point` without an anchor entity.
pub(crate) type AttachPosQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static GlobalTransform,
        Option<&'static BoneAttach>,
        Option<&'static benilla_world::rig_anim::RigPose>,
    ),
>;

/// A unit's attachment position through the tag cascade with `offset` (Bevy model space) in the
/// attachment's frame, or turned with the unit at its base; `None` only when the unit is gone.
fn attach_world_pos_offset(
    unit: Entity,
    tags: impl IntoIterator<Item = u16>,
    offset: Vec3,
    units: &AttachPosQuery,
    joints: &impl Frames,
) -> Option<Vec3> {
    let (base, bones, pose) = units.get(unit).ok()?;
    let base = joints.frame(unit).unwrap_or(*base);
    let point = bones.zip(pose).and_then(|(b, p)| {
        let (bone, at) = tags
            .into_iter()
            .find_map(|tag| b.points.get(&tag).copied())?;
        p.posed_point(&joints.rig_frame(p)?, bone, at + offset)
    });
    Some(point.unwrap_or_else(|| base.translation() + base.rotation() * offset))
}

/// Where a position helper reads an entity's world frame: where it stands, or, for a key handler
/// behind the pre-animate, where the last animate had it ([`benilla_world::rig_anim::KeyPlace`]).
trait Frames {
    fn frame(&self, entity: Entity) -> Option<GlobalTransform>;

    /// The frame a rig's bones hang from.
    fn rig_frame(&self, rig: &benilla_world::rig_anim::RigPose) -> Option<GlobalTransform> {
        self.frame(rig.joints_root)
    }
}

impl Frames for Query<'_, '_, &GlobalTransform> {
    fn frame(&self, entity: Entity) -> Option<GlobalTransform> {
        self.get(entity).ok().copied()
    }
}

impl Frames for benilla_world::rig_anim::KeyPlace<'_, '_> {
    fn frame(&self, entity: Entity) -> Option<GlobalTransform> {
        self.of(entity)
    }

    fn rig_frame(&self, rig: &benilla_world::rig_anim::RigPose) -> Option<GlobalTransform> {
        benilla_world::rig_anim::KeyPlace::frame(self, rig)
    }
}

/// This frame's aim; `hug` sets a unit aim's height over the target's feet (`0x6ff7e8`).
fn aim_point(
    aim: Aim,
    hug: Option<f32>,
    units: &AttachPosQuery,
    joints: &Query<&GlobalTransform>,
) -> Option<Vec3> {
    match aim {
        Aim::Unit {
            target,
            dest_tag,
            offset,
            ..
        } => {
            let mut at = attach_world_pos_offset(
                target,
                dest_tag.into_iter().chain(DEST_FALLBACKS),
                offset,
                units,
                joints,
            )?;
            if let Some(h) = hug {
                at.y = units.get(target).ok()?.0.translation().y + h;
            }
            Some(at)
        }
        Aim::Ground(pos) => Some(pos),
    }
}

/// The launch override's point (`0x720bf0`), `None` to keep the release point.
fn source_world_pos(
    caster: Entity,
    source: MissileSource,
    units: &AttachPosQuery,
    joints: &Query<&GlobalTransform>,
    weapons: &HeldWeapons,
) -> Option<Vec3> {
    let (base, bones, pose) = units.get(caster).ok()?;
    let (bones, pose) = bones.zip(pose)?;
    let root = joints.get(pose.joints_root).ok()?;
    let at = |(bone, at): (u16, Vec3)| pose.posed_point(root, bone, at + source.offset);
    match source.tag {
        Some(tag) => at(weapons.effect_point(caster, bones, tag)?),
        None => bones
            .points
            .get(&shape::SPELL_HAND_DIRECTED)
            .copied()
            .and_then(at)
            .or_else(|| Some(base.translation() + base.affine().transform_vector3(source.offset))),
    }
}

/// Where one queued GO leaves from: its launch override, else the release point.
fn fire_pos(
    go: &QueuedGo,
    release: Option<Vec3>,
    units: &AttachPosQuery,
    joints: &Query<&GlobalTransform>,
    weapons: &HeldWeapons,
) -> Option<Vec3> {
    go.spawn
        .shape
        .source
        .and_then(|s| source_world_pos(go.spawn.caster, s, units, joints, weapons))
        .or(release)
}

/// The caster's launch point: the fired release event's own marker, as the dispatcher passes the
/// event's live position, else the cascade at this pose.
fn launch_world_pos(
    caster: Entity,
    fired: Option<[u8; 4]>,
    units: &AttachPosQuery,
    joints: &impl Frames,
) -> Option<Vec3> {
    let (base, bones, pose) = units.get(caster).ok()?;
    let base = joints.frame(caster).unwrap_or(*base);
    let point = bones.zip(pose).and_then(|(b, p)| {
        let (bone, offset) = fired
            .into_iter()
            .chain(MARKER_CASCADE)
            .find_map(|ident| b.markers.get(&ident).copied())?;
        p.posed_point(&joints.rig_frame(p)?, bone, offset)
    });
    Some(point.unwrap_or_else(|| base.translation()))
}

/// Where an aim launches from (`0x6fcd60`): the model's `$AIM` event, else the cast markers and
/// the unit's base (`0x71a720`).
pub(crate) fn aim_launch_pos(
    caster: Entity,
    units: &AttachPosQuery,
    joints: &Query<&GlobalTransform>,
) -> Option<Vec3> {
    launch_world_pos(caster, Some(*b"$AIM"), units, joints)
}

/// One GO's projectiles parked on the caster until the release keyframe, a node of the reference's
/// `unit+0xac` list; its model loads from queue time, as the reference creates the M2 there.
struct QueuedGo {
    spawn: MissileSpawn,
    /// The [`SpellFx`] key that becomes [`Missile::path`].
    key: Option<String>,
    /// Seconds queued, subtracted from the flight at launch (the reference's `elapsed` term).
    queued: f32,
    /// A one-shot has played on the caster since queuing, which arms the anim-end flush.
    saw_oneshot: bool,
    /// Its first missile took the caster's held model (`0x73304d`).
    takes_hold: bool,
    /// The item model's own `ItemVisuals` glow, 0 for none.
    glow: i32,
}

/// Every caster's queue of projectiles awaiting release, the reference's unit `+0xac` list of
/// missile nodes, filled by the spawner and drained in the unit's display update; a caster that
/// streams out drops its queue. It is also a gate: every release key's handler tests the list head
/// and only when a projectile waits latches its release, and `$BWR` re-animates the ranged prop.
#[derive(Resource, Default)]
pub(crate) struct PendingMissiles(EntityHashMap<Vec<QueuedGo>>);

/// Each caster's latched release key position, the unit's `[+0xaf0]` under `[+0xa30] & 0x80000000`
/// (`0x715a50`): set in the key's handler, launched and cleared in the next display update.
#[derive(Resource, Default)]
pub(crate) struct ReleaseLatches(EntityHashMap<Vec3>);

impl PendingMissiles {
    /// Whether a projectile waits on `caster` for its release keyframe, the reference's list-head
    /// test; [`crate::units::ranged_flex`] asks it before the drain, in the reference's order.
    pub(crate) fn releasing(&self, caster: Entity) -> bool {
        self.0.get(&caster).is_some_and(|q| !q.is_empty())
    }

    /// Whether a projectile of `spell_id` waits on `caster`, the applied core's skip (`0x724b92`).
    pub(crate) fn queues(&self, caster: Entity, spell_id: u32) -> bool {
        self.0
            .get(&caster)
            .is_some_and(|q| q.iter().any(|g| g.spawn.spell_id == spell_id))
    }

    /// Queues one projectile on `caster` for tests of the gate's consumers; only its presence
    /// matters.
    #[cfg(test)]
    pub(crate) fn queue_a_shot(app: &mut bevy::app::App, caster: Entity) {
        let spawn = MissileSpawn {
            caster,
            spell_id: 75,
            path: None,
            item: None,
            dest_tag: None,
            speed: 40.0,
            targets: Vec::new(),
            reflects: Vec::new(),
            reflect_glances: false,
            scale: 1.0,
            ground_aim: None,
            missile_sound: None,
            awaits_release: true,
            trajectory: None,
            shape: MissileShape::default(),
            from: None,
            list: None,
            aim_deck: None,
            seq: 0,
        };
        app.world_mut()
            .resource_mut::<Self>()
            .0
            .entry(caster)
            .or_default()
            .push(QueuedGo {
                spawn,
                key: None,
                queued: 0.0,
                saw_oneshot: false,
                takes_hold: false,
                glow: 0,
            });
    }
}

/// The ammo display's flight model by the shape rule (module docs), as a [`SpellFx`] entry keyed
/// `ammo:<display id>`, so two displays sharing a model but not a skin never collide.
fn ensure_ammo_model(
    fx: &mut SpellFx,
    displays: &ItemDisplays,
    display_id: u32,
    asset_server: &AssetServer,
) -> Option<String> {
    let key = format!("ammo:{display_id}");
    if !fx.models.contains_key(&key) {
        let row = displays.catalog.get(display_id)?;
        let (dir_name, col) = if row.model[0].is_some() {
            ("Weapon", 0)
        } else {
            ("Ammo", 1)
        };
        let model = row.model[col].as_ref()?;
        let dir = format!("Item\\ObjectComponents\\{dir_name}");
        let dm = DisplayModel {
            handle: ModelHandle::M2(asset_server.load(m2_url(&format!("{dir}\\{model}")))),
            object_texture: row.model_texture[col].clone(),
            dir,
            ..super::empty_shell()
        };
        fx.models.insert(key.clone(), dm);
    }
    Some(key)
}

/// An item's model as a missile flies it (`0x732100`): its `InventoryType`'s folder, the left model
/// else the right with its own skin, keyed `item:<display id>:<inventory type>`.
fn ensure_item_model(
    fx: &mut SpellFx,
    displays: &ItemDisplays,
    item: ItemModel,
    asset_server: &AssetServer,
) -> Option<String> {
    let key = format!("item:{}:{}", item.display_id, item.inventory_type);
    if !fx.models.contains_key(&key) {
        let (dir, model, texture) =
            item_model_file(displays.catalog.get(item.display_id)?, item.inventory_type)?;
        let dm = DisplayModel {
            handle: ModelHandle::M2(asset_server.load(m2_url(&format!("{dir}\\{model}")))),
            object_texture: texture,
            dir,
            ..super::empty_shell()
        };
        fx.models.insert(key.clone(), dm);
    }
    Some(key)
}

/// An item's model file by its `InventoryType` (`0x732100`): the folder, the left model else the
/// right, and that side's skin.
fn item_model_file(
    row: &benilla_formats::ItemDisplay,
    inventory_type: u32,
) -> Option<(String, String, Option<String>)> {
    let dir = format!("Item\\ObjectComponents\\{}", item_folder(inventory_type)?);
    let col = if row.model[0].is_some() { 0 } else { 1 };
    let model = row.model[col].clone()?;
    Some((dir, model, row.model_texture[col].clone()))
}

/// The folder an item's `InventoryType` keeps its model in (`0x732125`); a head item's file,
/// `<model>.mdx_<prefix><sex>.mdx`, is never shipped, so it flies the error cube (`0x732213`).
fn item_folder(inventory_type: u32) -> Option<&'static str> {
    Some(match inventory_type {
        1 => return None,
        3 => "Shoulder",
        14 => "Shield",
        24 => "Ammo",
        27 => "Quiver",
        _ => "Weapon",
    })
}

/// A held item missile's scale, the caster's seat for the item's `InventoryType` as the world scale
/// of its attachment (`0x73230c`); `None` with no posed model or no such attachment.
fn item_seat_scale(
    caster: Entity,
    inventory_type: u32,
    units: &AttachPosQuery,
    joints: &Query<&GlobalTransform>,
) -> Option<f32> {
    let attachment = match inventory_type {
        1 => 11,
        14 => 0,
        22 => 2,
        24 | 25 => return None,
        _ => 1,
    };
    let (_, bones, pose) = units.get(caster).ok()?;
    let (bones, pose) = bones.zip(pose)?;
    let &(bone, _) = bones.points.get(&attachment)?;
    let model = *pose.model.get(bone as usize)?;
    let root = joints.get(pose.joints_root).ok()?;
    // The attachment matrix's first row, the WoW +X axis, Bevy -Z.
    Some((root.affine() * model).transform_vector3(Vec3::Z).length())
}

/// A travelling spell's deferred miss word. `SMSG_SPELL_GO` skips its inline word when the
/// `Spell.dbc` Speed is nonzero; the arrival re-resolves the spell from `[missile+0x18]` and calls
/// the same emitter. Its source class, CVar gates and colour are
/// `crate::units::combat_text::missile_miss_text`'s.
#[derive(Message, Clone, Copy)]
pub(crate) struct MissileMiss {
    /// The colour law's source class (`K`).
    pub(crate) caster: Entity,
    /// Always the missed target; only the no-target arm's words take each list entry's target.
    /// Unlike the inline site the arrival floats Reflect over the target.
    pub(crate) anchor: Entity,
    /// The colour law's `B` bit resolves off its record.
    pub(crate) spell_id: u32,
    /// The wire's `SpellMissInfo` code (1–11).
    pub(crate) code: u8,
}

/// The melee `$CPP` dispatch's victim states ([`DefenseAnim`]) that play Dodge and ShieldBlock.
const DODGE_STATE: u32 = 2;
const BLOCK_STATE: u32 = 5;

/// What a launch or a landing emits, one parameter as both systems sit at Bevy's ceiling.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct ArrivalOut<'w, 's> {
    impacts: MessageWriter<'w, CastEvent>,
    defenses: MessageWriter<'w, DefenseAnim>,
    words: MessageWriter<'w, MissileMiss>,
    /// The targeting kit's play, armed at launch and cleared at the flight's end.
    kit: crate::units::creature_anim::UnitKitLanes<'w, 's>,
    bursts: MessageWriter<'w, super::dest_fx::GroundBurst>,
    visuals: Option<Res<'w, SpellVisuals>>,
    clips: Query<'w, 's, &'static benilla_assets::ModelAnimations>,
    /// Where a beam spell's flag-0x1 targeting kit waits, and what it needs to tell.
    waits: Option<ResMut<'w, crate::units::creature_anim::BeamKitWaits>>,
    spells: Option<Res<'w, crate::windows::action::Spells>>,
    kinds: Query<'w, 's, &'static benilla_session::net::NetEntity>,
    time: Res<'w, Time>,
    /// A listed guid's unit, looked up where the missile meets it.
    index: Option<Res<'w, benilla_session::net::GuidIndex>>,
    /// Our own player, which plays an area landing whose caster is gone (`0x700ed9`).
    me: Query<'w, 's, Entity, With<benilla_session::net::SelfPlayer>>,
    /// What is placed in the world, and where.
    placed: Query<'w, 's, &'static GlobalTransform>,
}

impl ArrivalOut<'_, '_> {
    /// A listed guid's unit; an object of another type names none (`0x700fb1`).
    fn listed_unit(&self, guid: u64) -> Option<Entity> {
        let unit = *self.index.as_deref()?.0.get(&guid)?;
        let other = self.kinds.get(unit).is_ok_and(|n| !is_unit_kind(n.kind));
        (!other && self.placed.contains(unit)).then_some(unit)
    }
}

/// What an arrival leaves to the flight.
enum AfterArrival {
    End,
    Stick,
    Glance,
    Reflect,
}

/// The arrival hand-off by the reference's per-tick arms; `model` is where it drew last and
/// `turn` its facing.
fn arrival_handoff(
    missile: &Missile,
    at: Vec3,
    model: Vec3,
    turn: Quat,
    out: &mut ArrivalOut,
    play_seq: &mut crate::units::creature_anim::PlaySeq,
) -> AfterArrival {
    if missile.spent {
        return AfterArrival::End;
    }
    // A fresh tick sorts the arrival after the frame's packet handlers, as the reference plays it.
    let mut event = |entity, kind| CastEvent {
        entity,
        spell_id: missile.spell_id,
        kind,
        cast_count: 0,
        seq: play_seq.next(),
    };
    match missile.aim {
        // A fizzled missile's hit plays no kit (`0x702e00`).
        Aim::Unit { miss: None, .. } if missile.fizzle.is_some() => {}
        Aim::Unit {
            target, miss: None, ..
        } => {
            // At the model if scripted off its path, at the aim if hugging (`0x702e5a`).
            let at = if missile.off_path {
                Some(model)
            } else {
                missile.follow.filter(|f| f.hugs_target()).map(|_| at)
            };
            let kind = CastEventKind::Impact {
                on_caster: target == missile.caster,
                at,
                caster: missile.caster,
            };
            out.impacts.write(event(target, kind));
        }
        Aim::Unit {
            target,
            miss: Some(code),
            ..
        } => {
            if missile.index == 0 {
                out.words.write(MissileMiss {
                    caster: missile.caster,
                    anchor: target,
                    spell_id: missile.spell_id,
                    code,
                });
            }
            // The dodge a resist and a reflect draw on arrival (`0x7030d7`).
            if matches!(missile.kind, Some(MissKind::Resisted | MissKind::Reflect)) {
                out.defenses.write(DefenseAnim {
                    victim: target,
                    victim_state: DODGE_STATE,
                });
            }
            match missile.kind {
                Some(MissKind::Stuck) => return AfterArrival::Stick,
                Some(MissKind::Glance) => return AfterArrival::Glance,
                Some(MissKind::Reflect) => return AfterArrival::Reflect,
                Some(MissKind::Resisted) => resist_burst(target, at, turn, out),
                Some(MissKind::Wide) | None => {}
            }
        }
        Aim::Ground(_) => land_on_area(missile, at, out, play_seq),
    }
    AfterArrival::End
}

/// A landing with no unit to hit (`0x700e20`): the impact area kit at `at` through the caster, or
/// our own player when it is gone; then, for a spell with a visual row (`0x703591`), each listed
/// unit's impact and state kits, or with outcomes its miss word.
fn land_on_area(
    missile: &Missile,
    at: Vec3,
    out: &mut ArrivalOut,
    play_seq: &mut crate::units::creature_anim::PlaySeq,
) {
    let landing = AreaLanding {
        caster: missile.caster,
        spell_id: missile.spell_id,
        list: missile.list.as_deref().map(|l| &l.list),
        words: !missile.spent && missile.index == 0,
        kits: missile.fizzle.is_none(),
        deck: missile.aim_deck,
    };
    landing.land(at, out, play_seq);
}

/// Who and what an area landing plays.
struct AreaLanding<'a> {
    caster: Entity,
    spell_id: u32,
    list: Option<&'a TargetList>,
    /// The landing may word its misses: copy 0 alone, and once (`0x700fe3`, `0x700ff1`).
    words: bool,
    /// Whether it plays its area and unit kits, which a fizzled missile does not (`0x700e81`,
    /// `0x70105d`).
    kits: bool,
    /// The aim's transport and the point in its frame, which the area kit rides (`0x700e20`).
    deck: Option<(Entity, Vec3)>,
}

impl AreaLanding<'_> {
    fn land(
        &self,
        at: Vec3,
        out: &mut ArrivalOut,
        play_seq: &mut crate::units::creature_anim::PlaySeq,
    ) {
        let (caster, spell_id) = (self.caster, self.spell_id);
        let mut event = |entity, kind| CastEvent {
            entity,
            spell_id,
            kind,
            cast_count: 0,
            seq: play_seq.next(),
        };
        let host = if out.placed.contains(caster) {
            Some(caster)
        } else {
            out.me.iter().next()
        };
        if let Some(host) = host.filter(|_| self.kits) {
            out.impacts.write(event(
                host,
                CastEventKind::GroundImpact {
                    pos: at,
                    deck: self.deck,
                },
            ));
        }
        let Some(list) = self.list else {
            return;
        };
        let has_visual = out
            .spells
            .as_deref()
            .and_then(|s| s.catalog.get(spell_id))
            .zip(out.visuals.as_deref())
            .is_some_and(|(d, v)| v.0.stages(d.visual).is_some());
        if !has_visual {
            return;
        }
        for u in &list.units {
            let Some(unit) = out.listed_unit(u.guid) else {
                continue;
            };
            if !list.results && self.kits {
                out.impacts
                    .write(event(unit, CastEventKind::AreaImpact { caster }));
            } else if list.results && u.result != 0 && self.words {
                out.words.write(MissileMiss {
                    caster,
                    anchor: unit,
                    spell_id,
                    code: u.result,
                });
            }
        }
        // Each point plays the target kit there through the caster, none with it gone; a point
        // whose transport is still here rides it (`0x701150`).
        if out.placed.contains(caster) {
            for p in &list.points {
                let pos = p.place(&out.placed);
                let deck = p
                    .deck
                    .filter(|&d| out.placed.contains(d))
                    .map(|d| (d, p.at));
                out.impacts
                    .write(event(caster, CastEventKind::PointImpact { pos, deck }));
            }
        }
    }
}

/// What a hop off a listed unit did (`0x702a60`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Hop {
    /// Past the list's end: the landing stands.
    Done,
    /// Re-aimed at the next listed unit.
    On,
    /// Every unit left names none, so it lands on the area at once (`0x7023fe`).
    Stranded,
}

/// Hop on to the next listed unit from the landing, at the flight's own speed and with that unit's
/// outcome (`0x702a60`, `0x7022d0`); a guid naming no unit is skipped.
fn hop(
    m: &mut Missile,
    now: f32,
    units: &AttachPosQuery,
    joints: &Query<&GlobalTransform>,
    out: &mut ArrivalOut,
) -> Hop {
    let Some(l) = m.list.as_deref_mut().filter(|l| l.list.bounce) else {
        return Hop::Done;
    };
    let mut skipped = false;
    let (unit, next) = loop {
        l.current += 1;
        let Some(&next) = l.list.units.get(l.current) else {
            return if skipped { Hop::Stranded } else { Hop::Done };
        };
        match out.listed_unit(next.guid) {
            Some(unit) => break (unit, next),
            None => skipped = true,
        }
    };
    let route = (next.result != 0).then(|| disposition::classify(next.result, l.reflect_glances));
    let kind = route.map(|(kind, _)| kind);
    let aim = Aim::Unit {
        target: unit,
        dest_tag: if kind == Some(MissKind::Stuck) {
            Some(disposition::SHIELD_ATTACHMENT)
        } else {
            l.dest_tag
        },
        offset: l.offset,
        miss: route.map(|(_, code)| code),
    };
    let Some(at) = aim_point(aim, None, units, joints) else {
        return Hop::Stranded;
    };
    if let Some(t) = m.targeting.take() {
        reap_targeting(t, m.spell_id, &mut out.kit.fx, &mut out.kit.kit_clears);
    }
    let from = m.impact;
    m.aim = aim;
    m.kind = kind;
    m.reflect_outcome = next.reflect;
    // The hop clears the spent, homing and route bits (`0x702a9f`).
    m.spent = false;
    m.pos = from;
    m.launch = from;
    m.progress = 0.0;
    m.h_progress = 0.0;
    m.arrive_in = from.distance(at) / m.speed.max(f32::EPSILON);
    m.fixed_aim = None;
    m.fade_over = None;
    if kind == Some(MissKind::Wide) {
        m.fixed_aim = Some(disposition::wide_aim(from, at, m.speed, signed_random()));
        m.arrive_in += disposition::PAST_TARGET_SECS;
        m.fade_over = Some(m.speed * disposition::PAST_TARGET_SECS);
    }
    m.flight_time = m.arrive_in;
    // A hop times no victim clip (`0x7025d8`).
    m.victim_clip = None;
    m.deck = DeckChase::default();
    if m.targeting_kit != 0 {
        let fade = fade_stamp(now);
        m.targeting = arm_targeting_kit(unit, m.caster, m.spell_id, m.targeting_kit, fade, out);
    }
    Hop::On
}

/// The resist burst at the landing, at the missile's facing and its row's scale, in the list of the
/// unit that resisted, of no spell (`0x703191`).
fn resist_burst(target: Entity, at: Vec3, turn: Quat, out: &mut ArrivalOut) {
    let Some(visuals) = out.visuals.as_deref() else {
        return;
    };
    let Some((effect, path)) = visuals.0.hardcoded_effect(RESIST_EFFECT) else {
        return;
    };
    let scale = visuals
        .0
        .effect_scale(effect)
        .map_or(1.0, |s| s.planted(1.0));
    out.bursts.write(super::dest_fx::GroundBurst {
        path: path.to_string(),
        pos: at,
        attach: None,
        scale,
        turn: Quat::from_rotation_y(turn.to_euler(EulerRot::YXZ).0),
        owner: Some((target, 0)),
        spell_id: 0,
        kit_id: 0,
        looping: false,
        ride: None,
        voice: None,
    });
}

/// Play sequence `anim` on the missile's model, if it has one: applied after the frame's systems.
fn play_missile_sequence(commands: &mut Commands, entity: Entity, key: String, anim: u16) {
    commands.entity(entity).queue(move |mut e: EntityWorldMut| {
        let found = e
            .world()
            .get_resource::<SpellFx>()
            .and_then(|fx| fx.models.get(&key))
            .and_then(|dm| dm.animations.as_ref())
            .and_then(|a| {
                a.clips
                    .iter()
                    .enumerate()
                    .find(|(_, c)| c.anim_id == anim)
                    .map(|(i, c)| (i as u16, c.clone()))
            });
        let clock = e
            .world()
            .get_resource::<AnimClock>()
            .copied()
            .or_else(|| e.world().get_resource::<Time>().map(AnimClock::from_time))
            .unwrap_or_default();
        if let (Some((clip_idx, clip)), Some(mut player)) = (found, e.get_mut::<AnimPlayer>()) {
            player.arm_bone(
                0,
                clip_idx,
                &clip,
                ArmParams {
                    requested_id: Some(anim),
                    ..Default::default()
                },
                &clock,
            );
        }
    });
}

/// A victim's defense clip for this route, due half its length before the landing (`0x7022d0`):
/// `Some` to count down, written at once when already due; only a modelled flight plays one.
fn victim_clip(
    target: Entity,
    kind: Option<MissKind>,
    arrive_in: f32,
    modelled: bool,
    out: &mut ArrivalOut,
) -> Option<(f32, u32)> {
    let (clip, state) = match kind {
        Some(MissKind::Stuck) => (BLOCK_CLIP, BLOCK_STATE),
        Some(MissKind::Glance) => (DODGE_CLIP, DODGE_STATE),
        _ => return None,
    };
    if !modelled {
        return None;
    }
    let half = out
        .clips
        .get(target)
        .ok()
        .and_then(|a| a.find(clip))
        .map_or(0.0, |c| c.duration * 0.5);
    let due = arrive_in - half;
    if due > 0.0 {
        return Some((due, state));
    }
    out.defenses.write(DefenseAnim {
        victim: target,
        victim_state: state,
    });
    None
}

/// Lodge a blocked missile in the victim's attachment (`0x6fee00`); `false` with no model on the
/// flight or no such attachment. The reference parents it to the attachment's whole frame; here it
/// turns with the unit, as the attachment's own rotation is not read.
fn stick(
    entity: Entity,
    missile: &Missile,
    transform: &Transform,
    now: f32,
    units: &AttachPosQuery,
    joints: &Query<&GlobalTransform>,
    commands: &mut Commands,
) -> bool {
    // A fizzled missile does not lodge (`0x6fee79`).
    let Some((target, tag, key)) = lodge(missile, units).filter(|_| missile.fizzle.is_none())
    else {
        return false;
    };
    let Ok((base, ..)) = units.get(target) else {
        return false;
    };
    let Some(anchor) = attach_world_pos_offset(target, [tag], Vec3::ZERO, units, joints) else {
        return false;
    };
    let facing = base.rotation().inverse();
    commands
        .entity(entity)
        // Its map entity goes (`0x6feec1`) and the model hangs on the victim's attachment
        // (`0x831630` at `0x6fef13`), whose place in the scene it follows.
        .remove::<(
            Missile,
            benilla_world::scene_list::MapModel,
            benilla_world::scene_list::SceneBounds,
            benilla_world::scene_list::MapLinkOrder,
            benilla_world::scene_list::SceneAnimLinked,
            benilla_world::wmo_portal::UnitWmoRoom,
        )>()
        .insert((
            StuckMissile {
                target,
                tag,
                local: facing * (transform.translation - anchor),
                turn: facing * transform.rotation,
                until: now + STUCK_SECS,
                spell_id: missile.spell_id,
                targeting: missile.targeting,
            },
            benilla_world::scene_list::SceneKept::default(),
            benilla_world::scene_list::SceneCast::default(),
            benilla_world::model_fade::ParentModel(target),
            benilla_world::scene_list::AttachedSlot(tag),
        ));
    play_missile_sequence(commands, entity, key, STUCK_ANIM);
    true
}

/// Where a blocked missile lodges (`0x6fee00`): its victim, the attachment and its model's key;
/// `None` with no drawn model or no such attachment.
fn lodge(missile: &Missile, units: &AttachPosQuery) -> Option<(Entity, u16, String)> {
    let Aim::Unit {
        target, dest_tag, ..
    } = missile.aim
    else {
        return None;
    };
    let key = missile.path.clone().filter(|_| missile.parts_spawned)?;
    let (_, Some(bones), _) = units.get(target).ok()? else {
        return None;
    };
    let tag = dest_tag
        .into_iter()
        .chain(DEST_FALLBACKS)
        .find(|t| bones.points.contains_key(t))?;
    Some((target, tag, key))
}

/// Turn a parried missile away at half speed, fading out (`0x702fc0`); `false` straight up or down.
fn glance_off(entity: Entity, m: &mut Missile, commands: &mut Commands) -> bool {
    let [spin, tilt, _] = motion::draw_randoms().map(|r| r * 2.0 - 1.0);
    let Some(dir) = disposition::glance_dir(m.pos - m.impact, spin, tilt) else {
        return false;
    };
    m.speed *= 0.5;
    m.pos = m.impact;
    let reach = m.speed * disposition::PAST_TARGET_SECS;
    m.fixed_aim = Some(m.pos + dir * reach);
    m.fade_over = Some(reach);
    m.arrive_in = disposition::PAST_TARGET_SECS;
    m.flight_time = disposition::PAST_TARGET_SECS;
    m.spent = true;
    if let Some(key) = m.path.clone() {
        play_missile_sequence(commands, entity, key, GLANCE_ANIM);
    }
    true
}

/// Send a reflected missile back at its caster from where it reached (`0x702fc0`, `0x7022d0`).
fn reflect_back(
    m: &mut Missile,
    now: f32,
    units: &AttachPosQuery,
    joints: &Query<&GlobalTransform>,
    out: &mut ArrivalOut,
) -> bool {
    let Aim::Unit {
        dest_tag, offset, ..
    } = m.aim
    else {
        return false;
    };
    let route = (m.reflect_outcome != 0).then(|| disposition::classify(m.reflect_outcome, false));
    let kind = route.map(|(kind, _)| kind);
    let aim = Aim::Unit {
        target: m.caster,
        dest_tag: if kind == Some(MissKind::Stuck) {
            Some(disposition::SHIELD_ATTACHMENT)
        } else {
            dest_tag
        },
        offset,
        miss: route.map(|(_, code)| code),
    };
    let Some(at) = aim_point(aim, None, units, joints) else {
        return false;
    };
    let from = m.impact;
    let distance = from.distance(at);
    let speed = disposition::relaunch_speed(m.speed, distance, now - m.cast_at);
    if let Some(t) = m.targeting.take() {
        reap_targeting(t, m.spell_id, &mut out.kit.fx, &mut out.kit.kit_clears);
    }
    m.aim = aim;
    m.kind = kind;
    m.reflect_outcome = 0;
    m.pos = from;
    m.launch = from;
    m.progress = 0.0;
    m.h_progress = 0.0;
    m.flight = None;
    m.speed = speed;
    m.arrive_in = distance / speed;
    m.fixed_aim = None;
    m.fade_over = None;
    if kind == Some(MissKind::Wide) {
        m.fixed_aim = Some(disposition::wide_aim(from, at, speed, signed_random()));
        m.arrive_in += disposition::PAST_TARGET_SECS;
        m.fade_over = Some(speed * disposition::PAST_TARGET_SECS);
    }
    m.flight_time = m.arrive_in;
    m.victim_clip = victim_clip(m.caster, kind, m.arrive_in, m.path.is_some(), out);
    if m.targeting_kit != 0 {
        let fade = fade_stamp(now);
        m.targeting = arm_targeting_kit(m.caster, m.caster, m.spell_id, m.targeting_kit, fade, out);
    }
    true
}

/// One draw in -1 to 1, as the reference's signed generator.
fn signed_random() -> f32 {
    motion::draw_randoms()[0] * 2.0 - 1.0
}

/// Move each lodged missile with its victim, by its live model (`0x703900` re-hangs them when that
/// changes), and free it on expiry or when the victim is gone.
fn carry_stuck_missiles(
    now: f32,
    stuck: &mut Query<(Entity, &StuckMissile, &mut Transform), Without<Missile>>,
    units: &AttachPosQuery,
    joints: &Query<&GlobalTransform>,
    commands: &mut Commands,
    kit_fx: &mut MessageWriter<SpellKitFx>,
    kit_clears: &mut MessageWriter<crate::units::creature_anim::KitEffectClear>,
) {
    for (entity, s, mut transform) in stuck {
        let anchor = attach_world_pos_offset(s.target, [s.tag], Vec3::ZERO, units, joints);
        let held = anchor
            .filter(|_| now < s.until)
            .zip(units.get(s.target).ok());
        let Some((anchor, (base, ..))) = held else {
            if let Some(t) = s.targeting {
                reap_targeting(t, s.spell_id, kit_fx, kit_clears);
            }
            commands.entity(entity).despawn();
            continue;
        };
        transform.translation = anchor + base.rotation() * s.local;
        transform.rotation = base.rotation() * s.turn;
    }
}

/// End a flight (`0x700700`): stop its loop, reap its targeting kit (`0x6ff410`) and despawn it,
/// its live particles and trail left to run out (`0x703810`).
fn end_flight(
    entity: Entity,
    missile: &Missile,
    commands: &mut Commands,
    sounds: &mut MessageWriter<MissileSound>,
    kit_fx: &mut MessageWriter<SpellKitFx>,
    kit_clears: &mut MessageWriter<crate::units::creature_anim::KitEffectClear>,
) {
    sounds.write(MissileSound::Stop { entity });
    for &point in &missile.targeting_points {
        commands.entity(point).try_despawn();
    }
    if let Some(t) = missile.targeting {
        reap_targeting(t, missile.spell_id, kit_fx, kit_clears);
    }
    commands.entity(entity).despawn();
}

/// Whether an entity kind is a unit, the type a kit play's owner lookup asks for.
fn is_unit_kind(kind: benilla_protocol::EntityKind) -> bool {
    matches!(
        kind,
        benilla_protocol::EntityKind::Player | benilla_protocol::EntityKind::Unit
    )
}

/// Play column 22's kit on the target at the fire, the whole stage-2 kit with the caster as its
/// guid, so its beams run from the caster (`0x702906`, `0x702923`).
fn arm_targeting_kit(
    target: Entity,
    caster: Entity,
    spell_id: u32,
    kit_id: u32,
    fade: u32,
    out: &mut ArrivalOut,
) -> Option<Targeting> {
    let visuals = out.visuals.as_deref()?;
    let kit = visuals.0.kit(kit_id)?;
    // On a unit, a beam spell's flag-0x1 kit waits for the beam to reach it (`0x72af60`).
    let is_unit = out.kinds.get(target).is_ok_and(|n| is_unit_kind(n.kind));
    if let (Some(waits), Some(spells)) = (out.waits.as_mut(), out.spells.as_deref()) {
        if is_unit
            && crate::units::creature_anim::spell_visual::kit_waits_for_beam(
                spells, &visuals.0, spell_id, kit,
            )
        {
            let now = out.time.elapsed_secs();
            waits
                .bypass_change_detection()
                .hold_targeting(target, spell_id, kit_id, None, now);
            // The replay carries no fade time, so the flight's end has nothing to reap (`0x6ff410`).
            return None;
        }
    }
    out.kit
        .play_targeting_kit(target, caster, spell_id, kit, fade, &visuals.0);
    Some(Targeting {
        unit: target,
        fade,
        kit: kit_id,
    })
}

/// Hold column 22's kit at a flight's ground aim, on copy 0 alone (`0x702941`): its point models and
/// its sound there, the area subset of a kit played at a point (`0x74547b`).
fn arm_point_targeting_kit(
    targeting: Targeting,
    spell_id: u32,
    (at, deck): (Vec3, Option<(Entity, Vec3)>),
    commands: &mut Commands,
    out: &mut ArrivalOut,
) -> (Option<Targeting>, Vec<Entity>) {
    let Targeting {
        unit: caster,
        fade,
        kit: kit_id,
    } = targeting;
    let Some(visuals) = out.visuals.as_deref() else {
        return Default::default();
    };
    let Some(kit) = visuals.0.kit(kit_id) else {
        return Default::default();
    };
    // Only a unit caster plays it (`0x7028e3`).
    if !out.kinds.get(caster).is_ok_and(|n| is_unit_kind(n.kind)) {
        return Default::default();
    }
    // The play is the caster's, so a beam spell's flag-0x1 kit waits for the beam to reach it with
    // its point (`0x72af60`).
    if let (Some(waits), Some(spells)) = (out.waits.as_mut(), out.spells.as_deref()) {
        if crate::units::creature_anim::spell_visual::kit_waits_for_beam(
            spells, &visuals.0, spell_id, kit,
        ) {
            let now = out.time.elapsed_secs();
            waits.bypass_change_detection().hold_targeting(
                caster,
                spell_id,
                kit_id,
                Some((at, deck)),
                now,
            );
            return Default::default();
        }
    }
    if let Some(kit_sound) = kit.sound {
        let by_model = crate::units::creature_anim::area_kit_models(&visuals.0, kit)
            .next()
            .is_some();
        out.kit.sounds.write(SpellKitSound::PlayAt {
            pos: at,
            kit_sound,
            by_model,
            caster: Some(caster),
            hold: Some((
                caster,
                spell_id,
                kit_id,
                crate::units::creature_anim::LoopHold::Targeting(fade),
            )),
        });
    }
    // A point on a transport rides it through the caster (`0x702941`).
    let ride = deck.map(|(deck, local)| crate::game_world::transport::DeckRide {
        deck,
        local,
        source: caster,
    });
    let points = crate::units::creature_anim::area_kit_models(&visuals.0, kit)
        .map(|(path, attach, scale, first)| {
            let hold = super::dest_fx::PointHold {
                owner: (caster, spell_id),
                kit_id,
                fade,
                voice: kit.sound.filter(|_| first),
            };
            super::dest_fx::spawn_held_point_fx(commands, path, at, ride, attach, scale, hold)
        })
        .collect();
    (kit.sound.map(|_| targeting), points)
}

/// Launch one queued GO from `launch`, per target and per motion copy (`0x7336b3`); `held`, the
/// held model's place, is where its first missile leaves from (`0x72e011`).
#[allow(clippy::too_many_arguments)] // the spawner's full output set
fn launch_go(
    go: &QueuedGo,
    launch: Vec3,
    mut held: Option<Vec3>,
    now: f32,
    commands: &mut Commands,
    units: &AttachPosQuery,
    joints: &Query<&GlobalTransform>,
    sounds: &mut MessageWriter<MissileSound>,
    out: &mut ArrivalOut,
    play_seq: &mut crate::units::creature_anim::PlaySeq,
) {
    let shape = go.spawn.shape;
    let unit_aim = |target: Entity, miss: Option<u8>| {
        let route = miss.map(|c| disposition::classify(c, go.spawn.reflect_glances));
        let kind = route.map(|(kind, _)| kind);
        let aim = Aim::Unit {
            target,
            // A blocked missile goes for the shield (`0x7022d0`).
            dest_tag: if kind == Some(MissKind::Stuck) {
                Some(disposition::SHIELD_ATTACHMENT)
            } else {
                go.spawn.dest_tag
            },
            offset: shape.impact_offset,
            miss: route.map(|(_, code)| code),
        };
        (aim, kind)
    };
    // A motion row with no function still sets the copies; one that will not compile flies plain.
    let motion = out
        .visuals
        .as_deref()
        .and_then(|v| v.0.missile_motion(shape.motion))
        .map(|m| m.copies());
    let copies = motion.unwrap_or(1);
    // Where a missile with no unit to home on lands on its area at once (`0x7023fe`), and whether
    // it carries the list.
    let mut lands_now: Vec<(Vec3, bool)> = Vec::new();
    let mut first = 0;
    let mut aim_deck = None;
    let aims: Vec<(Aim, Option<MissKind>)> = if !go.spawn.targets.is_empty() {
        go.spawn
            .targets
            .iter()
            .filter_map(|&(target, miss)| {
                // An object that is not a unit is not homed on: it lands at its place.
                if out.kinds.get(target).is_ok_and(|n| !is_unit_kind(n.kind)) {
                    let at = units.get(target).ok()?.0.translation();
                    lands_now.push((at, false));
                    return None;
                }
                Some(unit_aim(target, miss))
            })
            .collect()
    } else if let Some(p) = go.spawn.ground_aim {
        // One ground shot, its offset turned with the caster (`0x7335b2`); a points list's first
        // point takes none (`0x734191`).
        let turn = units
            .get(go.spawn.caster)
            .map_or(Quat::IDENTITY, |(g, ..)| g.rotation());
        let offset = if go.spawn.list.as_ref().is_some_and(|l| !l.points.is_empty()) {
            Vec3::ZERO
        } else {
            turn * shape.impact_offset
        };
        // A transport's point keeps the offset in its frame and follows it (`0x733820`).
        let at = match go.spawn.aim_deck {
            Some((deck, local)) => match joints.get(deck) {
                Ok(g) => {
                    aim_deck = Some((deck, local + offset));
                    deck_place(local + offset, g)
                }
                Err(_) => p + offset,
            },
            None => p + offset,
        };
        vec![(Aim::Ground(at), None)]
    } else if let Some(list) = go.spawn.list.as_ref().filter(|l| l.bounce) {
        // A hopping list starts at its first unit, past any guid naming none (`0x7023db`).
        let start = list
            .units
            .iter()
            .enumerate()
            .find_map(|(i, u)| Some((i, u.result, out.listed_unit(u.guid)?)));
        match start {
            Some((i, result, unit)) => {
                first = i;
                vec![unit_aim(unit, (result != 0).then_some(result))]
            }
            None => {
                // At the first listed object's place; the reference's unset aim is not aped.
                let at = list
                    .units
                    .first()
                    .and_then(|u| out.index.as_deref()?.0.get(&u.guid).copied())
                    .and_then(|e| units.get(e).ok())
                    .map_or(launch, |(g, ..)| g.translation());
                lands_now.push((at, true));
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    for (at, listed) in lands_now {
        for index in 0..copies {
            let landing = AreaLanding {
                caster: go.spawn.caster,
                spell_id: go.spawn.spell_id,
                list: go.spawn.list.as_ref().filter(|_| listed),
                kits: true,
                words: index == 0,
                // At an object's place, on no transport.
                deck: None,
            };
            landing.land(at, out, play_seq);
        }
    }
    let flight_list = go.spawn.list.as_ref().map(|list| {
        Box::new(ListFlight {
            list: list.clone(),
            current: first,
            dest_tag: go.spawn.dest_tag,
            offset: shape.impact_offset,
            reflect_glances: go.spawn.reflect_glances,
        })
    });
    let hug = shape.follow.filter(|f| f.hugs_target()).map(|f| f.height);
    for (aim_at, kind) in aims {
        let Some(aim) = aim_point(aim_at, hug, units, joints) else {
            continue; // target already gone
        };
        // A flight past its target aims once and runs on (`0x6ff6d0`).
        let wide = kind == Some(MissKind::Wide);
        let flight_from = |from: Vec3| {
            // A trajectory lands at the packet's delay (`0x732ff0`), not at distance over speed.
            let arrive_in = match go.spawn.trajectory {
                Some((t, _)) => t.delay - go.queued,
                None => from.distance(aim) / go.spawn.speed.max(f32::EPSILON) - go.queued,
            };
            let speed = if arrive_in > 0.0 {
                from.distance(aim) / arrive_in
            } else {
                go.spawn.speed
            };
            let fixed_aim = wide.then(|| disposition::wide_aim(from, aim, speed, signed_random()));
            let fade_over = wide.then_some(speed * disposition::PAST_TARGET_SECS);
            let past = if wide {
                disposition::PAST_TARGET_SECS
            } else {
                0.0
            };
            (arrive_in + past, speed, fixed_aim, fade_over)
        };
        let marker_flight = flight_from(launch);
        let arrive_in = marker_flight.0;
        // The first missile made takes the held model, its motion copies new ones (`0x702b60`).
        let first_from = held.take();
        let targeting = match aim_at {
            Aim::Unit { target, .. } if shape.targeting_kit != 0 && arrive_in > 0.0 => {
                let fade = fade_stamp(now);
                arm_targeting_kit(
                    target,
                    go.spawn.caster,
                    go.spawn.spell_id,
                    shape.targeting_kit,
                    fade,
                    out,
                )
            }
            _ => None,
        };
        let (mut point_sound, mut targeting_points) = match aim_at {
            Aim::Ground(at) if shape.targeting_kit != 0 && arrive_in > 0.0 => {
                let (caster, spell_id) = (go.spawn.caster, go.spawn.spell_id);
                let at = (at, aim_deck);
                let owner = Targeting {
                    unit: caster,
                    fade: fade_stamp(now),
                    kit: shape.targeting_kit,
                };
                arm_point_targeting_kit(owner, spell_id, at, commands, out)
            }
            _ => Default::default(),
        };
        let reflect_outcome = match aim_at {
            Aim::Unit { target, .. } => go
                .spawn
                .reflects
                .iter()
                .find(|(e, _)| *e == target)
                .map_or(0, |&(_, r)| r),
            Aim::Ground(_) => 0,
        };
        let clip = match aim_at {
            Aim::Unit { target, .. } => victim_clip(target, kind, arrive_in, go.key.is_some(), out),
            Aim::Ground(_) => None,
        };
        for index in 0..copies {
            let (launch, (arrive_in, speed, fixed_aim, fade_over)) =
                match first_from.filter(|_| index == 0) {
                    Some(from) => (from, flight_from(from)),
                    None => (launch, marker_flight),
                };
            let flight = go.spawn.trajectory.map(|(t, rec)| {
                let arc =
                    trajectory::launch(t.pitch, t.speed, launch, aim, rec.as_ref(), arrive_in);
                // A missile whose row collides with units tests its path (`0x700880`).
                let collider = match (arc, rec) {
                    (Some(_), Some(r)) if r.flags & 0x3C != 0 => Collider::Pending {
                        flags: r.flags,
                        radius: r.collision_radius,
                        impact: aim,
                    },
                    _ => Collider::Off,
                };
                Flight {
                    arc,
                    caster: t.caster,
                    cast_id: t.cast_id,
                    remote: None,
                    collider,
                }
            });
            let missile = Missile {
                spell_id: go.spawn.spell_id,
                caster: go.spawn.caster,
                aim: aim_at,
                path: go.key.clone(),
                arrive_in,
                flight_time: arrive_in,
                // An invisible flight has no parts to wait on.
                parts_spawned: go.key.is_none(),
                glow: go.glow,
                flight,
                pos: launch,
                launch,
                impact: aim,
                progress: 0.0,
                h_progress: 0.0,
                base_speed: go.spawn.speed,
                speed_override: None,
                follow: shape.follow,
                face: (shape.follow.is_some() || motion.is_some())
                    .then(|| FaceMotion::new(launch, aim)),
                off_path: false,
                index,
                targeting: targeting.or(point_sound.take()),
                pose: None,
                kind,
                reflect_outcome,
                spent: false,
                fizzle: None,
                fixed_aim,
                fade_over,
                victim_clip: clip,
                speed,
                cast_at: now - go.queued,
                targeting_kit: shape.targeting_kit,
                targeting_points: if index == 0 {
                    std::mem::take(&mut targeting_points)
                } else {
                    Vec::new()
                },
                deck: DeckChase::default(),
                launch_rides_deck: motion.is_some() || shape.follow.is_some(),
                scale: go.spawn.scale,
                list: flight_list.clone(),
                aim_deck: aim_deck.filter(|_| matches!(aim_at, Aim::Ground(_))),
                sound: go.spawn.missile_sound,
            };
            let dir = (aim - launch).normalize_or(-Vec3::Z);
            // A route that flies on from its landing still takes a step (`0x7022d0`).
            let flies_on = matches!(kind, Some(MissKind::Glance | MissKind::Reflect));
            let mut missile = missile;
            if missile.arrive_in <= 0.0 && !flies_on {
                arrival_handoff(&missile, aim, aim, missile_facing(dir), out, play_seq);
                // A listed flight hops on from its first unit in the same step (`0x702a60`).
                missile.impact = aim;
                match hop(&mut missile, now, units, joints, out) {
                    Hop::On => {}
                    Hop::Done => continue,
                    Hop::Stranded => {
                        land_on_area(&missile, aim, out, play_seq);
                        continue;
                    }
                }
            }
            let scale = Vec3::splat(missile.scale);
            let ends = missile.ends();
            let mut entity = commands.spawn((
                missile,
                Transform::from_translation(launch)
                    .with_rotation(missile_facing(dir))
                    .with_scale(scale),
                Visibility::default(),
            ));
            if motion.is_some() {
                entity.insert(MissileMotion {
                    id: shape.motion,
                    index,
                    count: copies,
                    rand: motion::draw_randoms(),
                    fired_at: now,
                    start_distance: launch.distance(aim),
                });
            }
            let entity = entity.id();
            // The flight loop starts at launch and rides each copy, even an invisible one.
            if let Some(kit_sound) = go.spawn.missile_sound {
                sounds.write(MissileSound::Start {
                    entity,
                    kit_sound,
                    pos: launch,
                    ends,
                });
            }
        }
    }
}

/// Mark a new missile whose spell forces its projected batches (the missile's attribute test),
/// before its parts attach.
pub(super) fn mark_forced_missiles(
    mut commands: Commands,
    missiles: Query<(Entity, &Missile), Added<Missile>>,
    spells: Option<Res<crate::windows::action::Spells>>,
) {
    for (entity, missile) in &missiles {
        if super::spell_fx::spell_forces_projection(spells.as_deref(), missile.spell_id) {
            commands
                .entity(entity)
                .insert(benilla_world::model_render::ForcedProjection);
        }
    }
}

/// The casters' held missile models (`SpellVisual` flag `0x20`): a missile made after the hold
/// takes it, and every launch drops it.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct PrecastHolds<'w, 's> {
    held: Query<'w, 's, &'static mut super::spell_fx::FxAttached>,
    emitters: Query<'w, 's, &'static mut benilla_world::particles::ParticleEmitter>,
}

impl PrecastHolds<'_, '_> {
    /// Whether a missile of `caster` made at stamp `seq` takes the held model, which then is
    /// taken (`0x73304d`).
    fn hand(&mut self, caster: Entity, seq: u64) -> bool {
        // Read first: a mutable borrow would mark every caster's effect list changed.
        if !self.held.get(caster).is_ok_and(|a| a.takes_precast(seq)) {
            return false;
        }
        if let Ok(mut a) = self.held.get_mut(caster) {
            a.hand_precast();
        }
        true
    }

    /// Where the taken model is, the place its missile leaves from (`0x72e011`).
    fn handed_place(&self, caster: Entity, joints: &Query<&GlobalTransform>) -> Option<Vec3> {
        let root = self.held.get(caster).ok()?.handed_precast_root()?;
        joints.get(root).ok().map(GlobalTransform::translation)
    }

    /// Drop `caster`'s held model `which` names at once, with no decay.
    fn drop(&mut self, caster: Entity, which: PrecastDrop, commands: &mut Commands) {
        if !self.held.get(caster).is_ok_and(|a| a.holds_precast()) {
            return;
        }
        let Ok(mut a) = self.held.get_mut(caster) else {
            return;
        };
        if let Some(root) = a.release_precast(which) {
            super::spell_fx::end_root(commands, &mut self.emitters, root);
        }
    }
}

/// The router's missile edges, the GOs' spawns and the releases, and the held models they move.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct MissileEdges<'w, 's> {
    spawns: MessageReader<'w, 's, MissileSpawn>,
    releases: MessageReader<'w, 's, MissileRelease>,
    precast: PrecastHolds<'w, 's>,
    /// The effect-list clears, which delete a unit's own missiles first.
    list_clears: MessageReader<'w, 's, crate::units::creature_anim::UnitEffectClear>,
    stuck: Query<'w, 's, (Entity, &'static StuckMissile)>,
}

/// The parts of [`spawn_missiles`] that launch a caster's queue.
struct Launcher<'a, 'w, 's, 'j> {
    now: f32,
    units: &'a AttachPosQuery<'w, 's>,
    joints: &'a Query<'w, 's, &'j GlobalTransform>,
    weapons: &'a HeldWeapons<'w, 's>,
}

impl Launcher<'_, '_, '_, '_> {
    /// Launch `gos` from `release`, the GO that took the held model from its place, then drop the
    /// hold `which` names: the launch's tail (`0x72e1ed`).
    #[allow(clippy::too_many_arguments)] // the spawner's full output set
    fn release(
        &self,
        caster: Entity,
        gos: &[QueuedGo],
        release: Option<Vec3>,
        which: Option<PrecastDrop>,
        precast: &mut PrecastHolds,
        commands: &mut Commands,
        sounds: &mut MessageWriter<MissileSound>,
        out: &mut ArrivalOut,
        play_seq: &mut crate::units::creature_anim::PlaySeq,
    ) {
        let held = precast.handed_place(caster, self.joints);
        for go in gos {
            let Some(launch) = fire_pos(go, release, self.units, self.joints, self.weapons) else {
                continue; // the caster is already gone
            };
            launch_go(
                go,
                launch,
                held.filter(|_| go.takes_hold),
                self.now,
                commands,
                self.units,
                self.joints,
                sounds,
                out,
                play_seq,
            );
        }
        if let Some(which) = which {
            precast.drop(caster, which, commands);
        }
    }
}

/// Takes the router's [`MissileSpawn`]s and [`MissileRelease`]s in wire order and runs the pending
/// queue's wire half (module docs): park, drain on a release, or launch at once.
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
pub(super) fn spawn_missiles(
    mut commands: Commands,
    time: Res<Time>,
    mut edges: MissileEdges,
    mut pending: ResMut<PendingMissiles>,
    fx: Option<ResMut<SpellFx>>,
    displays: Option<Res<ItemDisplays>>,
    asset_server: Res<AssetServer>,
    units: AttachPosQuery,
    joints: Query<&GlobalTransform>,
    weapons: HeldWeapons,
    mut sounds: MessageWriter<MissileSound>,
    mut out: ArrivalOut,
    mut play_seq: ResMut<crate::units::creature_anim::PlaySeq>,
) {
    let Some(mut fx) = fx else { return };
    let now = time.elapsed_secs();
    let launcher = Launcher {
        now,
        units: &units,
        joints: &joints,
        weapons: &weapons,
    };
    // Stamp order; a GO's own release follows its spawn.
    let MissileEdges {
        spawns,
        releases,
        precast,
        list_clears,
        stuck,
    } = &mut edges;
    // A death or disable deletes the unit's queue awaiting release and the missiles lodged in it,
    // whatever their spell (`0x729336`, `0x729350`, `0x735596`).
    for c in list_clears.read() {
        pending.0.remove(&c.entity);
        for (entity, s) in stuck.iter().filter(|(_, s)| s.target == c.entity) {
            if let Some(t) = s.targeting {
                reap_targeting(t, s.spell_id, &mut out.kit.fx, &mut out.kit.kit_clears);
            }
            commands.entity(entity).despawn();
        }
    }
    let mut wire: Vec<(u64, Result<&MissileSpawn, MissileRelease>)> = spawns
        .read()
        .map(|sp| (sp.seq, Ok(sp)))
        .chain(releases.read().map(|r| (r.seq, Err(*r))))
        .collect();
    wire.sort_by_key(|&(seq, _)| seq);
    for (_, edge) in wire {
        let spawn = match edge {
            Ok(spawn) => spawn,
            // A flying missile's, `end_cast_missiles`'.
            Err(MissileRelease {
                kind: ReleaseKind::Retime { .. },
                ..
            }) => continue,
            Err(MissileRelease {
                caster,
                seq,
                kind: ReleaseKind::Fire,
            }) => {
                let gos = pending.0.remove(&caster).unwrap_or_default();
                let release = launch_world_pos(caster, None, &units, &joints);
                launcher.release(
                    caster,
                    &gos,
                    release,
                    Some(PrecastDrop::UpTo(seq)),
                    precast,
                    &mut commands,
                    &mut sounds,
                    &mut out,
                    &mut play_seq,
                );
                continue;
            }
            Err(MissileRelease {
                caster,
                seq,
                kind: ReleaseKind::Clear { cast_count, .. },
            }) => {
                precast.drop(caster, PrecastDrop::Cast(seq, cast_count), &mut commands);
                continue;
            }
        };
        // Resolve the model now, so it loads while the release animation plays.
        let item = spawn.item.and_then(|item| {
            let d = displays.as_deref()?;
            let (key, display_id) = match item {
                MissileItem::Ammo(display_id) => (
                    ensure_ammo_model(&mut fx, d, display_id, &asset_server)?,
                    display_id,
                ),
                MissileItem::Held(model) | MissileItem::Wire(model) => (
                    ensure_item_model(&mut fx, d, model, &asset_server)?,
                    model.display_id,
                ),
            };
            // The item's own glow rides its model (`0x7322de`, `0x4eacb5`).
            Some((key, d.catalog.get(display_id).map_or(0, |r| r.item_visual)))
        });
        // An item that makes no model flies the error cube (`0x7339e1`).
        let (item, glow) = match (spawn.item, item) {
            (Some(_), None) => (Some(ERROR_CUBE.to_string()), 0),
            (_, Some((key, glow))) => (Some(key), glow),
            (None, None) => (None, 0),
        };
        let key = match spawn.path.clone().or(item) {
            Some(path) if !fx.models.contains_key(&path) => {
                fx.models.insert(
                    path.clone(),
                    DisplayModel {
                        handle: ModelHandle::M2(asset_server.load(m2_url(&path))),
                        ..super::empty_shell()
                    },
                );
                Some(path)
            }
            key => key,
        };
        if spawn.item.is_some() && benilla_assets::trace::enabled_for("fx") {
            let model = key.as_ref().and_then(|k| fx.models.get(k));
            benilla_assets::trace::line(
                "fx",
                &format!(
                    "missile item spell={} item={:?} key={key:?} dir={:?} skin={:?} glow={glow}",
                    spawn.spell_id,
                    spawn.item,
                    model.map(|m| &m.dir),
                    model.and_then(|m| m.object_texture.as_ref()),
                ),
            );
        }
        // A missile with a caster takes its held model when it is the first made since the hold.
        let takes_hold = spawn.from.is_none() && precast.hand(spawn.caster, spawn.seq);
        let mut queued = spawn.clone();
        // A held slot's named item takes the caster's seat scale, a taken hold none (`0x73230c`).
        if let (Some(MissileItem::Held(model)), false) = (spawn.item, takes_hold) {
            let row = displays
                .as_deref()
                .and_then(|d| d.catalog.get(model.display_id));
            let named = row.is_some_and(|r| r.model.iter().any(Option::is_some));
            queued.scale = named
                .then(|| item_seat_scale(spawn.caster, model.inventory_type, &units, &joints))
                .flatten()
                .unwrap_or(1.0);
        }
        let go = QueuedGo {
            spawn: queued,
            key,
            queued: 0.0,
            saw_oneshot: false,
            takes_hold,
            glow: if takes_hold { 0 } else { glow },
        };
        if spawn.awaits_release {
            pending.0.entry(spawn.caster).or_default().push(go);
        } else if let Some(from) = spawn.from {
            launch_go(
                &go,
                from,
                None,
                now,
                &mut commands,
                &units,
                &joints,
                &mut sounds,
                &mut out,
                &mut play_seq,
            );
        } else {
            let release = launch_world_pos(spawn.caster, None, &units, &joints);
            launcher.release(
                spawn.caster,
                std::slice::from_ref(&go),
                release,
                // A hold another queued GO took stays for the release that follows (`0x80f5c1`).
                takes_hold.then_some(PrecastDrop::Any),
                precast,
                &mut commands,
                &mut sounds,
                &mut out,
                &mut play_seq,
            );
        }
    }
}

/// A release key's handler latches its caster's release point (`0x715a50`) only while a projectile
/// waits: `$CSL`/`$CSR`/`$CST` test the list head at `0x732df1` and latch where they fired
/// (`0x732e00`); `$BWR` tests it at `0x732e4f` and latches the bow or rifle attachment its torso
/// anim names, else where it fired ([`crate::units::ranged_flex::ranged_release`], `0x732f49`).
/// Nothing launches here; the caster's next display update does ([`release_missiles`]).
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
pub(super) fn latch_release_keys(
    mut anim_events: MessageReader<AnimSoundEvent>,
    pending: Res<PendingMissiles>,
    mut latches: ResMut<ReleaseLatches>,
    units: AttachPosQuery,
    // An attachment asked for in a key's handler stands where the last animate put it (`0x831330`
    // at `0x732e89`, through `0x8313be`).
    joints: benilla_world::rig_anim::KeyPlace,
    torsos: crate::units::ranged_flex::TorsoQuery,
    anim_data: Option<Res<AnimData>>,
    frame: Res<bevy::diagnostic::FrameCount>,
) {
    for ev in anim_events.read() {
        if !RELEASE_IDENTS.contains(&ev.ident) {
            continue;
        }
        if !pending.releasing(ev.entity) {
            continue;
        }
        let ranged = (ev.ident == *b"$BWR")
            .then(|| {
                let bones = units.get(ev.entity).ok().and_then(|(_, b, _)| b);
                crate::units::ranged_flex::ranged_release(
                    ev.entity,
                    &torsos,
                    anim_data.as_deref().map(|d| &d.0),
                    bones,
                )
            })
            .flatten();
        let pos = match ranged {
            Some((attachment, _)) => {
                attach_world_pos_offset(ev.entity, [attachment], Vec3::ZERO, &units, &joints)
            }
            None => ev
                .pos
                .or_else(|| launch_world_pos(ev.entity, Some(ev.ident), &units, &joints)),
        };
        let Some(pos) = pos else {
            continue;
        };
        latches.0.insert(ev.entity, pos);
        if benilla_assets::trace::enabled_for("fx") {
            benilla_assets::trace::line(
                "fx",
                &format!(
                    "missile latch frame={} unit={} key={} queued={} at=[{:.2},{:.2},{:.2}]",
                    frame.0,
                    ev.entity,
                    String::from_utf8_lossy(&ev.ident),
                    pending.releasing(ev.entity),
                    pos.x,
                    pos.y,
                    pos.z
                ),
            );
        }
    }
}

/// The queue's half of a unit's display update (`0x734390`, from the objects pass `0x4d4b30` at
/// `0x4faa74`): a latched release key launches the queue from the latched position (`0x7343f7`),
/// an old queue launches from the fire position (`0x734400`..`0x734428`), as does one no special
/// idle holds (`0x73443a`, `0x73445d`); then every latch clears (`0x734466`). Here the hold is the
/// caster's one-shot as well as its special idle (#1851).
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
pub(super) fn release_missiles(
    mut commands: Commands,
    time: Res<Time>,
    mut latches: ResMut<ReleaseLatches>,
    mut pending: ResMut<PendingMissiles>,
    mut precast: PrecastHolds,
    units: AttachPosQuery,
    joints: Query<&GlobalTransform>,
    weapons: HeldWeapons,
    casters: Query<(&AnimDriver, &AnimPlayer, &benilla_assets::ModelAnimations)>,
    anim_data: Option<Res<AnimData>>,
    anim_clock: Option<Res<AnimClock>>,
    mut sounds: MessageWriter<MissileSound>,
    mut out: ArrivalOut,
    mut play_seq: ResMut<crate::units::creature_anim::PlaySeq>,
    frame: Res<bevy::diagnostic::FrameCount>,
) {
    let now_ms = anim_clock
        .as_deref()
        .map_or_else(|| time.elapsed().as_millis() as i64, |c| c.now_ms);
    let launcher = Launcher {
        now: time.elapsed_secs(),
        units: &units,
        joints: &joints,
        weapons: &weapons,
    };
    let precast = &mut precast;
    // A latched release key launches its caster's whole queue from where the key fired.
    for (caster, release) in latches.0.drain() {
        let Some(gos) = pending.0.remove(&caster) else {
            continue;
        };
        if benilla_assets::trace::enabled_for("fx") {
            benilla_assets::trace::line(
                "fx",
                &format!(
                    "missile launch frame={} unit={caster} latched gos={} at=[{:.2},{:.2},{:.2}]",
                    frame.0,
                    gos.len(),
                    release.x,
                    release.y,
                    release.z
                ),
            );
        }
        launcher.release(
            caster,
            &gos,
            Some(release),
            Some(PrecastDrop::Any),
            precast,
            &mut commands,
            &mut sounds,
            &mut out,
            &mut play_seq,
        );
    }
    // Age every queue, and flush one whose one-shot ended without its keyframe or never started.
    let dt = time.delta_secs();
    let catalog = anim_data.as_deref().map(|d| &d.0);
    let mut flushes: Vec<(Entity, Vec<QueuedGo>)> = Vec::new();
    pending.0.retain(|&caster, gos| {
        if !units.contains(caster) {
            return false; // caster streamed out: its queue dies with it
        }
        let caster_anim = casters.get(caster).ok();
        let live = caster_anim.is_some_and(|(drv, player, anims)| {
            oneshot_is_live(drv, player, anims, catalog, now_ms)
        });
        // A latched special idle of a cast or ranged-attack behavior holds the queue for up to
        // 2000 ms (`0x73442f`, `0x734406`).
        let held = caster_anim
            .and_then(|(drv, ..)| drv.special_idle())
            .is_some_and(|anim| {
                crate::units::creature_anim::select::is_special_idle_anim(anim, catalog)
            });
        let mut flush = false;
        for go in gos.iter_mut() {
            go.queued += dt;
            go.saw_oneshot |= live;
            flush |= (go.saw_oneshot && !live) || (!go.saw_oneshot && go.queued > RELEASE_WAIT_MAX);
        }
        if held && gos.iter().all(|go| go.queued < SPECIAL_IDLE_HOLD_MAX) {
            flush = false;
        }
        if flush {
            // Launched below: the launch's borrows cannot live inside this closure.
            flushes.push((caster, std::mem::take(gos)));
            return false;
        }
        true
    });
    for (caster, gos) in flushes {
        let release = launch_world_pos(caster, None, &units, &joints);
        launcher.release(
            caster,
            &gos,
            release,
            Some(PrecastDrop::Any),
            precast,
            &mut commands,
            &mut sounds,
            &mut out,
            &mut play_seq,
        );
    }
}

/// Spawn a missile's parts and emitters as its children once its M2 has built, so they ride the
/// mover; an unloadable model flies invisible and still impacts on time.
pub(super) fn attach_missile_models(
    mut commands: Commands,
    mut missiles: Query<(Entity, &mut Missile)>,
    fx: Option<ResMut<SpellFx>>,
    asset_server: Res<AssetServer>,
    time: Res<Time>,
    mut wow_materials: ResMut<Assets<benilla_assets::materials::WowModelMaterial>>,
    mut tint_reg: ResMut<super::spell_fx::FxTintAnims>,
    mut uv_reg: ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
    mut anim_table: ResMut<benilla_world::mat_anim_table::MatAnimTable>,
    ibps: Res<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>,
    mut glows: Option<ResMut<super::item_glow::ItemGlows>>,
    mut links: ResMut<super::MapLinks>,
) {
    let Some(mut fx) = fx else {
        return;
    };
    for (entity, mut missile) in &mut missiles {
        if missile.parts_spawned && missile.glow == 0 {
            continue;
        }
        let Some(key) = missile.path.clone() else {
            continue; // unreachable: the spawn sets `parts_spawned`
        };
        ensure_model(&mut fx, &asset_server, &key);
        let Some(dm) = fx.models.get(&key) else {
            continue; // unreachable: just inserted
        };
        let mut materials = FxMaterials {
            store: &mut wow_materials,
            tint: &mut tint_reg,
            uv: &mut uv_reg,
            table: &mut anim_table,
        };
        // `false` means still loading; a later pass attaches mid-flight.
        if !missile.parts_spawned {
            if !attach_effect_visuals(
                &mut commands,
                entity,
                dm,
                time.elapsed_secs(),
                false, // a missile's flat quads are geometry, never ground decals
                // A free world model: its trail stays world-frozen, and trail and pool finish in place.
                EffectHost {
                    missile: true,
                    // A trajectory missile's own model, when its arc solved (`0x701e2e`-`0x701e88`;
                    // `0x700af2` drops the flight's `0x10000` when none does).
                    full_rate: missile.flight.as_ref().is_some_and(|f| f.arc.is_some()),
                    ..Default::default()
                },
                // A missile, not a kit effect: no kit stage and no Birth/Hold/Decay, one sequence.
                None,
                &mut materials,
                &ibps,
                &mut palettes,
                Some(INFLIGHT_ANIM),
            ) {
                continue;
            }
            missile.parts_spawned = true;
            // The model's map entity (`0x701d88`), tail-linked, its room link from the model's
            // origin; it sets itself animating each step (`0x701ed7`), out of view too.
            commands.entity(entity).insert((
                super::map_model(
                    dm,
                    benilla_world::scene_list::ModelReach::SelfSet,
                    Vec3::ZERO,
                    false,
                ),
                links.tail(),
            ));
        }
        let Some(glows) = glows.as_deref_mut() else {
            missile.glow = 0;
            continue;
        };
        let hung = attach_item_glow(
            &mut commands,
            entity,
            dm,
            missile.glow,
            glows,
            &asset_server,
            time.elapsed_secs(),
            &mut materials,
            &ibps,
            &mut palettes,
        );
        if hung {
            missile.glow = 0;
        }
    }
}

/// Hang an item model's glow on its missile (`0x4ea8f0`): one instance per authored slot at that
/// attachment of the model, all at once when every glow model has built; `false` while loading.
#[allow(clippy::too_many_arguments)] // the effect attach's own lanes, passed through
fn attach_item_glow(
    commands: &mut Commands,
    missile: Entity,
    model: &DisplayModel,
    visual: i32,
    glows: &mut super::item_glow::ItemGlows,
    asset_server: &AssetServer,
    now: f32,
    materials: &mut FxMaterials,
    ibps: &Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>,
    palettes: &mut benilla_world::rig_palette::RigPalettes,
) -> bool {
    let Some(paths) = glows.effects(visual).cloned() else {
        return true; // nothing to hang
    };
    super::item_glow::ensure_glow_models(glows, visual, asset_server);
    let ready = paths
        .iter()
        .flatten()
        .all(|p| glows.models.get(p).is_some_and(|dm| dm.parts.is_some()));
    if !ready {
        return false;
    }
    for (slot, path) in paths
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.as_ref().map(|p| (i, p)))
    {
        let Some(dm) = glows.models.get(path) else {
            continue;
        };
        // A model without the slot's attachment hangs nothing there.
        let Some(at) = crate::ui_host::portrait::attachment_point(
            &model.skeleton,
            &model.attachments,
            slot as u16,
        ) else {
            continue;
        };
        let instance = commands
            .spawn((Transform::from_translation(at), Visibility::default()))
            .id();
        commands.entity(missile).add_child(instance);
        attach_effect_visuals(
            commands,
            instance,
            dm,
            now,
            false,
            EffectHost {
                parent: Some(missile),
                slot: Some(slot as u16),
                ..Default::default()
            },
            None,
            materials,
            ibps,
            palettes,
            None, // the glow models author one looping sequence
        );
    }
    true
}

/// The units a trajectory missile may hit, and what decides which (`0x6fcb60`).
#[derive(bevy::ecs::system::SystemParam)]
#[allow(clippy::type_complexity)] // one bundled param, the app's convention for big query sets
pub(super) struct TrajectoryWorld<'w, 's> {
    units: Query<
        'w,
        's,
        (
            Entity,
            &'static GlobalTransform,
            &'static benilla_session::net::NetEntity,
            &'static benilla_session::net::ObjectStore,
            Option<&'static benilla_session::net::UnitSpeeds>,
        ),
    >,
    movers: Query<'w, 's, (), With<benilla_session::net::ActiveMover>>,
    passengers: Query<'w, 's, &'static crate::units::vehicle::Passenger>,
    riders: Query<'w, 's, &'static crate::game_world::transport::TransportRider>,
    index: Res<'w, benilla_session::net::GuidIndex>,
    self_guid: Res<'w, benilla_session::net::SelfGuid>,
    me: Query<
        'w,
        's,
        &'static benilla_session::net::ObjectStore,
        With<benilla_session::net::SelfPlayer>,
    >,
    creatures: Option<Res<'w, super::Creatures>>,
    names: Option<Res<'w, crate::units::names::NameCache>>,
    factions: Option<Res<'w, crate::target::Factions>>,
    reputations: Option<Res<'w, benilla_session::net::Reputations>>,
    group: Option<Res<'w, crate::windows::party::GroupState>>,
    net: Option<Res<'w, benilla_session::net::NetCommands>>,
}

impl TrajectoryWorld<'_, '_> {
    /// The transport `unit` stands on, by its guid (`0x6ffd70`).
    fn deck_of(&self, unit: Entity) -> Option<Entity> {
        let rider = self.riders.get(unit).ok()?;
        self.index.0.get(&rider.transport_guid).copied()
    }

    /// `unit`'s root vehicle, itself when it rides none.
    fn root(&self, unit: Entity) -> Entity {
        let mut at = unit;
        // A seat tree is a few levels deep; the bound stops a malformed loop.
        for _ in 0..8 {
            let Some(up) = self
                .passengers
                .get(at)
                .ok()
                .and_then(|p| self.index.0.get(&p.vehicle).copied())
            else {
                break;
            };
            at = up;
        }
        at
    }

    /// Whether the caster is ours to collide for: a unit we control (`0x71c930`'s `0x400`), or
    /// our pet when nobody charms it (`0x732ff0`).
    fn ours(&self, caster: Entity) -> bool {
        if self.movers.contains(caster) {
            return true;
        }
        let Ok((.., store, _)) = self.units.get(caster) else {
            return false;
        };
        self.self_guid.0.is_some()
            && store.0.unit_summoned_by() == self.self_guid.0
            && store.0.unit_charmed_by().unwrap_or(0) == 0
    }

    /// A unit's hit sphere for a flight along `dir`.
    fn sphere(&self, unit: Entity, dir: Vec2, radius: f32) -> Option<(Vec3, f32)> {
        let (_, tf, net, ..) = self.units.get(unit).ok()?;
        let model = self
            .creatures
            .as_deref()
            .zip(net.display_id)
            .and_then(|(c, d)| c.missile_collision(d));
        // The unit's true scale (`0x6fc02b`), its transform's eased scale.
        let (scale, _, at) = tf.to_scale_rotation_translation();
        let (c, r) = trajectory::hit_sphere(at, scale.x, model, dir);
        Some((c, r + radius))
    }

    /// The units near the path, best first (`0x6fcb60`): the caster's own vehicle and everyone on
    /// it excluded. Whether a unit is hostile is asked of our own body, not the mover.
    fn pick(
        &self,
        caster: Entity,
        path: &trajectory::Path,
        flags: u32,
        radius: f32,
    ) -> Vec<Entity> {
        let exclude = self.root(caster);
        let me = self.me.single().ok();
        let ranked = self
            .units
            .iter()
            .filter(|(_, _, net, ..)| {
                matches!(
                    net.kind,
                    benilla_protocol::EntityKind::Unit | benilla_protocol::EntityKind::Player
                )
            })
            .filter_map(|(e, _, net, store, speeds)| {
                let player = net.kind == benilla_protocol::EntityKind::Player;
                let type_flags = if player {
                    0
                } else {
                    store
                        .0
                        .object_entry()
                        .and_then(|entry| self.names.as_deref()?.creature_record(entry))
                        .map_or(0, |r| r.type_flags)
                };
                let attackable = self.reputations.as_deref().is_some_and(|reps| {
                    crate::target::can_attack(
                        Some(store),
                        self.factions.as_deref(),
                        reps,
                        crate::target::party_of(self.group.as_deref()),
                        me,
                    )
                });
                if !trajectory::collides(flags, player, type_flags, attackable)
                    || self.root(e) == exclude
                {
                    return None;
                }
                let speed = speeds.map_or(0.0, |s| s.0.run.max(s.0.swim).max(s.0.flight));
                let (c, r) = self.sphere(e, path.dir, radius)?;
                Some((e, path.rank(Vec2::new(c.x, c.z), r, speed)?))
            })
            .collect();
        trajectory::pick(ranked)
    }
}

/// A missile that stopped short of its target lands where it stopped: no target, so the area
/// effect on the caster (`0x703410` with none).
fn land_short(
    missile: &Missile,
    at: Vec3,
    out: &mut ArrivalOut,
    play_seq: &mut crate::units::creature_anim::PlaySeq,
) {
    if missile.fizzle.is_some() {
        return;
    }
    out.impacts.write(CastEvent {
        entity: missile.caster,
        spell_id: missile.spell_id,
        kind: CastEventKind::GroundImpact {
            pos: at,
            deck: None,
        },
        cast_count: 0,
        seq: play_seq.next(),
    });
}

/// One flight step (`0x7015d0`): on its deadline or a script's speed, over the ground or an arc.
#[allow(clippy::too_many_arguments)] // a Bevy system's full input set
pub(super) fn move_missiles(
    mut commands: Commands,
    time: Res<Time>,
    mut missiles: Query<(Entity, &mut Missile, &mut Transform)>,
    mut stuck: Query<(Entity, &StuckMissile, &mut Transform), Without<Missile>>,
    units: AttachPosQuery,
    joints: Query<&GlobalTransform>,
    mut out: ArrivalOut,
    mut sounds: MessageWriter<MissileSound>,
    mut play_seq: ResMut<crate::units::creature_anim::PlaySeq>,
    world: TrajectoryWorld,
    ground: benilla_world::surface::TerrainHeight,
) {
    let dt = time.delta_secs();
    let clock = time.elapsed_secs();
    carry_stuck_missiles(
        clock,
        &mut stuck,
        &units,
        &joints,
        &mut commands,
        &mut out.kit.fx,
        &mut out.kit.kit_clears,
    );
    for (entity, mut missile, mut transform) in &mut missiles {
        // Re-place a transport's point each step; once the transport goes, the aim stays (`0x6ff320`).
        if let Some((deck, local)) = missile.aim_deck {
            match joints.get(deck) {
                Ok(g) => missile.aim = Aim::Ground(deck_place(local, g)),
                Err(_) => missile.aim_deck = None,
            }
        }
        let hug = missile.follow.filter(|f| f.hugs_target()).map(|f| f.height);
        let live = match aim_point(missile.aim, hug, &units, &joints) {
            Some(live) => live,
            // A target gone mid-flight leaves the aim where it last was, to land on its area
            // (`0x70164d`).
            None => {
                let last = missile.impact;
                missile.aim = Aim::Ground(last);
                last
            }
        };
        let aim = missile.fixed_aim.unwrap_or(live);
        missile.impact = aim;
        if let (Some((left, state)), Aim::Unit { target, .. }) = (missile.victim_clip, missile.aim)
        {
            missile.victim_clip = if left > dt {
                Some((left - dt, state))
            } else {
                out.defenses.write(DefenseAnim {
                    victim: target,
                    victim_state: state,
                });
                None
            };
        }
        // The flight rides its target's transport, or its point's (`0x6ffd70`).
        let deck = match missile.aim {
            Aim::Unit { target, .. } => world.deck_of(target),
            Aim::Ground(_) => missile.aim_deck.map(|(d, _)| d),
        }
        .and_then(|d| units.get(d).ok());
        if let Some((deck, ..)) = deck {
            let carry = missile.deck.follow(deck.translation(), dt);
            missile.pos += carry;
            if missile.launch_rides_deck {
                missile.launch += carry;
            }
        }
        if let Some(speed) = missile.speed_override.filter(|_| missile.flight.is_none()) {
            missile.arrive_in = missile.pos.distance(aim) / speed;
        }
        missile.ease_retime(dt);
        if missile.arrive_in <= dt {
            debug!(
                "missile: spell {} landed, route {:?}, spent {}, speed {:.1}",
                missile.spell_id, missile.kind, missile.spent, missile.speed
            );
            let next = arrival_handoff(
                &missile,
                aim,
                transform.translation,
                transform.rotation,
                &mut out,
                &mut play_seq,
            );
            // Every landing stops the flight loop, a new flight restarts it (`0x70354c`, `0x702a3f`).
            sounds.write(MissileSound::Stop { entity });
            // A unit landing hops a listed flight on (`0x702a60`); a blocked hop lodges, then
            // leaves the shield still playing Stuck (`0x703105`, `0x7025b0`).
            let on_unit = matches!(missile.aim, Aim::Unit { .. });
            let mut hopped = |m: &mut Missile, out: &mut ArrivalOut| {
                m.impact = aim;
                let next = hop(m, clock, &units, &joints, out);
                if next == Hop::Stranded {
                    land_on_area(m, aim, out, &mut play_seq);
                }
                next
            };
            let mut relaunched = false;
            let flies_on = match next {
                AfterArrival::End => {
                    relaunched = on_unit && hopped(&mut missile, &mut out) == Hop::On;
                    relaunched
                }
                AfterArrival::Glance => {
                    let glancing = glance_off(entity, &mut missile, &mut commands);
                    relaunched = hopped(&mut missile, &mut out) == Hop::On;
                    relaunched || glancing
                }
                AfterArrival::Stick => {
                    let lodged = lodge(&missile, &units);
                    match hopped(&mut missile, &mut out) {
                        Hop::On => {
                            relaunched = true;
                            if let Some((.., key)) = lodged {
                                play_missile_sequence(&mut commands, entity, key, STUCK_ANIM);
                            }
                            true
                        }
                        Hop::Stranded => false,
                        Hop::Done => stick(
                            entity,
                            &missile,
                            &transform,
                            clock,
                            &units,
                            &joints,
                            &mut commands,
                        ),
                    }
                }
                AfterArrival::Reflect => {
                    relaunched = reflect_back(&mut missile, clock, &units, &joints, &mut out);
                    relaunched
                }
            };
            if let Some(kit_sound) = missile.sound.filter(|_| relaunched) {
                sounds.write(MissileSound::Start {
                    entity,
                    kit_sound,
                    pos: missile.pos,
                    ends: missile.ends(),
                });
            }
            if !flies_on {
                end_flight(
                    entity,
                    &missile,
                    &mut commands,
                    &mut sounds,
                    &mut out.kit.fx,
                    &mut out.kit.kit_clears,
                );
            }
            continue;
        }
        let previous = missile.pos;
        let m = &mut *missile;
        let dir = if let Some(arc) = m.flight.as_mut().and_then(|f| f.arc.as_mut()) {
            m.pos = arc.advance(dt);
            m.progress = 1.0 - (m.arrive_in - dt) / m.flight_time;
            m.h_progress = m.progress;
            arc.heading().try_normalize()
        } else {
            let to_target = aim - previous;
            let share = dt / m.arrive_in;
            let distance = to_target.length();
            let dir = to_target.try_normalize();
            m.pos = match m.follow {
                Some(f) => shape::follow_ground(
                    previous,
                    dir.unwrap_or(Vec3::Y),
                    distance * share,
                    &f,
                    m.h_progress,
                    aim,
                    |p| ground.at(p),
                ),
                None => previous + to_target * share,
            };
            (m.progress, m.h_progress) = shape::progress(
                m.launch,
                aim,
                m.pos,
                distance * (1.0 - share),
                (m.progress, m.h_progress),
            );
            dir
        };
        // A scripted model draws off its path, turned and scaled (`0x701230`).
        let (offset, turn, scale) = m.pose.map_or((Vec3::ZERO, Quat::IDENTITY, 1.0), |p| {
            (p.offset, p.turn, p.scale)
        });
        let model = m.pos + offset;
        // A missile on its aim heads straight up (`0x7018ae`).
        let aim_dir = dir.unwrap_or(Vec3::Y);
        let heading = m.face.as_mut().map_or(aim_dir, |f| f.face(model, aim_dir));
        if dir.is_some() || m.pose.is_some() {
            transform.rotation = missile_facing(heading) * turn;
        }
        transform.scale = Vec3::splat(scale * m.scale);
        transform.translation = model;
        m.arrive_in -= dt;
        // A fizzle's fade takes over the fixed flight's (`0x6ffd0d`).
        if let Some(range) = m.fade_over.filter(|_| m.fizzle.is_none()) {
            let distance = m.pos.distance(aim);
            if distance < range {
                let alpha = disposition::fade_alpha(distance, range);
                commands
                    .entity(entity)
                    .insert(benilla_world::model_fade::ModelFade(alpha));
            }
        }
        if m.fade_out(entity, dt, &mut commands) {
            end_flight(
                entity,
                &missile,
                &mut commands,
                &mut sounds,
                &mut out.kit.fx,
                &mut out.kit.kit_clears,
            );
            continue;
        }
        let now = m.pos;
        let (caster, spell) = (m.caster, m.spell_id);
        let Some(flight) = m.flight.as_mut() else {
            continue;
        };
        let short = if flight
            .remote
            .is_some_and(|hit| trajectory::passed(previous, now, hit))
        {
            Some(previous)
        } else {
            collide(flight, caster, spell, previous, now, &world)
        };
        if let Some(at) = short {
            m.pos = at;
            transform.translation = at;
            land_short(&missile, at, &mut out, &mut play_seq);
            end_flight(
                entity,
                &missile,
                &mut commands,
                &mut sounds,
                &mut out.kit.fx,
                &mut out.kit.kit_clears,
            );
        }
    }
}

/// One step of a trajectory missile's unit collision: the point its step from `previous` to `now`
/// first meets a unit, reported to the server (`0x703640`).
fn collide(
    flight: &mut Flight,
    caster: Entity,
    spell: u32,
    previous: Vec3,
    now: Vec3,
    world: &TrajectoryWorld,
) -> Option<Vec3> {
    if let Collider::Pending {
        flags,
        radius,
        impact,
    } = flight.collider
    {
        flight.collider = match flight.arc.filter(|_| world.ours(caster)) {
            Some(arc) => {
                let path = trajectory::Path::new(previous, impact, arc.pitch, arc.speed);
                Collider::Units {
                    units: world.pick(caster, &path, flags, radius),
                    dir: path.dir,
                    radius,
                }
            }
            None => Collider::Off,
        };
    }
    let Collider::Units { units, dir, radius } = &flight.collider else {
        return None;
    };
    let spheres: Vec<(Vec3, f32)> = units
        .iter()
        .filter_map(|&u| world.sphere(u, *dir, *radius))
        .collect();
    let t = trajectory::segment_hit(previous, now, &spheres)?;
    let at = previous.lerp(now, t);
    if let Some(net) = world.net.as_deref() {
        let _ = net.0.send(benilla_session::net::ClientCommand::Vehicle(
            benilla_session::net::VehicleCommand::ProjectileHit {
                caster: flight.caster,
                spell,
                cast_id: flight.cast_id,
                at: benilla_assets::coords::bevy_to_wow(at),
            },
        ));
    }
    Some(at)
}

/// The server-hit and pre-resurrect handlers.
pub(super) fn register(app: &mut App) {
    use crate::net::NetHandlerApp;
    app.net_handler(
        benilla_protocol::SessionEventKind::SetProjectilePosition,
        on_set_projectile_position,
    )
    .net_handler(
        benilla_protocol::SessionEventKind::PreResurrect,
        on_pre_resurrect,
    );
}

/// `SMSG_PRE_RESURRECT` (`0x716d80`): every missile in flight at the unit is freed where it is
/// (`0x703a80`), with no arrival.
fn on_pre_resurrect(
    In(ev): In<benilla_protocol::SessionEvent>,
    index: Res<benilla_session::net::GuidIndex>,
    missiles: Query<(Entity, &Missile)>,
    mut commands: Commands,
    mut sounds: MessageWriter<MissileSound>,
    mut kit_fx: MessageWriter<SpellKitFx>,
    mut kit_clears: MessageWriter<crate::units::creature_anim::KitEffectClear>,
) {
    let benilla_protocol::SessionEvent::PreResurrect { guid } = ev else {
        return;
    };
    let Some(&unit) = index.0.get(&guid) else {
        return;
    };
    for (entity, missile) in &missiles {
        if matches!(missile.aim, Aim::Unit { target, .. } if target == unit) {
            end_flight(
                entity,
                missile,
                &mut commands,
                &mut sounds,
                &mut kit_fx,
                &mut kit_clears,
            );
        }
    }
}

/// `SMSG_SET_PROJECTILE_POSITION` (`0x6ff2c0`): every in-flight trajectory missile of the caster's
/// cast takes the server's hit.
fn on_set_projectile_position(
    In(ev): In<benilla_protocol::SessionEvent>,
    mut missiles: Query<&mut Missile>,
) {
    let benilla_protocol::SessionEvent::SetProjectilePosition {
        caster,
        cast_id,
        position,
    } = ev
    else {
        return;
    };
    let hit = benilla_assets::coords::wow_to_bevy(position);
    for mut missile in &mut missiles {
        if let Some(f) = missile
            .flight
            .as_mut()
            .filter(|f| f.caster == caster && f.cast_id == cast_id)
        {
            f.remote = Some(hit);
        }
    }
}

/// The pending queue, headless; the anim-end flush edge needs a live animation rig and is not
/// covered here.
#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use bevy::asset::AssetPlugin;

    use super::*;
    use crate::units::creature_anim::{ChainProcPlay, PlaySeq};

    /// `Spell.dbc` Speed such that the test target's 24-unit range is a 1.000 s flight.
    const SPEED: f32 = 24.0;

    /// A world point taken into a turned, moved deck's frame places back where it was.
    #[test]
    fn deck_local_inverts_deck_place() {
        let deck = GlobalTransform::from(
            Transform::from_xyz(100.0, 5.0, -30.0).with_rotation(Quat::from_rotation_y(0.7)),
        );
        let world = Vec3::new(104.0, 6.5, -27.0);
        let local = deck_local(world, &deck);
        assert!(deck_place(local, &deck).distance(world) < 1e-4);
        assert!(
            local.distance(world - Vec3::new(100.0, 5.0, -30.0)) > 0.5,
            "the turn is undone"
        );
    }

    /// An item missile's file (`0x732100`): its `InventoryType`'s folder, the left model and skin
    /// else the right, nothing for a head item or a row with no model.
    #[test]
    fn an_item_missile_takes_its_inventory_types_folder() {
        let row = |left: Option<&str>, right: Option<&str>| benilla_formats::ItemDisplay {
            model: [left.map(str::to_string), right.map(str::to_string)],
            model_texture: [Some("SkinL".into()), Some("SkinR".into())],
            ..Default::default()
        };
        let both = row(Some("Left.mdx"), Some("Right.mdx"));
        let right = row(None, Some("Arrow.mdx"));
        let file = |r: &benilla_formats::ItemDisplay, inv: u32| {
            item_model_file(r, inv).map(|(dir, model, skin)| (dir, model, skin.unwrap()))
        };
        let dir = |d: &str| format!("Item\\ObjectComponents\\{d}");
        for (inv, folder) in [
            (3, "Shoulder"),
            (14, "Shield"),
            (24, "Ammo"),
            (27, "Quiver"),
            (13, "Weapon"),
            (15, "Weapon"),
            (25, "Weapon"),
            (0, "Weapon"),
        ] {
            assert_eq!(
                file(&both, inv),
                Some((dir(folder), "Left.mdx".into(), "SkinL".into())),
                "{inv}"
            );
        }
        assert_eq!(
            file(&right, 24),
            Some((dir("Ammo"), "Arrow.mdx".into(), "SkinR".into())),
            "the right side when the left is empty"
        );
        assert_eq!(file(&both, 1), None, "a head item");
        assert_eq!(file(&row(None, None), 13), None, "no model");
    }

    fn app() -> App {
        let mut app = App::new();
        // No TimePlugin: the tests advance `Time` by hand so every queued-duration is exact.
        app.add_plugins((TaskPoolPlugin::default(), AssetPlugin::default()));
        app.init_resource::<Time>();
        app.init_resource::<super::super::spell_fx::SpellFx>();
        app.init_resource::<PendingMissiles>();
        app.init_resource::<ReleaseLatches>();
        app.init_resource::<bevy::diagnostic::FrameCount>();
        app.init_resource::<PlaySeq>();
        app.init_resource::<benilla_world::rig_anim::MovedModels>();
        app.add_message::<MissileSpawn>()
            .add_message::<crate::units::creature_anim::UnitEffectClear>()
            .add_message::<MissileRelease>()
            .add_message::<AnimSoundEvent>()
            .add_message::<MissileSound>()
            .add_message::<CastEvent>()
            .add_message::<DefenseAnim>()
            .add_message::<MissileMiss>()
            .add_message::<SpellKitFx>()
            .add_message::<SpellKitSound>()
            .add_message::<ChainProcPlay>()
            .add_message::<crate::units::creature_anim::EmoteAnim>()
            .add_message::<crate::units::creature_anim::WoundAnim>()
            .add_message::<crate::units::creature_anim::SpellKitShake>()
            .add_message::<crate::units::weapon_trail::TrailArm>()
            .add_message::<crate::units::creature_anim::BaseAnimRecompute>()
            .add_message::<crate::units::creature_anim::AnimKitEffectAdd>()
            .add_message::<crate::units::creature_anim::KitEffectClear>()
            .add_message::<crate::units::creature_anim::SheathRequest>()
            .add_message::<crate::spell::aura_visual::BodyProcPlay>()
            .add_message::<crate::spell::aura_visual::AuraProc>()
            .add_message::<crate::units::entities::dest_fx::GroundBurst>();
        // The world update's queue and display update, then the render's key handlers.
        app.add_systems(
            Update,
            (spawn_missiles, release_missiles, latch_release_keys).chain(),
        );
        app
    }

    fn step(app: &mut App, dt: f32) {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_secs_f32(dt));
        app.update();
    }

    /// A death or disable deletes the unit's own missiles, whatever their spell: its queue awaiting
    /// release and the missiles lodged in it; another unit's stay (`0x729336`, `0x729350`).
    #[test]
    fn a_list_clear_deletes_the_units_queued_and_lodged_missiles() {
        use crate::units::creature_anim::{EffectListClear, UnitEffectClear};
        for mode in [EffectListClear::Death, EffectListClear::Release] {
            let mut app = app();
            let (unit, other) = (caster(&mut app, Vec3::ZERO), caster(&mut app, Vec3::ZERO));
            PendingMissiles::queue_a_shot(&mut app, unit);
            PendingMissiles::queue_a_shot(&mut app, other);
            let lodge = |app: &mut App, target| {
                app.world_mut()
                    .spawn(StuckMissile {
                        target,
                        tag: 0,
                        local: Vec3::ZERO,
                        turn: Quat::IDENTITY,
                        until: 99.0,
                        spell_id: 75,
                        targeting: None,
                    })
                    .id()
            };
            let (in_unit, in_other) = (lodge(&mut app, unit), lodge(&mut app, other));
            app.world_mut()
                .write_message(UnitEffectClear { entity: unit, mode });
            step(&mut app, 0.0);
            let pending = app.world().resource::<PendingMissiles>();
            assert!(!pending.releasing(unit), "{mode:?}: the queue goes");
            assert!(pending.releasing(other), "{mode:?}: another's stays");
            assert!(
                app.world().get_entity(in_unit).is_err(),
                "{mode:?}: lodged goes"
            );
            assert!(app.world().get_entity(in_other).is_ok());
        }
    }

    /// A caster whose `$CSL` marker, on bone 0 of its pose, sits at `hand`.
    fn caster(app: &mut App, hand: Vec3) -> Entity {
        let caster = app
            .world_mut()
            .spawn((
                // The key walk reads the unit's place ahead of the animate.
                Transform::default(),
                GlobalTransform::default(),
                BoneAttach {
                    points: HashMap::new(),
                    markers: HashMap::from([(*b"$CSL", (0u16, Vec3::ZERO))]),
                },
            ))
            .id();
        let pose = benilla_world::testing::test_rig_pose(caster, &[hand]);
        app.world_mut().entity_mut(caster).insert(pose);
        caster
    }

    fn go(caster: Entity, target: Entity, awaits_release: bool) -> MissileSpawn {
        MissileSpawn {
            caster,
            spell_id: 133,
            path: None, // an invisible flight; the queue needs no model
            item: None,
            dest_tag: None,
            speed: SPEED,
            targets: vec![(target, None)],
            reflects: Vec::new(),
            reflect_glances: false,
            scale: 1.0,
            ground_aim: None,
            missile_sound: None,
            awaits_release,
            trajectory: None,
            shape: MissileShape::default(),
            from: None,
            list: None,
            aim_deck: None,
            seq: 1,
        }
    }

    /// The location-fallback flavour of [`go`]: no unit targets, one point on the wire.
    fn ground_go(caster: Entity, at: Vec3) -> MissileSpawn {
        MissileSpawn {
            targets: Vec::new(),
            ground_aim: Some(at),
            ..go(caster, caster, false)
        }
    }

    fn missiles(app: &mut App) -> Vec<(f32, Vec3)> {
        app.world_mut()
            .query::<(&Missile, &Transform)>()
            .iter(app.world())
            .map(|(m, t)| (m.arrive_in, t.translation))
            .collect()
    }

    /// A keyed missile launched at a point off a caster at the origin, drawn in the scene.
    fn drawn_missile(at: Vec3) -> (App, Entity) {
        use super::super::map_model_tests as rig;
        let mut app = app();
        rig::add_scene(&mut app);
        app.add_systems(Update, attach_missile_models.after(release_missiles));
        app.world_mut()
            .resource_mut::<SpellFx>()
            .models
            .insert(ERROR_CUBE.into(), rig::keyed_model(&[*b"$SND"]));
        let unit = app
            .world_mut()
            .spawn((
                benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
                Transform::default(),
            ))
            .id();
        step(&mut app, 0.0);
        let caster = caster(&mut app, Vec3::ZERO);
        let mut spawn = ground_go(caster, at + Vec3::Y * 24.0);
        spawn.path = Some(ERROR_CUBE.into());
        spawn.from = Some(at);
        app.world_mut().write_message(spawn);
        step(&mut app, 0.0);
        step(&mut app, 0.0);
        let missile = app
            .world_mut()
            .query_filtered::<Entity, With<Missile>>()
            .single(app.world())
            .expect("one missile flies");
        assert_eq!(rig::order(&app, unit), 1);
        assert_eq!(
            rig::order(&app, missile),
            2,
            "after the unit made before it"
        );
        (app, missile)
    }

    /// A missile's map entity tail-links as its model stands (`0x701d88`) and sets itself animating
    /// each step (`0x701ed7`), so out of view at any distance it animates undrawn; it sets no event
    /// callback, so its model's keys play nowhere.
    #[test]
    fn a_missile_animates_out_of_view_and_plays_no_key() {
        use super::super::map_model_tests as rig;
        use benilla_assets::coords::wow_to_bevy;
        for (x, kept) in [(40.0, true), (-300.0, false), (2500.0, false)] {
            let (mut app, missile) = drawn_missile(wow_to_bevy([x, 0.0, 0.0]));
            let keys = rig::cross_keys(&mut app, &[missile]);
            assert_eq!(rig::scene_of(&app, missile), (true, kept), "{x}");
            assert_eq!(keys, [], "{x}");
        }
    }

    /// A blocked missile's map entity goes and its model hangs on the victim (`0x6feec1`,
    /// `0x831630` at `0x6fef13`), whose place in the scene it takes.
    #[test]
    fn a_stuck_missile_leaves_the_map_entity_list() {
        use benilla_world::model_fade::ParentModel;
        use benilla_world::scene_list::{MapLinkOrder, MapModel, SceneAnimLinked};
        use bevy::ecs::system::RunSystemOnce;
        let (mut app, entity) =
            drawn_missile(benilla_assets::coords::wow_to_bevy([40.0, 0.0, 0.0]));
        let victim = caster(&mut app, Vec3::ZERO);
        app.world_mut()
            .get_mut::<BoneAttach>(victim)
            .unwrap()
            .points
            .insert(DEST_FALLBACKS[0], (0, Vec3::ZERO));
        app.world_mut()
            .get_mut::<Missile>(entity)
            .expect("in flight")
            .aim = Aim::Unit {
            target: victim,
            dest_tag: None,
            offset: Vec3::ZERO,
            miss: None,
        };
        app.world_mut()
            .run_system_once(
                move |missiles: Query<(&Missile, &Transform)>,
                      units: AttachPosQuery,
                      joints: Query<&GlobalTransform>,
                      mut commands: Commands| {
                    let (missile, at) = missiles.get(entity).unwrap();
                    assert!(stick(
                        entity,
                        missile,
                        at,
                        0.0,
                        &units,
                        &joints,
                        &mut commands
                    ));
                },
            )
            .unwrap();
        let world = app.world();
        assert!(world.get::<MapModel>(entity).is_none());
        assert!(world.get::<MapLinkOrder>(entity).is_none());
        assert!(world.get::<SceneAnimLinked>(entity).is_none());
        assert_eq!(world.get::<ParentModel>(entity).map(|p| p.0), Some(victim));
    }

    /// An item whose display makes no model flies the error cube (`0x7339e1`), the ammo model and
    /// a held item alike.
    #[test]
    fn an_item_with_no_model_flies_the_error_cube() {
        let item = ItemModel {
            display_id: 77,
            inventory_type: 13,
        };
        for item in [MissileItem::Ammo(77), MissileItem::Held(item)] {
            let mut app = app();
            // Loaded already, so the test needs no model asset type.
            app.world_mut()
                .resource_mut::<SpellFx>()
                .models
                .insert(ERROR_CUBE.to_string(), super::super::empty_shell());
            let caster = caster(&mut app, Vec3::ZERO);
            let target = app
                .world_mut()
                .spawn(GlobalTransform::from_xyz(24.0, 0.0, 0.0))
                .id();
            let mut spawn = go(caster, target, false);
            spawn.item = Some(item);
            app.world_mut().write_message(spawn);
            step(&mut app, 0.016);
            let paths: Vec<_> = app
                .world_mut()
                .query::<&Missile>()
                .iter(app.world())
                .map(|m| m.path.clone())
                .collect();
            assert_eq!(paths, vec![Some(ERROR_CUBE.to_string())], "{item:?}");
        }
    }

    /// A flying missile's trail is told to run out when the flight ends (`0x7038bc` -> `0x8241d0`).
    #[test]
    fn a_missiles_trail_outlives_its_flight() {
        const PATH: &str = "Spells\\Trail_Missile.mdx";
        let mut app = app();
        app.init_resource::<Assets<benilla_assets::materials::WowModelMaterial>>()
            .init_resource::<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>()
            .init_resource::<super::super::spell_fx::FxTintAnims>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>()
            .init_resource::<super::super::MapLinks>()
            .add_systems(Update, attach_missile_models.after(release_missiles));
        let mut dm = super::super::empty_shell();
        dm.parts = Some(Vec::new());
        dm.ribbons = vec![benilla_assets::ModelRibbon {
            def: benilla_world::testing::plain_ribbon_def(),
            texture: Some(Handle::default()),
            bone_pivot: [0.0; 3],
            owner_reach: 0.0,
            water_bound: (Vec3::ZERO, 0.0),
        }];
        app.world_mut()
            .resource_mut::<SpellFx>()
            .models
            .insert(PATH.to_string(), dm);
        let caster = caster(&mut app, Vec3::ZERO);
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 0.0, 0.0))
            .id();
        app.world_mut().write_message(MissileSpawn {
            path: Some(PATH.to_string()),
            ..go(caster, target, false)
        });
        for _ in 0..2 {
            step(&mut app, 0.016);
        }
        let mut trails = app
            .world_mut()
            .query_filtered::<&benilla_world::particles::OwnerLoss, With<
                benilla_world::ribbons::RibbonTrail,
            >>();
        let losses: Vec<_> = trails.iter(app.world()).copied().collect();
        assert_eq!(losses, [benilla_world::particles::OwnerLoss::Drain]);
    }

    /// A trajectory missile's own emitters keep their full rate (`0x701e2e`-`0x701e88`); any
    /// other missile's model thins out with distance.
    #[test]
    fn a_trajectory_missiles_emitters_keep_their_full_rate() {
        const PATH: &str = "Spells\\Emitter_Missile.mdx";
        let marks = |trajectory: bool| {
            let mut app = app();
            app.init_resource::<Assets<benilla_assets::materials::WowModelMaterial>>()
                .init_resource::<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>()
                .init_resource::<super::super::spell_fx::FxTintAnims>()
                .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
                .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
                .init_resource::<benilla_world::rig_palette::RigPalettes>()
                .init_resource::<super::super::MapLinks>()
                .add_systems(Update, attach_missile_models.after(release_missiles));
            let mut dm = super::super::empty_shell();
            dm.parts = Some(Vec::new());
            dm.emitters = vec![super::super::spell_fx::plain_effects().0];
            app.world_mut()
                .resource_mut::<SpellFx>()
                .models
                .insert(PATH.to_string(), dm);
            let caster = caster(&mut app, Vec3::ZERO);
            let mut spawn = ground_go(caster, Vec3::new(40.0, 0.0, 0.0));
            spawn.path = Some(PATH.to_string());
            spawn.trajectory = trajectory.then_some((
                crate::units::creature_anim::Trajectory {
                    pitch: 0.6,
                    speed: 0.0,
                    delay: 2.0,
                    caster: 0xF130_0000_0000_0001,
                    cast_id: 7,
                },
                None,
            ));
            app.world_mut().write_message(spawn);
            for _ in 0..2 {
                step(&mut app, 0.016);
            }
            let mut q = app.world_mut().query_filtered::<
                Has<benilla_world::particles::FullEmissionRate>,
                With<benilla_world::particles::ParticleEmitter>,
            >();
            q.iter(app.world()).collect::<Vec<bool>>()
        };
        assert_eq!(marks(true), [true]);
        assert_eq!(marks(false), [false]);
    }

    /// An item missile keeps its display's own glow to hang once its model builds (`0x7322de`);
    /// the error cube has none.
    #[test]
    fn an_item_missile_carries_its_displays_glow() {
        let held = ItemModel {
            display_id: 77,
            inventory_type: 13,
        };
        for (item, glow) in [
            (MissileItem::Held(held), 31),
            (MissileItem::Ammo(77), 31),
            (MissileItem::Ammo(78), 0),
        ] {
            let mut app = app();
            app.insert_resource(ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(HashMap::from([(
                    77,
                    benilla_formats::ItemDisplay {
                        model: [Some("Axe.mdx".into()), None],
                        item_visual: 31,
                        ..Default::default()
                    },
                )])),
            ));
            // Loaded already, so the test needs no model asset type.
            for key in ["item:77:13", "ammo:77", ERROR_CUBE] {
                app.world_mut()
                    .resource_mut::<SpellFx>()
                    .models
                    .insert(key.to_string(), super::super::empty_shell());
            }
            let caster = caster(&mut app, Vec3::ZERO);
            let target = app
                .world_mut()
                .spawn(GlobalTransform::from_xyz(24.0, 0.0, 0.0))
                .id();
            let mut spawn = go(caster, target, false);
            spawn.item = Some(item);
            app.world_mut().write_message(spawn);
            step(&mut app, 0.016);
            let glows: Vec<i32> = app
                .world_mut()
                .query::<&Missile>()
                .iter(app.world())
                .map(|m| m.glow)
                .collect();
            assert_eq!(glows, vec![glow], "{item:?}");
        }
    }

    /// A held item's missile takes the world scale of the caster's seat for its `InventoryType`
    /// (`0x73230c`); the ammo ids and an item with no model fly at 1.
    #[test]
    fn a_held_item_missile_takes_its_seats_scale() {
        let held = |display_id, inventory_type| {
            MissileItem::Held(ItemModel {
                display_id,
                inventory_type,
            })
        };
        let wire = MissileItem::Wire(ItemModel {
            display_id: 77,
            inventory_type: 13,
        });
        for (item, scale) in [
            (held(77, 13), 3.0),
            (held(77, 22), 1.0), // no left-hand attachment
            (held(77, 25), 1.0), // thrown: no seat
            (held(78, 13), 1.0), // no model
            (wire, 1.0),
        ] {
            let mut app = app();
            app.insert_resource(ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(HashMap::from([(
                    77,
                    benilla_formats::ItemDisplay {
                        model: [Some("Axe.mdx".into()), None],
                        ..Default::default()
                    },
                )])),
            ));
            for key in ["item:77:13", "item:77:22", "item:77:25", ERROR_CUBE] {
                app.world_mut()
                    .resource_mut::<SpellFx>()
                    .models
                    .insert(key.to_string(), super::super::empty_shell());
            }
            let caster = caster(&mut app, Vec3::ZERO);
            *app.world_mut().get_mut::<Transform>(caster).unwrap() =
                Transform::from_scale(Vec3::splat(1.5));
            *app.world_mut().get_mut::<GlobalTransform>(caster).unwrap() =
                GlobalTransform::from(Transform::from_scale(Vec3::splat(1.5)));
            let mut world = app.world_mut().entity_mut(caster);
            world
                .get_mut::<BoneAttach>()
                .unwrap()
                .points
                .insert(1, (0, Vec3::ZERO));
            world
                .get_mut::<benilla_world::rig_anim::RigPose>()
                .unwrap()
                .model[0] = bevy::math::Affine3A::from_scale(Vec3::splat(2.0));
            let target = app
                .world_mut()
                .spawn(GlobalTransform::from_xyz(24.0, 0.0, 0.0))
                .id();
            let mut spawn = go(caster, target, false);
            spawn.item = Some(item);
            app.world_mut().write_message(spawn);
            step(&mut app, 0.016);
            let scales: Vec<f32> = app
                .world_mut()
                .query::<&Missile>()
                .iter(app.world())
                .map(|m| m.scale)
                .collect();
            assert_eq!(scales.len(), 1, "{item:?}");
            assert!((scales[0] - scale).abs() < 1e-5, "{item:?}: {}", scales[0]);
        }
    }

    #[test]
    fn release_keyframe_launches_from_the_marker_minus_queued_time() {
        let mut app = app();
        let hand = Vec3::new(0.0, 1.5, 0.0);
        let caster = caster(&mut app, hand);
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 1.5, 0.0))
            .id();
        app.world_mut().write_message(go(caster, target, true));
        step(&mut app, 0.05);
        step(&mut app, 0.05);
        assert!(missiles(&mut app).is_empty(), "parked until the keyframe");
        app.world_mut().write_message(AnimSoundEvent {
            entity: caster,
            ident: *b"$CSL",
            data: 0,
            anim_id: 0,
            pos: None,
            effect: None,
        });
        step(&mut app, 0.05);
        assert!(missiles(&mut app).is_empty(), "the key only latches");
        step(&mut app, 0.05);
        let launched = missiles(&mut app);
        assert_eq!(launched.len(), 1);
        let (arrive_in, at) = launched[0];
        assert_eq!(at, hand, "launched from the fired marker's position");
        // 24 units at speed 24 = 1.0 s, minus the 0.15 s spent queued (the two parked frames and
        // the key's; the display update's latched launch runs before its aging, `0x7343f7`).
        assert!(
            (arrive_in - 0.85).abs() < 1e-3,
            "flight time {arrive_in} ≠ 1.0 − 0.15 queued"
        );
    }

    /// A release key latches where it fired (`0x715a50` at `0x732e00`); the caster's next display
    /// update launches from the latch (`0x7343f7` in `0x734390`), not from its pose by then.
    #[test]
    fn a_release_key_launches_in_the_next_display_update_from_where_it_fired() {
        let mut app = app();
        let caster = caster(&mut app, Vec3::new(0.0, 1.5, 0.0));
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 1.5, 0.0))
            .id();
        app.world_mut().write_message(go(caster, target, true));
        step(&mut app, 0.016);
        let fired = Vec3::new(0.3, 1.7, -0.2);
        app.world_mut().write_message(AnimSoundEvent {
            entity: caster,
            ident: *b"$CSL",
            data: 0,
            anim_id: 0,
            pos: Some(fired),
            effect: None,
        });
        step(&mut app, 0.016);
        assert!(
            missiles(&mut app).is_empty(),
            "nothing launches in the key's frame"
        );
        let moved = benilla_world::testing::test_rig_pose(caster, &[Vec3::new(5.0, 1.5, 0.0)]);
        app.world_mut().entity_mut(caster).insert(moved);
        step(&mut app, 0.016);
        let launched = missiles(&mut app);
        assert_eq!(launched.len(), 1, "the next display update launches");
        assert_eq!(launched[0].1, fired, "from the latched key position");
        assert!(app.world().resource::<ReleaseLatches>().0.is_empty());
    }

    /// No release key latches without a queue: `$CSL` tests the list head at `0x732df1`, `$BWR` at
    /// `0x732e4f` (its `je 0x732f4e` skips the latch), so a queue made after either stays parked.
    #[test]
    fn no_release_key_latches_without_a_queue() {
        let mut app = app();
        let caster = caster(&mut app, Vec3::new(0.0, 1.5, 0.0));
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 1.5, 0.0))
            .id();
        for ident in [*b"$CSL", *b"$BWR"] {
            app.world_mut().write_message(AnimSoundEvent {
                entity: caster,
                ident,
                data: 0,
                anim_id: 46,
                pos: Some(Vec3::new(9.0, 9.0, 9.0)),
                effect: None,
            });
            step(&mut app, 0.016);
            assert!(
                app.world().resource::<ReleaseLatches>().0.is_empty(),
                "{} latched with no queue",
                String::from_utf8_lossy(&ident)
            );
        }
        app.world_mut().write_message(go(caster, target, true));
        step(&mut app, 0.016);
        step(&mut app, 0.016);
        assert!(missiles(&mut app).is_empty(), "the queue waits for its key");
    }

    /// With a queue, `$BWR` latches HandArrow under a bow torso anim (`0x732e89`), Bullet under a
    /// rifle one (`0x732ef3`), and only otherwise where the key fired (`0x732f2f`); the torso
    /// (`0x717260` at `0x732e5e`) decides, not the Stand clip the key here fires from.
    #[test]
    fn a_bow_release_latches_its_hand_arrow_and_a_rifle_release_its_bullet() {
        let (arrow, bullet, marker) = (
            Vec3::new(0.4, 1.6, 0.2),
            Vec3::new(0.7, 1.3, -0.1),
            Vec3::new(9.0, 9.0, 9.0),
        );
        for (anim_id, want) in [(46u16, arrow), (49, bullet), (0, marker)] {
            let mut app = app();
            let caster = app
                .world_mut()
                .spawn((
                    GlobalTransform::default(),
                    BoneAttach {
                        points: HashMap::from([
                            (
                                crate::units::entities::attach_id::HAND_ARROW,
                                (1u16, Vec3::ZERO),
                            ),
                            (
                                crate::units::entities::attach_id::BULLET,
                                (2u16, Vec3::ZERO),
                            ),
                        ]),
                        markers: HashMap::new(),
                    },
                    crate::units::ranged_flex::torso_playing(anim_id),
                ))
                .id();
            let pose = benilla_world::testing::test_rig_pose(caster, &[Vec3::ZERO, arrow, bullet]);
            app.world_mut().entity_mut(caster).insert(pose);
            let target = app
                .world_mut()
                .spawn(GlobalTransform::from_xyz(24.0, 1.5, 0.0))
                .id();
            app.world_mut().write_message(go(caster, target, true));
            step(&mut app, 0.016);
            app.world_mut().write_message(AnimSoundEvent {
                entity: caster,
                ident: *b"$BWR",
                data: 0,
                anim_id: 0,
                pos: Some(marker),
                effect: None,
            });
            step(&mut app, 0.016);
            assert_eq!(
                app.world().resource::<ReleaseLatches>().0.get(&caster),
                Some(&want),
                "anim {anim_id}"
            );
            step(&mut app, 0.016);
            let launched = missiles(&mut app);
            assert_eq!(launched.len(), 1, "anim {anim_id}");
            assert_eq!(launched[0].1, want, "anim {anim_id} leaves from its latch");
        }
    }

    /// The hand arrow a `$BWR` latches stands where the last animate put it (`0x831330` at
    /// `0x732e89` asks at `0x8313be`, which returns at `0x830dd2`), not at the place the
    /// pre-animate set since.
    #[test]
    fn a_walking_bowmans_release_latches_where_the_last_animate_had_the_arrow() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = app();
        benilla_world::rig_anim::plugin(&mut app);
        let arrow = Vec3::new(0.4, 1.6, 0.2);
        let caster = app
            .world_mut()
            .spawn((
                Transform::from_xyz(3.0, 0.0, 0.0),
                benilla_world::rig_anim::SceneMover,
                BoneAttach {
                    points: HashMap::from([(
                        crate::units::entities::attach_id::HAND_ARROW,
                        (1u16, Vec3::ZERO),
                    )]),
                    markers: HashMap::new(),
                },
                crate::units::ranged_flex::torso_playing(46),
            ))
            .id();
        let pose = benilla_world::testing::test_rig_pose(caster, &[Vec3::ZERO, arrow]);
        app.world_mut().entity_mut(caster).insert(pose);
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 1.5, 0.0))
            .id();
        app.world_mut().write_message(go(caster, target, true));
        step(&mut app, 0.016);
        let world = app.world_mut();
        world.get_mut::<Transform>(caster).unwrap().translation.x = 9.0;
        world
            .run_system_once(
                benilla_world::rig_anim::place_movers::<With<benilla_world::rig_anim::SceneMover>>,
            )
            .unwrap();
        let stands = world.get::<GlobalTransform>(caster).unwrap().translation();
        assert_eq!(stands.x, 9.0, "the pre-animate placed it");
        world.write_message(AnimSoundEvent {
            entity: caster,
            ident: *b"$BWR",
            data: 0,
            anim_id: 0,
            pos: None,
            effect: None,
        });
        world.run_system_once(latch_release_keys).unwrap();
        let latched = world.resource::<ReleaseLatches>().0[&caster];
        assert!(
            (latched - (Vec3::X * 3.0 + arrow)).length() < 1e-4,
            "{latched}"
        );
    }

    #[test]
    fn release_past_deadline_impacts_on_the_spot() {
        let mut app = app();
        let caster = caster(&mut app, Vec3::ZERO);
        // 2.4 units at speed 24 = a 0.1 s flight; the queue waits 0.2 s before the keyframe.
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(2.4, 0.0, 0.0))
            .id();
        app.world_mut().write_message(go(caster, target, true));
        step(&mut app, 0.10);
        step(&mut app, 0.10);
        app.world_mut().write_message(AnimSoundEvent {
            entity: caster,
            ident: *b"$CSL",
            data: 0,
            anim_id: 0,
            pos: None,
            effect: None,
        });
        step(&mut app, 0.016);
        step(&mut app, 0.016);
        assert!(missiles(&mut app).is_empty(), "no flight entity");
        let impacts: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<CastEvent>>()
            .drain()
            .filter(|e| matches!(e.kind, CastEventKind::Impact { .. }))
            .collect();
        assert_eq!(impacts.len(), 1, "the impact plays at release");
        assert_eq!(impacts[0].entity, target);
        assert_eq!(impacts[0].spell_id, 133);
    }

    /// The location fallback flies exactly one projectile.
    #[test]
    fn a_targetless_dest_go_flies_one_projectile_at_the_point() {
        let mut app = app();
        let hand = Vec3::new(0.0, 1.5, 0.0);
        let caster = caster(&mut app, hand);
        let at = Vec3::new(24.0, 1.5, 0.0);
        app.world_mut().write_message(ground_go(caster, at));
        step(&mut app, 0.016);
        let launched = missiles(&mut app);
        assert_eq!(launched.len(), 1, "one shot, not one per (absent) target");
        assert_eq!(launched[0].1, hand, "launched from the caster's marker");
        // 24 units at speed 24, no cast-kit anim to wait on (`awaits_release: false`).
        assert!(
            (launched[0].0 - 1.0).abs() < 1e-3,
            "flight {}",
            launched[0].0
        );
        let ground = app
            .world_mut()
            .query::<&Missile>()
            .iter(app.world())
            .filter(|m| matches!(m.aim, Aim::Ground(p) if p == at))
            .count();
        assert_eq!(ground, 1, "aimed at the point, homing to nothing");
    }

    /// The reference reads the location latch only for an empty hit array.
    #[test]
    fn a_dest_go_that_hit_units_flies_at_the_units_not_the_point() {
        let mut app = app();
        let caster = caster(&mut app, Vec3::ZERO);
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 0.0, 0.0))
            .id();
        let mut spawn = go(caster, target, false);
        spawn.ground_aim = Some(Vec3::new(-50.0, 0.0, 0.0));
        app.world_mut().write_message(spawn);
        step(&mut app, 0.016);
        let aims: Vec<bool> = app
            .world_mut()
            .query::<&Missile>()
            .iter(app.world())
            .map(|m| matches!(m.aim, Aim::Unit { .. }))
            .collect();
        assert_eq!(aims, vec![true], "one unit-homing shot, no ground shot");
    }

    /// The reference plays the kit on the caster with `extra` = the landing point.
    #[test]
    fn a_ground_arrival_hands_off_to_the_caster_with_the_landing_point() {
        let mut app = app();
        let caster = caster(&mut app, Vec3::ZERO);
        // 2.4 units at speed 24 = a 0.1 s flight, parked 0.2 s → it arrives at the release.
        let at = Vec3::new(2.4, 0.0, 0.0);
        let mut spawn = ground_go(caster, at);
        spawn.awaits_release = true;
        app.world_mut().write_message(spawn);
        step(&mut app, 0.10);
        step(&mut app, 0.10);
        app.world_mut().write_message(AnimSoundEvent {
            entity: caster,
            ident: *b"$CSL",
            data: 0,
            anim_id: 0,
            pos: None,
            effect: None,
        });
        step(&mut app, 0.016);
        step(&mut app, 0.016);
        assert!(missiles(&mut app).is_empty(), "no flight entity");
        let events: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<CastEvent>>()
            .drain()
            .collect();
        assert_eq!(events.len(), 1, "exactly one arrival edge");
        assert_eq!(events[0].entity, caster, "the kit plays on the caster");
        assert_eq!(
            events[0].kind,
            CastEventKind::GroundImpact {
                pos: at,
                deck: None
            },
            "the ground arm, carrying the landing point"
        );
    }

    /// `0x73442f`: a caster's latched cast anim holds its queue past the wait window, up to 2 s
    /// (`0x734406`); a latched anim of another behavior, an eat, holds nothing.
    #[test]
    fn a_latched_cast_anim_holds_the_queue_up_to_two_seconds() {
        for (latched, held) in [(53, true), (61, false)] {
            let mut app = app();
            let hand = Vec3::new(0.0, 1.5, 0.0);
            let caster = caster(&mut app, hand);
            app.world_mut().entity_mut(caster).insert((
                AnimDriver::latched(latched),
                AnimPlayer::default(),
                benilla_assets::ModelAnimations {
                    clips: Vec::new(),
                    playable_animation_lookup: Vec::new(),
                    animation_lookup: Vec::new(),
                    global_bones: Vec::new(),
                    first_seq: None,
                    pose: Default::default(),
                },
            ));
            let target = app
                .world_mut()
                .spawn(GlobalTransform::from_xyz(24.0, 1.5, 0.0))
                .id();
            app.world_mut().write_message(go(caster, target, true));
            let queued = |app: &App| app.world().resource::<PendingMissiles>().releasing(caster);
            for _ in 0..3 {
                step(&mut app, 0.10); // 0.30 s, past RELEASE_WAIT_MAX
            }
            assert_eq!(
                queued(&app),
                held,
                "anim {latched}: held past the wait window"
            );
            for _ in 0..16 {
                step(&mut app, 0.10); // 1.90 s
            }
            assert_eq!(queued(&app), held, "anim {latched}: held up to 2 s");
            step(&mut app, 0.10);
            step(&mut app, 0.10); // 2.10 s, past SPECIAL_IDLE_HOLD_MAX
            assert!(!queued(&app), "anim {latched}: launched");
        }
    }

    #[test]
    fn never_played_oneshot_flushes_after_the_wait_window() {
        let mut app = app();
        let hand = Vec3::new(0.0, 1.5, 0.0);
        let caster = caster(&mut app, hand);
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 1.5, 0.0))
            .id();
        app.world_mut().write_message(go(caster, target, true));
        step(&mut app, 0.10);
        step(&mut app, 0.10);
        assert!(missiles(&mut app).is_empty(), "still inside the window");
        step(&mut app, 0.10); // cumulative 0.30 > RELEASE_WAIT_MAX
        let launched = missiles(&mut app);
        assert_eq!(launched.len(), 1, "flushed by the backstop");
        assert_eq!(launched[0].1, hand, "through the $CSL cascade");
        assert!(
            (launched[0].0 - 0.70).abs() < 1e-3,
            "0.30 s queued subtracted"
        );
    }

    /// A flying app with the systems a miss's whole route needs.
    fn flying_app() -> App {
        let mut app = app();
        app.init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<benilla_session::net::SelfGuid>()
            .add_systems(Update, move_missiles.after(release_missiles));
        app
    }

    /// Run the flight out, collecting what it wrote.
    fn fly_out(app: &mut App) -> (Vec<CastEvent>, Vec<DefenseAnim>, Vec<(Entity, u8)>) {
        let (mut impacts, mut clips, mut words) = (Vec::new(), Vec::new(), Vec::new());
        for _ in 0..200 {
            step(app, 0.02);
            impacts.extend(
                app.world_mut()
                    .resource_mut::<Messages<CastEvent>>()
                    .drain(),
            );
            clips.extend(
                app.world_mut()
                    .resource_mut::<Messages<DefenseAnim>>()
                    .drain(),
            );
            words.extend(
                app.world_mut()
                    .resource_mut::<Messages<MissileMiss>>()
                    .drain()
                    .map(|w| (w.anchor, w.code)),
            );
        }
        (impacts, clips, words)
    }

    /// Each outcome's word, and the arrival dodge only a resist and a reflect draw (`0x7030d7`).
    /// These flights have no model, so none times a clip before it lands.
    #[test]
    fn a_missed_arrival_words_the_target_and_only_resists_and_reflects_dodge() {
        for (code, word_code, dodges, expect_word) in [
            (3u8, 3u8, false, "Dodge"),
            (5, 5, false, "Block"),
            (1, 1, false, "Miss"),
            (4, 9, false, "Deflect"),
            (7, 7, true, "Immune"),
            (11, 11, true, "Reflect"),
        ] {
            let mut app = flying_app();
            let caster = caster(&mut app, Vec3::ZERO);
            let target = app
                .world_mut()
                .spawn(GlobalTransform::from_xyz(2.4, 0.0, 0.0))
                .id();
            let mut spawn = go(caster, target, false);
            spawn.targets = vec![(target, Some(code))];
            app.world_mut().write_message(spawn);
            let (impacts, clips, words) = fly_out(&mut app);
            assert!(missiles(&mut app).is_empty(), "flight over (code {code})");
            assert!(
                !impacts
                    .iter()
                    .any(|e| e.entity == target && matches!(e.kind, CastEventKind::Impact { .. })),
                "a miss never plays the impact (code {code})"
            );
            assert_eq!(
                clips
                    .iter()
                    .map(|c| (c.victim, c.victim_state))
                    .collect::<Vec<_>>(),
                if dodges {
                    vec![(target, DODGE_STATE)]
                } else {
                    Vec::new()
                },
                "code {code}"
            );
            assert_eq!(words, vec![(target, word_code)], "code {code}");
            assert_eq!(
                crate::units::combat_text::miss_word(word_code).map(|(w, _)| w),
                Some(expect_word),
                "code {code}"
            );
        }
    }

    /// The resist burst is in the list of the unit that resisted, for one pass, at the row's scale
    /// from 1: its flags are `0x20`, without the unit's size (`0x703171`).
    #[test]
    fn a_resist_burst_belongs_to_the_unit_that_resisted() {
        let mut app = flying_app();
        app.insert_resource(SpellVisuals(
            benilla_formats::SpellVisualCatalog::from_tables_with_paths(
                HashMap::new(),
                HashMap::new(),
                HashMap::new(),
            )
            .with_hardcoded(RESIST_EFFECT, 10, "Spells\\Resist.mdx"),
        ));
        let caster = caster(&mut app, Vec3::ZERO);
        let target = app
            .world_mut()
            .spawn(
                GlobalTransform::from_xyz(2.4, 0.0, 0.0)
                    .mul_transform(Transform::from_scale(Vec3::splat(3.0))),
            )
            .id();
        let mut spawn = go(caster, target, false);
        spawn.targets = vec![(target, Some(7))];
        app.world_mut().write_message(spawn);
        let mut bursts = Vec::new();
        for _ in 0..200 {
            step(&mut app, 0.02);
            bursts.extend(
                app.world_mut()
                    .resource_mut::<Messages<crate::units::entities::dest_fx::GroundBurst>>()
                    .drain()
                    .map(|b| (b.owner, b.kit_id, b.looping, b.scale)),
            );
        }
        assert_eq!(bursts, [(Some((target, 0)), 0, false, 1.0)]);
    }

    /// A reflect with no outcome of its own flies back and lands on the caster as a hit.
    #[test]
    fn a_reflect_flies_back_and_hits_the_caster() {
        let mut app = flying_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(2.4, 0.0, 0.0))
            .id();
        let mut spawn = go(caster, target, false);
        spawn.targets = vec![(target, Some(11))];
        app.world_mut().write_message(spawn);
        let (impacts, ..) = fly_out(&mut app);
        assert_eq!(
            impacts
                .iter()
                .filter(|e| e.entity == caster
                    && e.kind
                        == CastEventKind::Impact {
                            on_caster: true,
                            at: None,
                            caster,
                        })
                .count(),
            1
        );
    }

    /// A reflect the caster in turn resists words the caster, then ends.
    #[test]
    fn a_reflected_flight_takes_its_own_outcome_on_the_caster() {
        let mut app = flying_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(2.4, 0.0, 0.0))
            .id();
        let mut spawn = go(caster, target, false);
        spawn.targets = vec![(target, Some(11))];
        spawn.reflects = vec![(target, 2)];
        app.world_mut().write_message(spawn);
        let (impacts, _, words) = fly_out(&mut app);
        assert_eq!(words, vec![(target, 11), (caster, 2)]);
        assert!(!impacts
            .iter()
            .any(|e| matches!(e.kind, CastEventKind::Impact { .. })));
    }

    /// A modelled block plays the victim's shield clip on the way in, and an invisible one does not.
    #[test]
    fn a_modelled_block_times_the_shield_clip_before_it_lands() {
        for (modelled, clips_expected) in [(true, 1), (false, 0)] {
            let mut app = flying_app();
            let caster = caster(&mut app, Vec3::ZERO);
            let target = app
                .world_mut()
                .spawn(GlobalTransform::from_xyz(24.0, 0.0, 0.0))
                .id();
            let mut spawn = go(caster, target, false);
            spawn.targets = vec![(target, Some(5))];
            if modelled {
                let path = "Spells\\Bolt.m2".to_string();
                app.world_mut()
                    .resource_mut::<SpellFx>()
                    .models
                    .insert(path.clone(), super::super::empty_shell());
                spawn.path = Some(path);
            }
            app.world_mut().write_message(spawn);
            let (_, clips, _) = fly_out(&mut app);
            let blocks: Vec<u32> = clips.iter().map(|c| c.victim_state).collect();
            assert_eq!(
                blocks,
                vec![BLOCK_STATE; clips_expected],
                "modelled {modelled}"
            );
        }
    }

    /// A block lands in the shield, rides the victim for 5 s and only then goes.
    #[test]
    fn a_block_sticks_in_the_shield_and_rides_the_victim() {
        let mut app = flying_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let target = app
            .world_mut()
            .spawn((
                GlobalTransform::from_xyz(2.4, 0.0, 0.0),
                BoneAttach {
                    points: HashMap::from([(disposition::SHIELD_ATTACHMENT, (0u16, Vec3::ZERO))]),
                    markers: HashMap::new(),
                },
            ))
            .id();
        let pose = benilla_world::testing::test_rig_pose(target, &[Vec3::new(2.4, 1.0, 0.0)]);
        app.world_mut().entity_mut(target).insert(pose);
        let path = "Spells/Bolt.m2".to_string();
        app.world_mut()
            .resource_mut::<SpellFx>()
            .models
            .insert(path.clone(), super::super::empty_shell());
        let mut spawn = go(caster, target, false);
        spawn.targets = vec![(target, Some(5))];
        spawn.path = Some(path);
        app.world_mut().write_message(spawn);
        step(&mut app, 0.016);
        for mut m in app
            .world_mut()
            .query::<&mut Missile>()
            .iter_mut(app.world_mut())
        {
            m.parts_spawned = true;
        }
        for _ in 0..30 {
            step(&mut app, 0.02);
        }
        assert_eq!(missiles(&mut app).len(), 0, "off the flight list");
        let mut stuck = app.world_mut().query::<&StuckMissile>();
        assert_eq!(stuck.iter(app.world()).count(), 1, "lodged");
        for _ in 0..30 {
            step(&mut app, 0.2);
        }
        assert_eq!(stuck.iter(app.world()).count(), 0, "gone after 5 s");
    }

    /// A ground flight's targeting kit stands at the aim on copy 0 alone, and goes with the flight.
    #[test]
    fn a_ground_flight_holds_its_targeting_kit_at_the_aim() {
        use benilla_formats::{SpellVisualCatalog, VisualKit};
        const KIT: u32 = 8729;
        const EFFECT: u32 = 3807;
        let mut app = flying_app();
        let mut slots = [None; 9];
        slots[2] = Some(EFFECT);
        slots[3] = Some(EFFECT + 1);
        app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables_with_paths(
            HashMap::new(),
            HashMap::from([(
                KIT,
                VisualKit {
                    effect_slots: slots,
                    sound: Some(77),
                    ..Default::default()
                },
            )]),
            HashMap::from([
                (EFFECT, "Spells\\Base.m2".to_string()),
                (EFFECT + 1, "Spells\\Hand.m2".to_string()),
            ]),
        )));
        let caster = caster(&mut app, Vec3::ZERO);
        app.world_mut()
            .entity_mut(caster)
            .insert(benilla_session::net::NetEntity {
                kind: benilla_protocol::EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            });
        let at = Vec3::new(24.0, 0.0, 0.0);
        let mut spawn = ground_go(caster, at);
        spawn.shape.targeting_kit = KIT;
        let spell = spawn.spell_id;
        app.world_mut().write_message(spawn);
        step(&mut app, 0.016);
        let held = |app: &mut App| -> Vec<Vec3> {
            app.world_mut()
                .query_filtered::<&Transform, With<crate::units::entities::dest_fx::GroundFx>>()
                .iter(app.world())
                .map(|t| t.translation)
                .collect()
        };
        assert_eq!(held(&mut app), vec![at], "the base slot alone, at the aim");
        let mut rig = crate::sound::LoopRig::new();
        rig.take(
            app.world_mut()
                .resource_mut::<Messages<SpellKitSound>>()
                .drain(),
        );
        assert_eq!(rig.live(), [(caster, 77, spell)]);
        for _ in 0..200 {
            step(&mut app, 0.02);
            for clear in app
                .world_mut()
                .resource_mut::<Messages<crate::units::creature_anim::KitEffectClear>>()
                .drain()
            {
                rig.end_flight(&clear);
            }
            assert_eq!(rig.live().is_empty(), held(&mut app).is_empty());
        }
        assert!(held(&mut app).is_empty(), "reaped with the flight");
    }

    /// A GO with no cast-kit animation launches at once, with the full flight time.
    #[test]
    fn immediate_go_launches_at_once() {
        let mut app = app();
        let hand = Vec3::new(0.0, 1.5, 0.0);
        let caster = caster(&mut app, hand);
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 1.5, 0.0))
            .id();
        app.world_mut().write_message(go(caster, target, false));
        step(&mut app, 0.016);
        let launched = missiles(&mut app);
        assert_eq!(launched.len(), 1);
        assert_eq!(launched[0].1, hand);
        assert!((launched[0].0 - 1.0).abs() < 1e-3, "full flight time");
    }

    /// A held missile model hands over at the release: the first launch leaves from its place, the
    /// next from the marker, and the model goes (`0x72df00`).
    #[test]
    fn the_release_launches_from_the_held_model_and_drops_it() {
        let mut app = app();
        let hand = Vec3::new(0.0, 1.5, 0.0);
        let caster = caster(&mut app, hand);
        let held_at = Vec3::new(0.4, 2.0, -0.3);
        let root = app
            .world_mut()
            .spawn(GlobalTransform::from_translation(held_at))
            .id();
        app.world_mut().entity_mut(caster).insert(
            super::super::spell_fx::FxAttached::holding_for_tests(133, Some(root)),
        );
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 1.5, 0.0))
            .id();
        app.world_mut().write_message(go(caster, target, true));
        app.world_mut().write_message(go(caster, target, true));
        step(&mut app, 0.05);
        assert!(
            app.world().get_entity(root).is_ok(),
            "held until the release"
        );
        app.world_mut().write_message(AnimSoundEvent {
            entity: caster,
            ident: *b"$CSL",
            data: 0,
            anim_id: 0,
            pos: None,
            effect: None,
        });
        step(&mut app, 0.05);
        step(&mut app, 0.05);
        let mut from: Vec<Vec3> = missiles(&mut app).into_iter().map(|(_, at)| at).collect();
        from.sort_by(|a, b| a.y.total_cmp(&b.y));
        assert_eq!(from, vec![hand, held_at]);
        assert!(app.world().get_entity(root).is_err(), "the model leaves");
        let att = app
            .world()
            .entity(caster)
            .get::<super::super::spell_fx::FxAttached>()
            .unwrap();
        assert!(!att.holds_precast());
    }

    /// A caster holding a model at `held_at`, keyed to cast count 4 at stamp 2, and its target.
    fn holding_caster(app: &mut App, hand: Vec3, held_at: Vec3) -> (Entity, Entity, Entity) {
        let caster = caster(app, hand);
        let root = app
            .world_mut()
            .spawn(GlobalTransform::from_translation(held_at))
            .id();
        app.world_mut().entity_mut(caster).insert(
            super::super::spell_fx::FxAttached::holding_for_tests(133, Some(root))
                .keyed_for_tests(4, 2),
        );
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 1.5, 0.0))
            .id();
        (caster, root, target)
    }

    fn holds(app: &App, caster: Entity) -> bool {
        app.world()
            .get::<super::super::spell_fx::FxAttached>(caster)
            .is_some_and(|a| a.holds_precast())
    }

    fn release(caster: Entity, seq: u64, kind: ReleaseKind) -> MissileRelease {
        MissileRelease { caster, seq, kind }
    }

    /// Only the first missile made takes the held model: a GO's second target leaves from the
    /// marker (`0x73304d`, `0x72e011`).
    #[test]
    fn only_the_first_target_of_a_go_leaves_from_the_held_model() {
        let mut app = app();
        let hand = Vec3::new(0.0, 1.5, 0.0);
        let held_at = Vec3::new(0.4, 2.0, -0.3);
        let (caster, root, target) = holding_caster(&mut app, hand, held_at);
        let other = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(0.0, 1.5, 24.0))
            .id();
        app.world_mut().write_message(MissileSpawn {
            targets: vec![(target, None), (other, None)],
            seq: 3,
            ..go(caster, target, false)
        });
        step(&mut app, 0.05);
        let mut from: Vec<Vec3> = missiles(&mut app).into_iter().map(|(_, at)| at).collect();
        from.sort_by(|a, b| a.y.total_cmp(&b.y));
        assert_eq!(from, vec![hand, held_at]);
        assert!(app.world().get_entity(root).is_err());
        assert!(!holds(&app, caster));
    }

    /// A release launches the queue at once from the held model and the marker and drops the
    /// hold; one stamped before the hold leaves it (`0x72e240`).
    #[test]
    fn a_release_launches_the_queue_and_drops_the_hold() {
        let mut app = app();
        let hand = Vec3::new(0.0, 1.5, 0.0);
        let held_at = Vec3::new(0.4, 2.0, -0.3);
        let (caster, root, target) = holding_caster(&mut app, hand, held_at);
        app.world_mut()
            .write_message(release(caster, 1, ReleaseKind::Fire));
        step(&mut app, 0.05);
        assert!(holds(&app, caster), "a release from before the hold");
        app.world_mut().write_message(MissileSpawn {
            seq: 3,
            ..go(caster, target, true)
        });
        app.world_mut()
            .write_message(release(caster, 4, ReleaseKind::Fire));
        step(&mut app, 0.05);
        let from: Vec<Vec3> = missiles(&mut app).into_iter().map(|(_, at)| at).collect();
        assert_eq!(from, vec![held_at], "launched before its keyframe");
        assert!(app.world().get_entity(root).is_err());
        assert!(!holds(&app, caster));
        assert!(!app.world().resource::<PendingMissiles>().releasing(caster));
    }

    /// A release with no queue still drops the hold (`0x72e1ed`).
    #[test]
    fn a_release_with_no_missile_drops_the_hold() {
        let mut app = app();
        let (caster, root, _) = holding_caster(&mut app, Vec3::Y, Vec3::X);
        app.world_mut()
            .write_message(release(caster, 3, ReleaseKind::Fire));
        step(&mut app, 0.05);
        assert!(missiles(&mut app).is_empty());
        assert!(app.world().get_entity(root).is_err());
        assert!(!holds(&app, caster));
    }

    /// A GO launched at once leaves a hold a queued GO took: the release after it launches that GO
    /// from the held model (`0x80f5c1`, `0x72e011`).
    #[test]
    fn an_instant_go_leaves_a_hold_a_queued_go_took() {
        let mut app = app();
        let hand = Vec3::new(0.0, 1.5, 0.0);
        let held_at = Vec3::new(0.4, 2.0, -0.3);
        let (caster, root, target) = holding_caster(&mut app, hand, held_at);
        app.world_mut().write_message(MissileSpawn {
            seq: 3,
            ..go(caster, target, true)
        });
        step(&mut app, 0.05);
        app.world_mut().write_message(MissileSpawn {
            seq: 4,
            ..go(caster, target, false)
        });
        step(&mut app, 0.05);
        let from: Vec<Vec3> = missiles(&mut app).into_iter().map(|(_, at)| at).collect();
        assert_eq!(from, vec![hand], "the instant GO leaves from the marker");
        assert!(holds(&app, caster), "kept for the queued GO");
        app.world_mut()
            .write_message(release(caster, 5, ReleaseKind::Fire));
        step(&mut app, 0.05);
        let mut from: Vec<Vec3> = missiles(&mut app).into_iter().map(|(_, at)| at).collect();
        from.sort_by(|a, b| a.y.total_cmp(&b.y));
        assert_eq!(from, vec![hand, held_at]);
        assert!(app.world().get_entity(root).is_err());
        assert!(!holds(&app, caster));
    }

    /// The end-cast clear drops only its own cast's hold and launches nothing (`0x71bff0`).
    #[test]
    fn the_end_cast_clear_drops_only_its_cast_s_hold() {
        let mut app = app();
        let (caster, root, target) = holding_caster(&mut app, Vec3::Y, Vec3::X);
        app.world_mut().write_message(MissileSpawn {
            seq: 3,
            ..go(caster, target, true)
        });
        app.world_mut().write_message(release(
            caster,
            4,
            ReleaseKind::Clear {
                cast_count: 5,
                spell_id: 75,
            },
        ));
        step(&mut app, 0.05);
        assert!(holds(&app, caster), "another cast's count");
        app.world_mut().write_message(release(
            caster,
            5,
            ReleaseKind::Clear {
                cast_count: 4,
                spell_id: 75,
            },
        ));
        step(&mut app, 0.05);
        assert!(app.world().get_entity(root).is_err());
        assert!(!holds(&app, caster));
        assert!(missiles(&mut app).is_empty(), "a clear launches nothing");
        assert!(app.world().resource::<PendingMissiles>().releasing(caster));
    }

    /// A trajectory shot lands at the packet's delay on an arc above the straight line, and a
    /// server hit lands it where it starts to fly away from that point.
    #[test]
    fn a_trajectory_shot_arcs_and_lands_at_a_server_hit() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = app();
        app.init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<benilla_session::net::SelfGuid>()
            .add_systems(Update, move_missiles.after(release_missiles));
        let caster = caster(&mut app, Vec3::ZERO);
        let at = Vec3::new(40.0, 0.0, 0.0);
        let trajectory = crate::units::creature_anim::Trajectory {
            pitch: 0.6,
            speed: 0.0,
            delay: 2.0,
            caster: 0xF130_0000_0000_0001,
            cast_id: 7,
        };
        let mut spawn = ground_go(caster, at);
        spawn.trajectory = Some((trajectory, None));
        app.world_mut().write_message(spawn);
        step(&mut app, 0.0);
        assert_eq!(
            missiles(&mut app)[0].0,
            2.0,
            "the packet's delay, not distance / speed"
        );
        step(&mut app, 0.5);
        let (_, mid) = missiles(&mut app)[0];
        assert!(mid.y > 1.0, "above the straight line: {mid}");
        // The server's hit, a little ahead of the shot.
        let hit = mid + Vec3::new(1.0, 0.0, 0.0);
        app.world_mut()
            .run_system_once_with(
                on_set_projectile_position,
                benilla_protocol::SessionEvent::SetProjectilePosition {
                    caster: trajectory.caster,
                    cast_id: trajectory.cast_id,
                    position: benilla_assets::coords::bevy_to_wow(hit),
                },
            )
            .unwrap();
        let mut landed = None;
        for _ in 0..20 {
            step(&mut app, 0.05);
            landed = app
                .world_mut()
                .resource_mut::<Messages<CastEvent>>()
                .drain()
                .find_map(|e| match e.kind {
                    CastEventKind::GroundImpact { pos, .. } => Some(pos),
                    _ => None,
                });
            if landed.is_some() {
                break;
            }
        }
        let landed = landed.expect("landed short");
        assert!(landed.distance(hit) < 2.0, "{landed} near {hit}");
        assert!(missiles(&mut app).is_empty());
    }

    /// A flying trajectory shot, launched at a ground point 40 yd off with a 2 s delay, its
    /// cast count 7.
    fn trajectory_shot() -> (App, Entity) {
        let mut app = app();
        app.init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<benilla_session::net::SelfGuid>()
            .add_systems(
                Update,
                (
                    end_cast_missiles.after(spawn_missiles),
                    move_missiles.after(release_missiles),
                )
                    .chain(),
            );
        let caster = caster(&mut app, Vec3::ZERO);
        let mut spawn = ground_go(caster, Vec3::new(40.0, 0.0, 0.0));
        spawn.trajectory = Some((
            crate::units::creature_anim::Trajectory {
                pitch: 0.6,
                speed: 0.0,
                delay: 2.0,
                caster: 0xF130_0000_0000_0001,
                cast_id: 7,
            },
            None,
        ));
        app.world_mut().write_message(spawn);
        step(&mut app, 0.0);
        step(&mut app, 0.5);
        (app, caster)
    }

    /// Step `dt` at a time until no missile flies: the seconds it took and the ground impacts.
    fn flight_end(app: &mut App, dt: f32) -> (f32, usize) {
        let (mut t, mut impacts) = (0.0, 0);
        loop {
            step(app, dt);
            t += dt;
            impacts += app
                .world_mut()
                .resource_mut::<Messages<CastEvent>>()
                .drain()
                .filter(|e| matches!(e.kind, CastEventKind::GroundImpact { .. }))
                .count();
            if missiles(app).is_empty() {
                return (t, impacts);
            }
            assert!(t < 10.0, "never ended");
        }
    }

    /// A failed cast fades its flying missile out over half a second with no impact, and a second
    /// failure keeps that deadline; another count's, spell's or caster's leaves it (`0x6ff250`).
    #[test]
    fn a_failed_cast_fizzles_its_flying_missile() {
        let fail = |cast_count, spell_id| ReleaseKind::Clear {
            cast_count,
            spell_id,
        };
        let (mut app, shooter) = trajectory_shot();
        let other = caster(&mut app, Vec3::ZERO);
        for (who, kind) in [
            (shooter, fail(6, 133)),
            (shooter, fail(7, 134)),
            (other, fail(7, 133)),
        ] {
            app.world_mut().write_message(release(who, 2, kind));
        }
        let (took, impacts) = flight_end(&mut app, 0.0625);
        assert_eq!((took, impacts), (1.5, 1), "another's failure leaves it");

        let (mut app, shooter) = trajectory_shot();
        app.world_mut()
            .write_message(release(shooter, 2, fail(7, 133)));
        step(&mut app, 0.25);
        let alpha = app
            .world_mut()
            .query_filtered::<&benilla_world::model_fade::ModelFade, With<Missile>>()
            .single(app.world())
            .unwrap()
            .0;
        assert_eq!(alpha, 0.5);
        app.world_mut()
            .write_message(release(shooter, 3, fail(7, 133)));
        assert_eq!(flight_end(&mut app, 0.125), (0.25, 0));
    }

    /// A fizzling missile that reaches its aim before the fade ends lands with no area kit
    /// (`0x700e81`).
    #[test]
    fn a_fizzling_missile_lands_without_its_area_kit() {
        let (mut app, shooter) = trajectory_shot();
        flight_end_at(&mut app, 1.25);
        app.world_mut().write_message(release(
            shooter,
            2,
            ReleaseKind::Clear {
                cast_count: 7,
                spell_id: 133,
            },
        ));
        assert_eq!(
            flight_end(&mut app, 0.125),
            (0.25, 0),
            "before the fade ends"
        );
    }

    /// Fly `secs` more, the missile still in flight after.
    fn flight_end_at(app: &mut App, secs: f32) {
        step(app, secs);
        assert!(!missiles(app).is_empty());
    }

    /// A GO read in the frame of the local launch re-times that missile too.
    #[test]
    fn a_go_in_the_launch_s_frame_re_times_the_missile() {
        let (mut app, shooter) = trajectory_shot();
        flight_end(&mut app, 0.125);
        let mut spawn = ground_go(shooter, Vec3::new(40.0, 0.0, 0.0));
        spawn.trajectory = Some((
            crate::units::creature_anim::Trajectory {
                pitch: 0.6,
                speed: 0.0,
                delay: 2.0,
                caster: 0xF130_0000_0000_0001,
                cast_id: 8,
            },
            None,
        ));
        app.world_mut().write_message(spawn);
        app.world_mut().write_message(release(
            shooter,
            2,
            ReleaseKind::Retime {
                cast_id: 8,
                delay: 3.0,
            },
        ));
        step(&mut app, 0.0);
        assert_eq!(flight_end(&mut app, 0.125), (3.0, 1));
    }

    /// The GO's new delay re-times the flying missile without moving it (`0x6ff210`): 1.5 s were
    /// left, a 2.5 s delay lands it 2.5 s on, and another count's GO leaves it. The count alone
    /// names it, whoever cast it (`0x6ff226`).
    #[test]
    fn the_go_of_a_flying_cast_re_times_its_missile() {
        for (cast_id, own, lands_in) in [(7, true, 2.5), (7, false, 2.5), (8, true, 1.5)] {
            let (mut app, shooter) = trajectory_shot();
            let other = caster(&mut app, Vec3::ZERO);
            let at = missiles(&mut app)[0].1;
            app.world_mut().write_message(release(
                if own { shooter } else { other },
                2,
                ReleaseKind::Retime {
                    cast_id,
                    delay: 2.5,
                },
            ));
            step(&mut app, 0.0);
            assert_eq!(missiles(&mut app)[0].1, at, "no jump");
            assert_eq!(
                flight_end(&mut app, 0.125),
                (lands_in, 1),
                "count {cast_id}, own {own}"
            );
        }
    }

    /// Column 16 moves the launch to its attachment plus the cast offset (`0x72e1b6`); a model
    /// without that attachment keeps the release point.
    #[test]
    fn a_column_16_source_launches_from_its_attachment_plus_the_cast_offset() {
        let mut app = app();
        let hand = Vec3::new(0.0, 1.5, 0.0);
        let caster = caster(&mut app, hand);
        app.world_mut()
            .get_mut::<BoneAttach>(caster)
            .unwrap()
            .points
            .insert(0x16, (0, Vec3::new(0.2, 0.0, 0.0)));
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 1.5, 0.0))
            .id();
        for (tag, expect) in [
            (0x16, hand + Vec3::new(0.2, 0.5, 0.0)),
            (0x25, hand), // no such attachment: the `$CSL` point
        ] {
            let mut spawn = go(caster, target, false);
            spawn.shape.source = Some(MissileSource {
                tag: Some(benilla_formats::EffectAttach::Point(tag)),
                offset: Vec3::new(0.0, 0.5, 0.0),
            });
            app.world_mut().write_message(spawn);
            step(&mut app, 0.016);
            let launched = missiles(&mut app);
            assert_eq!(launched.len(), 1);
            assert!(
                launched[0].1.distance(expect) < 1e-5,
                "tag {tag:#x}: {} vs {expect}",
                launched[0].1
            );
            let all: Vec<Entity> = app
                .world_mut()
                .query_filtered::<Entity, With<Missile>>()
                .iter(app.world())
                .collect();
            for e in all {
                app.world_mut().despawn(e);
            }
        }
    }

    /// The impact offset rides the destination attachment's frame (`0x6ff6d0`).
    #[test]
    fn the_aim_takes_the_impact_offset_at_the_attachment() {
        let mut app = app();
        let caster = caster(&mut app, Vec3::ZERO);
        let chest = Vec3::new(24.0, 1.0, 0.0);
        let target = app
            .world_mut()
            .spawn((
                GlobalTransform::default(),
                BoneAttach {
                    points: HashMap::from([(0x22, (0u16, Vec3::ZERO))]),
                    markers: HashMap::new(),
                },
            ))
            .id();
        let pose = benilla_world::testing::test_rig_pose(target, &[chest]);
        app.world_mut().entity_mut(target).insert(pose);
        let mut spawn = go(caster, target, false);
        spawn.dest_tag = Some(0x22);
        spawn.shape.impact_offset = Vec3::new(0.0, 2.0, 0.0);
        app.world_mut().write_message(spawn);
        step(&mut app, 0.016);
        let impact = app
            .world_mut()
            .query::<&Missile>()
            .single(app.world())
            .unwrap()
            .impact;
        assert!(impact.distance(chest + Vec3::Y * 2.0) < 1e-5, "{impact}");
    }

    /// A motion row's count flies that many copies, each scripted with its own index, and the
    /// targeting kit rides the target from launch until the flight ends (`0x702986`, `0x6ff410`).
    #[test]
    fn a_motion_row_flies_its_copies_and_the_targeting_kit_rides_the_target() {
        use benilla_formats::{MissileMotionRec, SpellVisualCatalog, VisualKit};
        const KIT: u32 = 8729;
        const EFFECT: u32 = 3807;
        let mut app = app();
        app.init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<benilla_session::net::SelfGuid>()
            .add_systems(Update, move_missiles.after(release_missiles));
        let mut slots = [None; 9];
        slots[2] = Some(EFFECT);
        app.insert_resource(SpellVisuals(
            SpellVisualCatalog::from_tables_with_paths(
                HashMap::new(),
                HashMap::from([(
                    KIT,
                    VisualKit {
                        effect_slots: slots,
                        sound: Some(77),
                        ..Default::default()
                    },
                )]),
                HashMap::from([(EFFECT, "Spells\\Mark.mdx".to_string())]),
            )
            .with_missile_motion(
                19,
                MissileMotionRec {
                    name: "Spiral Vortex".into(),
                    script: String::new(),
                    flags: 0,
                    missile_count: 3,
                },
            ),
        ));
        app.insert_resource(crate::windows::action::Spells::empty_for_tests());
        let caster = caster(&mut app, Vec3::ZERO);
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 0.0, 0.0))
            .id();
        let mut spawn = go(caster, target, false);
        spawn.shape.motion = 19;
        spawn.shape.targeting_kit = KIT;
        app.world_mut().write_message(spawn);
        step(&mut app, 0.016);
        let mut copies: Vec<(u32, u32)> = app
            .world_mut()
            .query::<&MissileMotion>()
            .iter(app.world())
            .map(|m| (m.index, m.count))
            .collect();
        copies.sort_unstable();
        assert_eq!(copies, vec![(0, 3), (1, 3), (2, 3)]);
        let fx: Vec<SpellKitFx> = app
            .world_mut()
            .resource_mut::<Messages<SpellKitFx>>()
            .drain()
            .collect();
        match &fx[..] {
            [SpellKitFx::Begin {
                entity,
                persistent: true,
                effects,
                ..
            }] => {
                assert_eq!(*entity, target);
                assert_eq!(effects.len(), 1);
            }
            other => panic!("one hold on the target, got {}", other.len()),
        }
        let mut reaped = false;
        let mut impacts = 0;
        for _ in 0..80 {
            step(&mut app, 0.05);
            reaped |= app
                .world_mut()
                .resource_mut::<Messages<SpellKitFx>>()
                .drain()
                .any(|f| matches!(f, SpellKitFx::Reap { entity, .. } if entity == target));
            impacts += app
                .world_mut()
                .resource_mut::<Messages<CastEvent>>()
                .drain()
                .filter(|e| {
                    e.entity == target
                        && matches!(
                            e.kind,
                            CastEventKind::Impact {
                                on_caster: false,
                                at: None,
                                ..
                            }
                        )
                })
                .count();
        }
        assert!(reaped, "the flight's end reaps the targeting kit");
        assert_eq!(impacts, 3, "every copy lands");
        assert!(missiles(&mut app).is_empty());
    }

    /// The targeting kit plays whole at stage 2 naming the caster, so its beam runs from the caster
    /// to the target, its anim is a recompute and its body and node procs run (`0x702906`,
    /// `0x702923`); the flight's end clears its models by spell and fade stamp, which its beam
    /// does not carry (`0x6ff410`, `0x744cc8`).
    #[test]
    fn the_targeting_kit_plays_whole_from_the_caster_and_its_models_end_with_the_flight() {
        use benilla_formats::{char_proc_type, CharProc, SpellVisualCatalog, VisualKit};
        const KIT: u32 = 8730;
        const EFFECT: u32 = 3807;
        let mut app = app();
        app.init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<benilla_session::net::SelfGuid>()
            .add_systems(Update, move_missiles.after(release_missiles));
        let mut slots = [None; 9];
        slots[2] = Some(EFFECT);
        app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables_with_paths(
            HashMap::new(),
            HashMap::from([(
                KIT,
                VisualKit {
                    id: KIT,
                    effect_slots: slots,
                    anim_id: Some(14),
                    char_proc_slots: [
                        Some(CharProc {
                            ty: char_proc_type::CHAIN_CHANNEL,
                            params: [9.0, 0.0, 1.0, 0.0],
                        }),
                        Some(CharProc {
                            ty: char_proc_type::ANIM_RATE,
                            params: [0.0; 4],
                        }),
                        Some(CharProc {
                            ty: 13, // the flash
                            params: [255.0, 0.0, 0.5, 0.0],
                        }),
                        None,
                    ],
                    ..Default::default()
                },
            )]),
            HashMap::from([(EFFECT, "Spells\\Mark.mdx".to_string())]),
        )));
        app.insert_resource(crate::windows::action::Spells::empty_for_tests());
        let caster = caster(&mut app, Vec3::ZERO);
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 0.0, 0.0))
            .id();
        let mut spawn = go(caster, target, false);
        spawn.shape.targeting_kit = KIT;
        let spell_id = spawn.spell_id;
        app.world_mut().write_message(spawn);
        step(&mut app, 0.016);
        let plays: Vec<ChainProcPlay> = app
            .world_mut()
            .resource_mut::<Messages<ChainProcPlay>>()
            .drain()
            .collect();
        let [play] = plays[..] else {
            panic!("one beam play, got {}", plays.len());
        };
        assert_eq!(
            (play.entity, play.from, play.kit_id, play.proc.effect_id),
            (target, Some(caster), KIT, 9)
        );
        let world = app.world_mut();
        let recomputes: Vec<_> = world
            .resource_mut::<Messages<crate::units::creature_anim::BaseAnimRecompute>>()
            .drain()
            .map(|r| (r.entity, r.anim_id))
            .collect();
        assert_eq!(
            recomputes,
            vec![(target, 14)],
            "stage 2 compares, never plays"
        );
        assert!(world
            .resource_mut::<Messages<crate::units::creature_anim::EmoteAnim>>()
            .drain()
            .next()
            .is_none());
        let flashes: Vec<_> = world
            .resource_mut::<Messages<crate::spell::aura_visual::BodyProcPlay>>()
            .drain()
            .map(|b| (b.entity, b.proc.ty))
            .collect();
        assert_eq!(flashes, vec![(target, 13)]);
        let nodes: Vec<_> = world
            .resource_mut::<Messages<crate::spell::aura_visual::AuraProc>>()
            .drain()
            .collect();
        let [crate::spell::aura_visual::AuraProc::Begin {
            entity,
            kit_id,
            ref nodes,
            ..
        }] = nodes[..]
        else {
            panic!("one node edge, got {nodes:?}");
        };
        assert_eq!((entity, kit_id, nodes.len()), (target, KIT, 1));
        let fx: Vec<SpellKitFx> = world
            .resource_mut::<Messages<SpellKitFx>>()
            .drain()
            .collect();
        let [SpellKitFx::Begin {
            entity,
            class: FxClass::Targeting(stamp),
            persistent: true,
            ..
        }] = fx[..]
        else {
            panic!("one stamped hold, got {}", fx.len());
        };
        assert_eq!(entity, target);
        let mut reaps = Vec::new();
        let mut clears = Vec::new();
        for _ in 0..40 {
            step(&mut app, 0.05);
            reaps.extend(
                app.world_mut()
                    .resource_mut::<Messages<SpellKitFx>>()
                    .drain()
                    .filter_map(|f| match f {
                        SpellKitFx::Reap {
                            entity,
                            spell_id,
                            class,
                        } => Some((entity, spell_id, class)),
                        SpellKitFx::Begin { .. } | SpellKitFx::Hold { .. } => None,
                    }),
            );
            clears.extend(
                app.world_mut()
                    .resource_mut::<Messages<crate::units::creature_anim::KitEffectClear>>()
                    .drain(),
            );
        }
        assert_eq!(
            reaps,
            vec![(target, spell_id, FxClass::Targeting(stamp))],
            "the stamped models alone; no beam clear exists for the flight"
        );
        assert_eq!(
            clears,
            vec![crate::units::creature_anim::KitEffectClear {
                entity: target,
                kit_id: KIT,
                spell_id: Some(spell_id),
                fade: Some(stamp),
            }],
            "the flight's end clears the targeting kit's anim effect by spell and fade stamp"
        );
    }

    /// On a beam spell, a flag-0x1 targeting kit on a unit target waits for the beam to reach the
    /// target (`0x72af60`), and the flight keeps nothing to reap: the replay is not its (`0x6ff410`).
    #[test]
    fn a_beam_spells_flag_1_targeting_kit_waits_for_the_beam() {
        use benilla_formats::{
            char_proc_type, kit_flag, CharProc, SpellCatalog, SpellDisplay, SpellVisualCatalog,
            VisualKit, VisualStages,
        };
        const KIT: u32 = 8729;
        const CAST_KIT: u32 = 900;
        const VISUAL: u32 = 6;
        let mut app = app();
        app.init_resource::<crate::units::creature_anim::BeamKitWaits>();
        app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
            HashMap::from([(
                VISUAL,
                VisualStages {
                    cast: CAST_KIT,
                    ..Default::default()
                },
            )]),
            HashMap::from([
                (
                    CAST_KIT,
                    VisualKit {
                        id: CAST_KIT,
                        char_proc_slots: [
                            Some(CharProc {
                                ty: char_proc_type::CHAIN_CAST,
                                params: [1.0, 0.0, 0.0, 0.0],
                            }),
                            None,
                            None,
                            None,
                        ],
                        ..Default::default()
                    },
                ),
                (
                    KIT,
                    VisualKit {
                        id: KIT,
                        sound: Some(77),
                        flags: kit_flag::BEAM_WAIT,
                        ..Default::default()
                    },
                ),
            ]),
        )));
        let spawn0 = go(Entity::PLACEHOLDER, Entity::PLACEHOLDER, false);
        app.insert_resource(crate::windows::action::Spells {
            catalog: SpellCatalog::from_displays(HashMap::from([(
                spawn0.spell_id,
                SpellDisplay {
                    visual: VISUAL,
                    ..Default::default()
                },
            )])),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        let caster = caster(&mut app, Vec3::ZERO);
        let target = app
            .world_mut()
            .spawn((
                GlobalTransform::from_xyz(24.0, 0.0, 0.0),
                benilla_session::net::NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: None,
                    scale: 1.0,
                },
            ))
            .id();
        let mut spawn = go(caster, target, false);
        spawn.shape.targeting_kit = KIT;
        app.world_mut().write_message(spawn);
        step(&mut app, 0.016);
        let rang = |app: &mut App| {
            app.world_mut()
                .resource_mut::<Messages<SpellKitSound>>()
                .drain()
                .any(|s| matches!(s, SpellKitSound::Play { entity, .. } if entity == target))
        };
        assert!(!rang(&mut app), "the targeting kit waits");
        let waits = app
            .world()
            .resource::<crate::units::creature_anim::BeamKitWaits>();
        assert!(!waits.is_empty(), "held on the target");
        let mut flights = app.world_mut().query::<&Missile>();
        assert!(
            flights.iter(app.world()).all(|m| m.targeting.is_none()),
            "no reap"
        );
    }

    /// On a beam spell, a ground flight's flag-0x1 targeting kit waits on the caster with its aim
    /// (`0x702941`, `0x72af60`): nothing plants at launch and the flight's end leaves the wait.
    #[test]
    fn a_beam_spells_ground_targeting_kit_waits_on_the_caster_with_its_point() {
        use benilla_formats::{
            char_proc_type, kit_flag, CharProc, SpellCatalog, SpellDisplay, SpellVisualCatalog,
            VisualKit, VisualStages,
        };
        const KIT: u32 = 8729;
        const CAST_KIT: u32 = 900;
        const VISUAL: u32 = 6;
        const EFFECT: u32 = 3807;
        let mut app = flying_app();
        app.init_resource::<crate::units::creature_anim::BeamKitWaits>();
        let mut slots = [None; 9];
        slots[2] = Some(EFFECT);
        app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables_with_paths(
            HashMap::from([(
                VISUAL,
                VisualStages {
                    cast: CAST_KIT,
                    ..Default::default()
                },
            )]),
            HashMap::from([
                (
                    CAST_KIT,
                    VisualKit {
                        id: CAST_KIT,
                        char_proc_slots: [
                            Some(CharProc {
                                ty: char_proc_type::CHAIN_CAST,
                                params: [1.0, 0.0, 0.0, 0.0],
                            }),
                            None,
                            None,
                            None,
                        ],
                        ..Default::default()
                    },
                ),
                (
                    KIT,
                    VisualKit {
                        id: KIT,
                        effect_slots: slots,
                        flags: kit_flag::BEAM_WAIT,
                        ..Default::default()
                    },
                ),
            ]),
            HashMap::from([(EFFECT, "Spells\\Base.m2".to_string())]),
        )));
        let caster = caster(&mut app, Vec3::ZERO);
        app.world_mut()
            .entity_mut(caster)
            .insert(benilla_session::net::NetEntity {
                kind: benilla_protocol::EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            });
        let at = Vec3::new(24.0, 0.0, 0.0);
        let mut spawn = ground_go(caster, at);
        spawn.shape.targeting_kit = KIT;
        app.insert_resource(crate::windows::action::Spells {
            catalog: SpellCatalog::from_displays(HashMap::from([(
                spawn.spell_id,
                SpellDisplay {
                    visual: VISUAL,
                    ..Default::default()
                },
            )])),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        let spell_id = spawn.spell_id;
        app.world_mut().write_message(spawn);
        step(&mut app, 0.016);
        let planted = |app: &mut App| {
            app.world_mut()
                .query_filtered::<(), With<crate::units::entities::dest_fx::GroundFx>>()
                .iter(app.world())
                .count()
        };
        assert_eq!(planted(&mut app), 0, "nothing plants at the launch");
        fly_out(&mut app);
        assert!(missiles(&mut app).is_empty(), "the flight is over");
        // The beam reaching the caster now still finds the play with its point.
        let mut waits = app
            .world_mut()
            .resource_mut::<crate::units::creature_anim::BeamKitWaits>();
        assert!(!waits.is_empty(), "held on the caster past the flight");
        waits.reach(
            caster,
            spell_id,
            crate::units::creature_anim::spell_visual::NO_BEAM_KEY,
        );
        assert_eq!(
            waits.reached_targeting_points(),
            vec![(caster, KIT, at)],
            "its point kept"
        );
    }

    /// A ground-following flight with no terrain streamed flies its line and lands on time.
    #[test]
    fn a_ground_following_flight_with_no_terrain_lands_on_time() {
        let mut app = app();
        app.init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<benilla_session::net::SelfGuid>()
            .add_systems(Update, move_missiles.after(release_missiles));
        let caster = caster(&mut app, Vec3::ZERO);
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 0.0, 0.0))
            .id();
        let mut spawn = go(caster, target, false);
        spawn.shape.follow = Some(FollowGround {
            height: 0.1,
            rate: 0.3,
            start: 0.75,
            flags: 1,
        });
        app.world_mut().write_message(spawn);
        let mut landed_at = None;
        for i in 0..40 {
            step(&mut app, 0.05);
            if app
                .world_mut()
                .resource_mut::<Messages<CastEvent>>()
                .drain()
                .any(|e| matches!(e.kind, CastEventKind::Impact { .. }))
            {
                landed_at = Some(i);
                break;
            }
        }
        // A 1.0 s flight in 0.05 s steps.
        assert!(
            landed_at.is_some_and(|i| (18..=21).contains(&i)),
            "{landed_at:?}"
        );
    }

    /// A script's offset, scale and speed reach the drawn model and the flight (`0x700550`).
    #[test]
    fn a_scripted_model_draws_off_its_flight_and_retimes_it() {
        use benilla_formats::{MissileMotionRec, SpellVisualCatalog};
        let mut app = app();
        app.init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<benilla_session::net::SelfGuid>()
            .init_non_send_resource::<MotionScripts>()
            .add_systems(
                Update,
                (run_missile_motion, move_missiles)
                    .chain()
                    .after(release_missiles),
            );
        app.insert_resource(SpellVisuals(
            SpellVisualCatalog::from_tables(HashMap::new(), HashMap::new()).with_missile_motion(
                7,
                MissileMotionRec {
                    name: "Up".into(),
                    script: "transUp = 2
scale = 0.5
speedAbs = 48"
                        .into(),
                    flags: 0,
                    missile_count: 1,
                },
            ),
        ));
        let caster = caster(&mut app, Vec3::ZERO);
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(24.0, 0.0, 0.0))
            .id();
        let mut spawn = go(caster, target, false);
        spawn.shape.motion = 7;
        app.world_mut().write_message(spawn);
        step(&mut app, 0.05);
        let (pos, model, scale) = {
            let world = app.world_mut();
            let mut q = world.query::<(&Missile, &Transform)>();
            let (m, t) = q.single(world).unwrap();
            (m.pos, t.translation, t.scale.x)
        };
        assert!(
            (model - (pos + Vec3::Y * 2.0)).length() < 1e-4,
            "{model} vs {pos}"
        );
        assert_eq!(scale, 0.5);
        let mut frames = 1;
        let mut at = None;
        while at.is_none() && frames < 40 {
            step(&mut app, 0.05);
            frames += 1;
            at = app
                .world_mut()
                .resource_mut::<Messages<CastEvent>>()
                .drain()
                .find_map(|e| match e.kind {
                    CastEventKind::Impact { at, .. } => Some(at),
                    _ => None,
                });
        }
        assert!((9..=12).contains(&frames), "24 yd at 48: {frames} frames");
        assert!(
            at.flatten().is_some(),
            "off its path, the kit plays at the model"
        );
    }

    /// A flying app whose spell 133 has a visual row, the area landing's gate (`0x703591`).
    fn area_app() -> App {
        use benilla_formats::{SpellCatalog, SpellDisplay, SpellVisualCatalog, VisualStages};
        let mut app = flying_app();
        app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
            HashMap::from([(77, VisualStages::default())]),
            HashMap::new(),
        )));
        app.insert_resource(crate::windows::action::Spells {
            catalog: SpellCatalog::from_displays(HashMap::from([(
                133,
                SpellDisplay {
                    visual: 77,
                    ..Default::default()
                },
            )])),
            ..crate::windows::action::Spells::empty_for_tests()
        });
        app
    }

    /// A placed object of `kind` at `at`, indexed under `guid`.
    fn listed(app: &mut App, guid: u64, at: Vec3, kind: benilla_protocol::EntityKind) -> Entity {
        let e = app
            .world_mut()
            .spawn((
                GlobalTransform::from_translation(at),
                benilla_session::net::NetEntity {
                    kind,
                    display_id: None,
                    scale: 1.0,
                },
            ))
            .id();
        app.world_mut()
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(guid, e);
        e
    }

    fn list(units: &[(u64, u8)], results: bool, bounce: bool) -> TargetList {
        TargetList {
            units: units
                .iter()
                .map(|&(guid, result)| ListedUnit {
                    guid,
                    result,
                    reflect: 0,
                })
                .collect(),
            results,
            bounce,
            points: Vec::new(),
        }
    }

    fn located(caster: Entity, at: Vec3, list: TargetList) -> MissileSpawn {
        MissileSpawn {
            list: Some(list),
            ..ground_go(caster, at)
        }
    }

    /// An area landing plays the area kit on the caster, then each listed unit's kits; a guid
    /// naming no unit, or an object that is not one, is passed over (`0x700e20`, `0x700fb1`).
    #[test]
    fn an_area_landing_plays_each_listed_unit_after_the_area_kit() {
        use benilla_protocol::EntityKind;
        let mut app = area_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let at = Vec3::new(2.4, 0.0, 0.0);
        let a = listed(&mut app, 1, at, EntityKind::Unit);
        listed(&mut app, 3, at, EntityKind::GameObject);
        let b = listed(&mut app, 4, at, EntityKind::Player);
        let units = list(&[(1, 0), (2, 0), (3, 0), (4, 0)], false, false);
        app.world_mut().write_message(located(caster, at, units));
        let (impacts, _, words) = fly_out(&mut app);
        let kinds: Vec<(Entity, CastEventKind)> =
            impacts.iter().map(|e| (e.entity, e.kind)).collect();
        assert_eq!(
            kinds,
            vec![
                (
                    caster,
                    CastEventKind::GroundImpact {
                        pos: at,
                        deck: None
                    }
                ),
                (a, CastEventKind::AreaImpact { caster }),
                (b, CastEventKind::AreaImpact { caster }),
            ]
        );
        assert!(words.is_empty());
    }

    /// A list that came with outcomes words its misses and plays no unit kit (`0x700fc3`); a spell
    /// with no visual row plays none of the list (`0x703591`).
    #[test]
    fn an_area_landing_with_outcomes_words_only_its_misses() {
        use benilla_protocol::EntityKind;
        let mut app = area_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let at = Vec3::new(2.4, 0.0, 0.0);
        listed(&mut app, 1, at, EntityKind::Unit);
        let b = listed(&mut app, 2, at, EntityKind::Unit);
        let units = list(&[(1, 0), (2, 3)], true, false);
        app.world_mut()
            .write_message(located(caster, at, units.clone()));
        let (impacts, _, words) = fly_out(&mut app);
        assert_eq!(impacts.len(), 1, "the area kit alone");
        assert_eq!(words, vec![(b, 3)]);

        app.world_mut()
            .resource_mut::<crate::windows::action::Spells>()
            .catalog = benilla_formats::SpellCatalog::from_displays(HashMap::new());
        app.world_mut().write_message(located(caster, at, units));
        let (_, _, words) = fly_out(&mut app);
        assert!(words.is_empty(), "no visual row, no list");
    }

    /// Of a motion row's copies only the first words a miss (`0x700ff1`); each lands its kit.
    #[test]
    fn only_the_first_copy_words_an_area_landing_s_miss() {
        use benilla_formats::MissileMotionRec;
        use benilla_protocol::EntityKind;
        let mut app = area_app();
        let visuals = app
            .world_mut()
            .remove_resource::<SpellVisuals>()
            .expect("area app visuals");
        app.insert_resource(SpellVisuals(visuals.0.with_missile_motion(
            19,
            MissileMotionRec {
                name: "Spread".into(),
                script: String::new(),
                flags: 0,
                missile_count: 3,
            },
        )));
        let caster = caster(&mut app, Vec3::ZERO);
        let at = Vec3::new(2.4, 0.0, 0.0);
        let b = listed(&mut app, 2, at, EntityKind::Unit);
        let mut spawn = located(caster, at, list(&[(2, 7)], true, false));
        spawn.shape.motion = 19;
        app.world_mut().write_message(spawn);
        let (impacts, _, words) = fly_out(&mut app);
        assert_eq!(impacts.len(), 3, "each copy plays the area kit");
        assert_eq!(words, vec![(b, 7)], "the word once");
    }

    /// With its caster gone the area kit plays through our own player (`0x700ed9`).
    #[test]
    fn an_area_landing_with_no_caster_plays_on_our_player() {
        let mut app = area_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let me = app
            .world_mut()
            .spawn((GlobalTransform::default(), benilla_session::net::SelfPlayer))
            .id();
        let at = Vec3::new(2.4, 0.0, 0.0);
        app.world_mut().write_message(ground_go(caster, at));
        step(&mut app, 0.02);
        app.world_mut().despawn(caster);
        let (impacts, ..) = fly_out(&mut app);
        let hosts: Vec<Entity> = impacts.iter().map(|e| e.entity).collect();
        assert_eq!(hosts, vec![me]);
    }

    /// A unit target gone mid-flight leaves the flight on its last aim, to land on its area there
    /// (`0x70164d`).
    #[test]
    fn a_target_gone_mid_flight_lands_on_its_area_at_the_last_aim() {
        let mut app = area_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let at = Vec3::new(2.4, 0.0, 0.0);
        let target = app
            .world_mut()
            .spawn(GlobalTransform::from_translation(at))
            .id();
        app.world_mut().write_message(go(caster, target, false));
        step(&mut app, 0.02);
        app.world_mut().despawn(target);
        let (impacts, ..) = fly_out(&mut app);
        let kinds: Vec<(Entity, CastEventKind)> =
            impacts.iter().map(|e| (e.entity, e.kind)).collect();
        assert_eq!(
            kinds,
            vec![(
                caster,
                CastEventKind::GroundImpact {
                    pos: at,
                    deck: None
                }
            )]
        );
    }

    /// A missile at an object that is not a unit is not homed: it lands on its area at the object
    /// at once (`0x7023fe`).
    #[test]
    fn a_missile_at_an_object_lands_on_its_area_at_once() {
        let mut app = area_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let at = Vec3::new(24.0, 0.0, 0.0);
        let chest = listed(&mut app, 9, at, benilla_protocol::EntityKind::GameObject);
        app.world_mut().write_message(go(caster, chest, false));
        step(&mut app, 0.016);
        assert!(missiles(&mut app).is_empty(), "nothing flies");
        let kinds: Vec<(Entity, CastEventKind)> = app
            .world_mut()
            .resource_mut::<Messages<CastEvent>>()
            .drain()
            .map(|e| (e.entity, e.kind))
            .collect();
        assert_eq!(
            kinds,
            vec![(
                caster,
                CastEventKind::GroundImpact {
                    pos: at,
                    deck: None
                }
            )]
        );
    }

    fn hopping(caster: Entity, units: &[(u64, u8)]) -> MissileSpawn {
        MissileSpawn {
            targets: Vec::new(),
            list: Some(list(units, true, true)),
            ..go(caster, caster, false)
        }
    }

    /// A hopping list flies on from each unit to the next in order, passing over a guid naming
    /// none, each landing taking its own outcome: one missile all along (`0x702a60`).
    #[test]
    fn a_hopping_list_flies_from_unit_to_unit() {
        use benilla_protocol::EntityKind;
        let mut app = area_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let a = listed(&mut app, 1, Vec3::new(2.4, 0.0, 0.0), EntityKind::Unit);
        let b = listed(&mut app, 2, Vec3::new(2.4, 0.0, 2.4), EntityKind::Unit);
        let c = listed(&mut app, 3, Vec3::new(0.0, 0.0, 2.4), EntityKind::Unit);
        app.world_mut()
            .write_message(hopping(caster, &[(1, 0), (8, 0), (2, 3), (3, 0)]));
        step(&mut app, 0.016);
        assert_eq!(missiles(&mut app).len(), 1, "one missile for the list");
        let (impacts, _, words) = fly_out(&mut app);
        let hit: Vec<Entity> = impacts
            .iter()
            .filter(|e| matches!(e.kind, CastEventKind::Impact { .. }))
            .map(|e| e.entity)
            .collect();
        assert_eq!(hit, vec![a, c]);
        assert_eq!(words, vec![(b, 3)]);
        assert!(missiles(&mut app).is_empty(), "done after the last unit");
    }

    /// A hop onto guids that all name no unit lands on the area at once, at the last landing
    /// (`0x7023db`, `0x7023fe`).
    #[test]
    fn a_hop_with_no_unit_left_lands_on_the_area() {
        use benilla_protocol::EntityKind;
        let mut app = area_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let at = Vec3::new(2.4, 0.0, 0.0);
        let a = listed(&mut app, 1, at, EntityKind::Unit);
        app.world_mut()
            .write_message(hopping(caster, &[(1, 0), (8, 0)]));
        let (impacts, ..) = fly_out(&mut app);
        let kinds: Vec<(Entity, CastEventKind)> =
            impacts.iter().map(|e| (e.entity, e.kind)).collect();
        assert_eq!(kinds.len(), 2);
        assert_eq!(kinds[0].0, a);
        assert_eq!(
            kinds[1],
            (
                caster,
                CastEventKind::GroundImpact {
                    pos: at,
                    deck: None
                }
            )
        );
    }

    /// A blocked landing lodges in the shield, and a unit left takes it straight out again on the
    /// hop, still playing Stuck, its flight loop restarted; the last unit keeps it (`0x702fc0`,
    /// `0x6fee00`, `0x7022d0`).
    #[test]
    fn a_blocked_hop_lodges_then_flies_on_playing_stuck() {
        use benilla_protocol::EntityKind;
        const LOOP: u32 = 31;
        let mut app = area_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let path = "Spells\\Bolt.m2".to_string();
        let stuck_clip = 0u16;
        let mut model = super::super::empty_shell();
        model.animations = Some(benilla_assets::ModelAnimations {
            clips: vec![benilla_assets::AnimClip {
                anim_id: STUCK_ANIM,
                seq_index: 0,
                looping: true,
                duration: 1.0,
                move_speed: 0.0,
                blend_time: 0.0,
                bounds_center: Vec3::ZERO,
                bounds_radius: 0.0,
                bounds_min: Vec3::ZERO,
                bounds_max: Vec3::ZERO,
                events: std::sync::Arc::new([]),
                frequency: 0,
                replay: (0, 0),
                poses_bones: false,
                outgoing_clamps: false,
            }],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        });
        app.world_mut()
            .resource_mut::<SpellFx>()
            .models
            .insert(path.clone(), model);
        let shielded = |app: &mut App, guid: u64, at: Vec3| {
            let unit = listed(app, guid, at, EntityKind::Unit);
            let shield = BoneAttach {
                points: HashMap::from([(disposition::SHIELD_ATTACHMENT, (0u16, Vec3::ZERO))]),
                markers: HashMap::new(),
            };
            let pose = benilla_world::testing::test_rig_pose(unit, &[at]);
            app.world_mut().entity_mut(unit).insert((shield, pose));
            unit
        };
        let a = shielded(&mut app, 1, Vec3::new(2.4, 0.0, 0.0));
        let b = shielded(&mut app, 2, Vec3::new(2.4, 0.0, 2.4));
        let mut spawn = hopping(caster, &[(1, 5), (2, 5)]);
        spawn.path = Some(path);
        spawn.missile_sound = Some(LOOP);
        app.world_mut().write_message(spawn);
        step(&mut app, 0.016);
        let flight = app
            .world_mut()
            .query_filtered::<Entity, With<Missile>>()
            .single(app.world())
            .unwrap();
        app.world_mut()
            .entity_mut(flight)
            .insert(AnimPlayer::default())
            .get_mut::<Missile>()
            .unwrap()
            .parts_spawned = true;
        app.world_mut()
            .resource_mut::<Messages<MissileSound>>()
            .clear();
        let mut starts = 0;
        let mut words = Vec::new();
        let mut stuck_in_flight = false;
        for _ in 0..40 {
            step(&mut app, 0.02);
            starts += app
                .world_mut()
                .resource_mut::<Messages<MissileSound>>()
                .drain()
                .filter(|s| {
                    matches!(
                        s,
                        MissileSound::Start {
                            kit_sound: LOOP,
                            ..
                        }
                    )
                })
                .count();
            words.extend(
                app.world_mut()
                    .resource_mut::<Messages<MissileMiss>>()
                    .drain()
                    .map(|w| w.anchor),
            );
            let on_b = app
                .world()
                .get::<Missile>(flight)
                .is_some_and(|m| matches!(m.aim, Aim::Unit { target, .. } if target == b));
            let playing = app
                .world()
                .get::<AnimPlayer>(flight)
                .is_some_and(|p| p.root().is_some_and(|s| s.current.clip == Some(stuck_clip)));
            stuck_in_flight |= on_b && playing;
        }
        assert_eq!(words, vec![a, b]);
        assert!(stuck_in_flight, "the hop flies on playing Stuck");
        assert_eq!(starts, 1, "the hop restarts the flight loop");
        let lodged: Vec<Entity> = app
            .world_mut()
            .query::<&StuckMissile>()
            .iter(app.world())
            .map(|s| s.target)
            .collect();
        assert_eq!(lodged, vec![b], "the last unit keeps it");
    }

    /// A blocked landing with no model to lodge hops on all the same (`0x702fc0`).
    #[test]
    fn an_unmodelled_blocked_hop_flies_on() {
        use benilla_protocol::EntityKind;
        let mut app = area_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let a = listed(&mut app, 1, Vec3::new(2.4, 0.0, 0.0), EntityKind::Unit);
        let b = listed(&mut app, 2, Vec3::new(2.4, 0.0, 2.4), EntityKind::Unit);
        app.world_mut()
            .write_message(hopping(caster, &[(1, 5), (2, 0)]));
        let (impacts, _, words) = fly_out(&mut app);
        assert_eq!(words, vec![(a, 5)]);
        let hit: Vec<Entity> = impacts.iter().map(|e| e.entity).collect();
        assert_eq!(hit, vec![b]);
        let stuck = app
            .world_mut()
            .query::<&StuckMissile>()
            .iter(app.world())
            .count();
        assert_eq!(stuck, 0);
    }

    /// A points missile lands at its first point, offset-free, and plays the target kit at each
    /// point through the caster, a transport's point where the transport is at the landing
    /// (`0x734191`, `0x701150`).
    #[test]
    fn a_points_missile_plays_the_target_kit_at_each_point() {
        let mut app = area_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let deck = app
            .world_mut()
            .spawn(GlobalTransform::from_xyz(0.0, 0.0, 10.0))
            .id();
        let first = Vec3::new(2.4, 0.0, 0.0);
        let local = Vec3::new(1.0, 0.0, 0.0);
        let mut spawn = located(
            caster,
            first,
            TargetList {
                points: vec![
                    DeckPoint {
                        at: first,
                        deck: None,
                        world: first,
                    },
                    DeckPoint {
                        at: local,
                        deck: Some(deck),
                        world: Vec3::new(1.0, 0.0, 10.0),
                    },
                ],
                bounce: true,
                ..TargetList::default()
            },
        );
        spawn.shape.impact_offset = Vec3::new(0.0, 5.0, 0.0);
        app.world_mut().write_message(spawn);
        step(&mut app, 0.02);
        app.world_mut()
            .entity_mut(deck)
            .insert(GlobalTransform::from_xyz(0.0, 0.0, 12.0));
        let (impacts, ..) = fly_out(&mut app);
        let kinds: Vec<(Entity, CastEventKind)> =
            impacts.iter().map(|e| (e.entity, e.kind)).collect();
        assert_eq!(
            kinds,
            vec![
                (
                    caster,
                    CastEventKind::GroundImpact {
                        pos: first,
                        deck: None
                    }
                ),
                (
                    caster,
                    CastEventKind::PointImpact {
                        pos: first,
                        deck: None
                    }
                ),
                (
                    caster,
                    CastEventKind::PointImpact {
                        pos: Vec3::new(1.0, 0.0, 12.0),
                        deck: Some((deck, local))
                    }
                ),
            ]
        );
    }

    /// A point on a transport is aimed at through it every step, so the flight follows a moving
    /// deck; with the transport gone it lands where the point last was (`0x6ff320`).
    #[test]
    fn a_point_on_a_transport_is_followed_every_step() {
        for gone in [false, true] {
            let mut app = area_app();
            let caster = caster(&mut app, Vec3::ZERO);
            let deck = app
                .world_mut()
                .spawn(GlobalTransform::from_xyz(0.0, 0.0, 10.0))
                .id();
            let local = Vec3::new(1.0, 0.0, 0.0);
            let mut spawn = ground_go(caster, Vec3::new(1.0, 0.0, 10.0));
            spawn.aim_deck = Some((deck, local));
            app.world_mut().write_message(spawn);
            step(&mut app, 0.02);
            app.world_mut()
                .entity_mut(deck)
                .insert(GlobalTransform::from_xyz(0.0, 0.0, 14.0));
            step(&mut app, 0.02);
            if gone {
                app.world_mut().despawn(deck);
            } else {
                app.world_mut()
                    .entity_mut(deck)
                    .insert(GlobalTransform::from_xyz(0.0, 0.0, 16.0));
            }
            let (impacts, ..) = fly_out(&mut app);
            let landed = if gone { 14.0 } else { 16.0 };
            // The landing's kit rides the transport while it is here (`0x700e20`).
            let deck = (!gone).then_some((deck, local));
            assert_eq!(
                impacts.iter().map(|e| e.kind).collect::<Vec<_>>(),
                vec![CastEventKind::GroundImpact {
                    pos: Vec3::new(1.0, 0.0, landed),
                    deck,
                }],
                "transport gone: {gone}"
            );
        }
    }

    /// A unit list naming no unit lands at once at its first listed object, here a GameObject.
    #[test]
    fn a_hopping_list_with_no_unit_lands_at_its_first_object() {
        let mut app = area_app();
        let caster = caster(&mut app, Vec3::ZERO);
        let at = Vec3::new(6.0, 0.0, 0.0);
        listed(&mut app, 5, at, benilla_protocol::EntityKind::GameObject);
        app.world_mut().write_message(hopping(caster, &[(5, 0)]));
        let (impacts, ..) = fly_out(&mut app);
        let kinds: Vec<(Entity, CastEventKind)> =
            impacts.iter().map(|e| (e.entity, e.kind)).collect();
        assert_eq!(
            kinds,
            vec![(
                caster,
                CastEventKind::GroundImpact {
                    pos: at,
                    deck: None
                }
            )]
        );
    }
}
