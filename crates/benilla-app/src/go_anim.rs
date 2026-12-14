//! GameObject state animation: `GAMEOBJECT_STATE` drives a skeletal M2 sequence, so a door
//! swings, a button depresses and a chest lid opens and closes.
//!
//! The 1.12 client keeps one stored state per object (`go+0x27c`), set only through its state
//! setter; [`GoAnim::state`] is that state. The server never flips a chest's wire state, so an
//! open-lock cast and the loot release move its lid.
//!
//! A state maps, with no inversion, to a held rest pose ([`rest_anim`]), and a change plays a
//! one-shot motion onto it ([`motion_anim`]). Keyed by `AnimationData.dbc` id: the machine's
//! internal index and the debug state names are off by one.
//!
//! The loop bit (`flags` bit 0) does not end a motion; the object layer's completion does, so every
//! arm is one window ([`RepeatAnimation::Never`]) and [`retire_transient_anim`] advances the
//! machine at its end.
//!
//! Not built: `GAMEOBJECT_ANIMPROGRESS`, which picks the motion at spawn and seeks it to
//! `duration × progress / 100`, and the reverse blend of an interrupted swing.

use avian3d::prelude::{Collider, ColliderDisabled};
use benilla_assets::ModelAnimations;
use bevy::animation::transition::AnimationTransitions;
use bevy::animation::RepeatAnimation;
use bevy::prelude::*;
use std::time::Duration;

use crate::creature_anim::{advance_track, scan_events, AnimSoundEvent};
use crate::net::{GuidIndex, ObjectStore};
use benilla_protocol::field::gameobject_state_of;
use benilla_world::schedule::WorldStage;

/// `GO_STATE_ACTIVE` (vmangos `GOState`): open, and passable.
pub(crate) const GO_STATE_ACTIVE: u32 = 0;
/// `GO_STATE_READY` (vmangos `GOState`): closed, the one state in which a door or button blocks.
pub(crate) const GO_STATE_READY: u32 = 1;

/// `AnimationData.dbc` 157 Despawn, the one-shot channel's code 6: the object plays it once, then
/// goes.
const ANIM_DESPAWN: u16 = 157;

/// `AnimationData.dbc` 145 Spawn, the one-shot channel's code 1: an animated type plays it once
/// when created by update type 3 (`0x70c370`).
const ANIM_SPAWN: u16 = 145;

/// An animated GameObject's client-side state, tagged by [`crate::entities::attach`] in place of a
/// creature's `AnimDriver`, and driven by [`drive_go_anim`].
#[derive(Component, Default)]
#[component(storage = "SparseSet")]
pub(crate) struct GoAnim {
    /// The stored `GAMEOBJECT_STATE` (`go+0x27c`), the one truth for animation and collision;
    /// `None` until first sight.
    state: Option<u32>,
    /// The state last animated to, which picks the next motion; first sight settles silently, so a
    /// door that streams in open does not swing.
    shown: Option<u32>,
    /// A pending one-shot (an `AnimationData.dbc` id) on the reference's one slot (slot 15), fed by
    /// a code: 1 Spawn on an update type 3 create, 2..5 Custom0..3 from opcode `0xb3`,
    /// 6 Despawn from opcode `0x215`.
    one_shot: Option<u16>,
    /// The armed transient substate (a motion, or Custom0..3), the reference's one
    /// `[handler+0x10]` slot; [`retire_transient_anim`] advances it at its window end.
    transient: Option<Transient>,
    /// The rest pose's armed clip while it is on the re-arm cycle; `None` while a transient owns
    /// the model, on a frozen leg, and once the already-playing skip has refused a re-arm.
    rest_window: Option<AnimationNodeIndex>,
    /// The state last dispatched (the dispatch takes `(old, new)`, [`GoStateDispatch`]); the
    /// retire's re-resolve is not a dispatch.
    dispatched: Option<u32>,
    /// The requested id currently armed (`[block0+0xf8]`, read back with a `-1` argument), which
    /// the already-playing skip compares.
    armed_id: Option<u16>,
}

impl GoAnim {
    /// An object whose model-loaded leg left it in `state`.
    #[cfg(test)]
    pub(crate) fn seen_in(state: u32) -> Self {
        Self {
            state: Some(state),
            ..Default::default()
        }
    }
}

/// The dispatch ran on this entity; its first act releases the display-sound loop
/// [`crate::sound::gameobject`] owns. A rest pose's own re-arm is no dispatch, so a brazier's
/// `TorchLoop` hums on.
#[derive(Message)]
pub(crate) struct GoStateDispatch(pub(crate) Entity);

/// The scene's time advance (`0x81c9c0` at `0x79ac08`) firing the frame's unit, GameObject and
/// doodad keys in its animate list's order ([`crate::scene_keys`]); the render's readers of
/// [`AnimSoundEvent`] run behind it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct AnimKeyFire;

/// The model's completion callback (`[M2+0x70]`) and the re-arm it runs, inside the scene's time
/// advance (`0x81c9c0` at `0x79ac08`): queued after the model's keys (`0x82e790` at `0x8323dc`,
/// behind `0x830fb0` at `0x8323bf`), called at `0x832415`, ahead of the animate (`0x821a20` at
/// `0x79ac13`).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct GoCompletion;

/// The model-loaded leg of a GameObject's display, in the objects' display update.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct GoLoadedSet;

/// Slot 14 sends a completed Spawn (145) or Custom0..3 (153..156) back through the dispatch; a
/// motion advances and a rest pose re-arms without it.
fn completion_redispatches(id: u16) -> bool {
    matches!(id, 145 | 153..=156)
}

/// The armed transient clip. The arm rolls a variation, so [`retire_transient_anim`] watches the
/// node that was armed, not the id's head.
#[derive(Clone, Copy)]
struct Transient {
    /// The `AnimationData.dbc` id, the reference's `[handler+0x10]` substate.
    id: u16,
    node: AnimationNodeIndex,
}

/// The stored state (`go+0x27c`) every consumer reads (the animation, `usable`, the lock chain's
/// per-slot Action gate): [`GoAnim::state`] when animated, since it holds what the wire never
/// sends, else the wire field, else `0`, ACTIVE, the value vmangos omits.
pub(crate) fn go_state(anim: Option<&GoAnim>, store: &ObjectStore) -> u32 {
    anim.and_then(|a| a.state)
        .or_else(|| store.0.gameobject_state())
        .unwrap_or(GO_STATE_ACTIVE)
}

/// The inspector's readout: the armed id (the newest arm, the smallest seek), whether it is a
/// transient, and its repeat mode; `None` for a static mesh or before any arm.
pub(crate) fn armed_anim(
    go: &GoAnim,
    player: &AnimationPlayer,
    anims: &ModelAnimations,
) -> Option<(u16, bool, RepeatAnimation)> {
    let (clip, active) = newest_clip(player, anims)?;
    Some((
        clip.anim_id,
        go.transient.is_some_and(|t| t.id == clip.anim_id),
        active.repeat_mode(),
    ))
}

/// The sequence the model is playing: of the clips armed on `player`, the newest arm, the one with
/// the smallest seek.
pub(crate) fn newest_clip<'a>(
    player: &'a AnimationPlayer,
    anims: &'a ModelAnimations,
) -> Option<(
    &'a benilla_assets::AnimClip,
    &'a bevy::animation::ActiveAnimation,
)> {
    anims
        .clips
        .iter()
        .filter_map(|c| player.animation(c.node).map(|a| (c, a)))
        .min_by(|a, b| a.1.seek_time().total_cmp(&b.1.seek_time()))
}

/// Which types run the state machine: the object's base load switches on the type through the
/// 31-entry table (`cmp ecx,0x1e`, unsigned `ja`) into a handler at `[GO+0x210]`; a `0x1c`-byte
/// handler gets the real arm, every other size the base's empty bodies. Type 30 is past vmangos's
/// enum but has a real arm; 21 GUARDPOST has no case and takes the default, which logs
/// `"BADBASEGAMEOBJECT|%d"`.
pub(crate) fn go_animates(type_id: i32) -> bool {
    matches!(
        type_id,
        0 | 1 | 2 | 3 | 6 | 8 | 9 | 10 | 12 | 16 | 17 | 18 | 19 | 23 | 24 | 26 | 27 | 28 | 29 | 30
    )
}

/// `GAMEOBJECT_TYPE_DOOR`, the one type a ghost's mover trace drops; also what an absent
/// `GAMEOBJECT_TYPE_ID` means, since vmangos omits zero-valued fields.
const GO_TYPE_DOOR: i32 = 0;

/// Types whose collider follows the state: DOOR and BUTTON. The static hull cannot swing with the
/// mesh, so an open one disables it; a chest keeps its collider in every state.
fn collision_follows_state(type_id: i32) -> bool {
    matches!(type_id, 0 | 1)
}

/// An absent wire state is `0`, ACTIVE, open: vmangos omits zero-valued fields, so a door that
/// spawns open (Zul'Gurub's Forcefield 180497) sends none.
fn collider_is_solid(wire_state: Option<u32>) -> bool {
    wire_state.unwrap_or(GO_STATE_ACTIVE) == GO_STATE_READY
}

/// A cast at a GameObject (`SMSG_SPELL_GO` with `TARGET_FLAG_GAMEOBJECT`), bridged from the net
/// layer; [`on_spell_go_lock`] reads the packet itself, so nothing reads this.
#[derive(Message, Clone, Copy)]
#[allow(dead_code)] // the spell go's handler still writes it
pub(crate) struct GoLidOpen {
    pub(crate) go_guid: u64,
    pub(crate) spell_id: u32,
}

/// `SMSG_GAMEOBJECT_CUSTOM_ANIM`, bridged from the net layer; [`on_custom_anim`] reads the packet.
/// The fishing bobber's bite sends `anim_id` 0 beside the forced state flip and the server's
/// `SMSG_PLAY_OBJECT_SOUND`.
#[derive(Message, Clone, Copy)]
#[allow(dead_code)] // the object layer's handler still writes it
pub(crate) struct GoCustomAnim {
    pub(crate) go_guid: u64,
    pub(crate) anim_id: u32,
}

/// What a `GAMEOBJECT_STATE` plays: a held rest pose, or a one-shot motion onto the new pose.
#[derive(Clone, Copy, Debug)]
enum Play {
    /// Snap to a held pose, no swing (first sight).
    Rest(u16),
    /// Play a transition motion once, onto the destination rest pose.
    Motion(u16),
}

impl Play {
    fn anim_id(self) -> u16 {
        match self {
            Play::Rest(id) | Play::Motion(id) => id,
        }
    }
}

/// The missing-sequence remap: what the arm requests when the model does not own the id
/// ([`ModelAnimations::owns`]), by the reference's jump table, for 146..149 only
/// (`lea eax,[esi-0x92]; cmp eax,3; ja`). Ids: 0 Stand, 146 Close, 147 Closed, 148 Open, 149
/// Opened, 150 Destroy, 151 Destroyed; a kept id is one op4 resolves onward. The flag marks the
/// frozen legs: a motion armed at rate 0 holds its frame 0, the pose it departs from, in place of
/// the missing rest pose.
fn remap_missing(anims: &ModelAnimations, id: u16) -> (u16, bool) {
    if anims.owns(id) {
        return (id, false);
    }
    match id {
        146 if anims.owns(148) => (146, false),
        146 => (147, false),
        147 if anims.owns(146) => (147, false),
        147 if anims.owns(148) => (148, true),
        147 => (0, false),
        148 if anims.owns(146) => (148, false),
        148 if anims.owns(150) => (150, false),
        148 => (149, false),
        149 if anims.owns(148) => (149, false),
        149 if anims.owns(146) => (146, true),
        149 => (151, false),
        other => (other, false),
    }
}

/// The held rest pose for a wire `GAMEOBJECT_STATE`.
fn rest_anim(state: u32) -> Option<u16> {
    match state {
        0 => Some(0x95), // ACTIVE  → Opened (held open)
        1 => Some(0x93), // READY   → Closed (held closed)
        2 => Some(0x97), // ALT     → Destroyed
        _ => None,
    }
}

/// The motion for a `prev → cur` change. The reference dispatches on the new state and plays a
/// motion from one old state only; each condition is also met by `ANIMPROGRESS < 100`, which
/// benilla does not read.
fn motion_anim(prev: u32, cur: u32) -> Option<u16> {
    match (prev, cur) {
        (1, 0) => Some(0x94), // closed → open      : Open
        (0, 1) => Some(0x92), // open   → closed    : Close
        (2, 1) => Some(0x98), // rebuilt → closed   : Rebuild
        (1, 2) => Some(0x96), // closed → destroyed : Destroy
        _ => None,
    }
}

/// First sight snaps the rest pose; a change plays its motion, else snaps the new rest pose.
fn resolve(prev: Option<u32>, cur: u32) -> Option<Play> {
    match prev {
        None => rest_anim(cur).map(Play::Rest),
        Some(p) => motion_anim(p, cur)
            .map(Play::Motion)
            .or_else(|| rest_anim(cur).map(Play::Rest)),
    }
}

/// The model-loaded leg (`0x713f50`): an object whose model just attached takes its wire state as
/// its first sight, armed by the type's leg at `0x714015` (`0x70fcd0` -> `0x70d600`).
fn seed_go_state(mut gos: Query<(&ObjectStore, &mut GoAnim), Added<GoAnim>>) {
    for (store, mut anim) in &mut gos {
        // Absent is `0`, ACTIVE: vmangos omits zero fields.
        anim.state = Some(store.0.gameobject_state().unwrap_or(GO_STATE_ACTIVE));
    }
}

/// Caller 1, the wire: an edge of the state byte of `GAMEOBJECT_BYTES_1`, in the values update's
/// field handler (`0x711050`, the state change at `0x7110a4`), so an unrelated field change never
/// re-closes a looted chest. Run by [`on_values_state`] and [`on_create_state`] on the packet whose
/// merge wrote the edges; whether it set a state.
fn sync_wire_go_state(
    mut edges: MessageReader<crate::net::FieldChanged>,
    mut live: Query<&mut GoAnim>,
) -> bool {
    let mut set = false;
    for e in edges.read() {
        if e.kind != benilla_protocol::messages::ObjectType::GameObject
            || e.index != benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1
        {
            continue;
        }
        // The state is `GAMEOBJECT_BYTES_1` byte 0; the type, art kit and progress share the word.
        let (old, new) = (gameobject_state_of(e.old), gameobject_state_of(e.new));
        if old == new {
            continue;
        }
        if let Ok(mut anim) = live.get_mut(e.entity) {
            anim.state = Some(new);
            set = true;
        }
    }
    set
}

/// The values update's state edges, set and armed inside the packet's handling (`0x711050` ->
/// `0x70d690` at `0x7110a4`), after the object layer's handler merged the fields.
fn values_state(world: &mut World) {
    match world.run_system_cached(sync_wire_go_state) {
        Ok(true) => arm_go_sequences(world),
        Ok(false) => {}
        Err(e) => warn!("go anim: the values update's state did not run: {e}"),
    }
}

/// `SMSG_UPDATE_OBJECT`'s values block: [`values_state`].
fn on_values_state(In(ev): In<benilla_protocol::SessionEvent>, world: &mut World) {
    if matches!(ev, benilla_protocol::SessionEvent::ObjectValues { .. }) {
        values_state(world);
    }
}

/// A create block, whose re-create of a live guid merges like a values block: [`values_state`].
fn on_create_state(In(ev): In<benilla_protocol::SessionEvent>, world: &mut World) {
    if matches!(ev, benilla_protocol::SessionEvent::ObjectCreate { .. }) {
        values_state(world);
    }
}

/// Sets an animated object's state or one-shot by guid inside its packet's handling and arms the
/// sequence in the same call (`0x70d690` -> `0x70d510`); a guid with no [`GoAnim`] drops it.
fn set_go(world: &mut World, guid: u64, set: impl FnOnce(&ObjectStore, &mut GoAnim) -> bool) {
    let Some(&e) = world.resource::<GuidIndex>().0.get(&guid) else {
        return;
    };
    let mut gos = world.query::<(&ObjectStore, &mut GoAnim)>();
    let Ok((store, mut anim)) = gos.get_mut(world, e) else {
        return;
    };
    // Only a write the arm must see marks the object changed.
    if set(store, anim.bypass_change_detection()) {
        anim.set_changed();
        arm_go_sequences(world);
    }
}

/// Caller 2, the spell go's open-lock leg (`0x80e1b0`, the state set at `0x80f776`): our own cast
/// with one hit on a door, button or chest walks the hit's lock for the cast's key, and the slot's
/// action sets the state, 0 and 1 open, 2 closed.
fn on_spell_go_lock(In(ev): In<benilla_protocol::SessionEvent>, world: &mut World) {
    let benilla_protocol::SessionEvent::SpellGo {
        caster,
        spell_id,
        hits,
        item_caster,
        ..
    } = ev
    else {
        return;
    };
    let ours = world
        .get_resource::<crate::net::SelfGuid>()
        .is_some_and(|me| me.0 == Some(caster));
    if !ours || hits.len() != 1 {
        return;
    }
    let Some(state) = world
        .run_system_cached_with(open_lock_state, (spell_id, hits[0], item_caster))
        .ok()
        .flatten()
    else {
        return;
    };
    set_go(world, hits[0], |_, anim| {
        anim.state = Some(state);
        true
    });
}

/// The state an open-lock cast sets on `go`, by the first lock slot its key matches: an item slot
/// the cast item's entry, a skill slot the effect's `LockType`, a spell slot the spell. 12340 walks
/// the slots once per OPEN_LOCK effect; no 3.3.5a spell has two with different `LockType`s, so the
/// first effect's walk is the whole of it.
fn open_lock_state(
    In((spell_id, go, item)): In<(u32, u64, Option<u64>)>,
    index: Res<GuidIndex>,
    stores: Query<&ObjectStore>,
    spells: Option<Res<crate::ui_action::Spells>>,
    templates: Option<Res<crate::go_templates::GameObjectTemplates>>,
    locks: Option<Res<crate::go_templates::Locks>>,
) -> Option<u32> {
    use benilla_formats::{LOCK_KEY_ITEM, LOCK_KEY_SKILL, LOCK_KEY_SPELL};
    let open = spells.as_deref()?.catalog.get(spell_id)?.open_lock?;
    let store = stores.get(*index.0.get(&go)?).ok()?;
    // Doors, buttons and chests only (`0x80e1b0`'s `type > 1 && type != 3` refusal).
    if !matches!(store.0.gameobject_type_id(), 0 | 1 | 3) {
        return None;
    }
    let lock_id = templates.as_deref()?.get(go)?.lock_id;
    let slots = locks.as_deref()?.0.slots(lock_id)?;
    // The cast object is the cast item when the packet names one; only an item has a key entry.
    let key = item
        .and_then(|g| stores.get(*index.0.get(&g)?).ok())
        .filter(|s| s.0.created_as() == Some(benilla_protocol::messages::ObjectType::Item))
        .and_then(|s| s.0.object_entry());
    let action = slots.iter().find_map(|slot| {
        let hit = match slot.key_type {
            LOCK_KEY_ITEM => key == Some(slot.index),
            LOCK_KEY_SKILL => open.lock_type == slot.index,
            LOCK_KEY_SPELL => spell_id == slot.index,
            _ => false,
        };
        hit.then_some(slot.action)
    })?;
    match action {
        0 | 1 => Some(GO_STATE_ACTIVE),
        2 => Some(GO_STATE_READY),
        _ => None,
    }
}

/// Caller 4, `SMSG_GAMEOBJECT_CUSTOM_ANIM` (`0x70be90`): the one-shot on the separate channel,
/// played inside the handler (`0x70bed9` -> `0x70bde0`), or deferred to the model's load when it
/// is not in (`0x70bdf6`); the handler rejects `anim_id >= 4`, and ownership is judged in
/// [`drive_go_anim`].
fn on_custom_anim(In(ev): In<benilla_protocol::SessionEvent>, world: &mut World) {
    let benilla_protocol::SessionEvent::GameObjectCustomAnim { guid, anim_id } = ev else {
        return;
    };
    let Some(id) = custom_anim_id(anim_id) else {
        return;
    };
    play_one_shot(world, guid, id);
}

/// The wire Custom index to its `AnimationData` id (`153 + n`); the reference handler rejects
/// `anim_id >= 4` and plays substate `8 + n`.
fn custom_anim_id(anim_id: u32) -> Option<u16> {
    (anim_id < 4).then(|| 153 + anim_id as u16)
}

/// `GAMEOBJECT_TYPE_QUESTGIVER`.
const GO_TYPE_QUESTGIVER: i32 = 2;
/// `GAMEOBJECT_TYPE_TEXT`.
const GO_TYPE_TEXT: i32 = 9;
/// `GAMEOBJECT_TYPE_MAILBOX`.
const GO_TYPE_MAILBOX: i32 = 19;
/// `GAMEOBJECT_TYPE_GUILD_BANK`.
const GO_TYPE_GUILD_BANK: i32 = 34;

/// The interact target's GameObject legs, per type, inside the set's or the close's call: the start (`0x51fdc2` -> `0x70bab0`) opens a text object (`0x70b560`) and a quest giver, whose template's custom anim plays in its place (`0x70fe10`), and plays a mailbox's or guild vault's first custom one-shot (`0x70c9f0`); the close (`0x5130c4` -> `0x70bac0`) shuts a text object (`0x70b570`) and an open quest giver with no custom anim (`0x70ff20`). The sequence arms in the same call (`0x70d690` -> `0x70d510`).
pub(crate) fn interact_go(world: &mut World, guid: u64, start: bool) {
    if !benilla_protocol::guid::is_gameobject(guid) {
        return;
    }
    let changed = world
        .run_system_cached_with(interact_go_state, (guid, start))
        .unwrap_or(false);
    if changed {
        arm_go_sequences(world);
    }
}

/// [`interact_go`]'s state write; whether it wrote one.
fn interact_go_state(
    In((guid, start)): In<(u64, bool)>,
    index: Res<GuidIndex>,
    templates: Option<Res<crate::go_templates::GameObjectTemplates>>,
    mut gos: Query<(&ObjectStore, &mut GoAnim)>,
) -> bool {
    let Some((store, mut anim)) = index.0.get(&guid).and_then(|&e| gos.get_mut(e).ok()) else {
        return false;
    };
    let custom = templates
        .as_deref()
        .and_then(|t| t.get(guid))
        .map_or(0, |t| t.interact_anim);
    match (store.0.gameobject_type_id(), start) {
        (GO_TYPE_TEXT, true) => anim.state = Some(GO_STATE_ACTIVE),
        (GO_TYPE_TEXT, false) => anim.state = Some(GO_STATE_READY),
        (GO_TYPE_QUESTGIVER, true) if custom != 0 => {
            anim.one_shot = custom_anim_id(custom - 1);
        }
        (GO_TYPE_QUESTGIVER, true) => anim.state = Some(GO_STATE_ACTIVE),
        (GO_TYPE_QUESTGIVER, false) if custom == 0 && anim.state == Some(GO_STATE_ACTIVE) => {
            anim.state = Some(GO_STATE_READY);
        }
        (GO_TYPE_MAILBOX | GO_TYPE_GUILD_BANK, true) => anim.one_shot = custom_anim_id(0),
        _ => return false,
    }
    true
}

/// The loot's object set letting go of a game object (`0x5896b0`): its display state set to ready
/// (`0x70f7d0` at `0x58971c`), the type's state change and its sequence (`0x70f804`, `0x70d690`)
/// inside the call, ahead of `LOOT_CLOSED` (`0x5897bb`).
pub(crate) fn ready_looted_go(world: &mut World, guid: u64) {
    let set = world
        .run_system_cached_with(
            |In(guid): In<u64>, index: Res<GuidIndex>, mut gos: Query<&mut GoAnim>| {
                let Some(mut anim) = index.0.get(&guid).and_then(|&e| gos.get_mut(e).ok()) else {
                    return false;
                };
                anim.state = Some(GO_STATE_READY);
                true
            },
            guid,
        )
        .unwrap_or(false);
    if set {
        arm_go_sequences(world);
    }
}

/// `SMSG_GAMEOBJECT_RESET_STATE`, bridged from the net layer; [`on_reset_state`] reads the packet.
#[derive(Message, Clone, Copy)]
#[allow(dead_code)] // the object layer's handler still writes it
pub(crate) struct GoResetState {
    pub(crate) go_guid: u64,
}

/// The reset-state opcode (`0x7fd900` -> `0x70f810` at `0x7fd934`): the shown state takes the
/// descriptor's again inside the handler, so a lid or door the client moved on its own plays back;
/// the same state plays nothing.
fn on_reset_state(In(ev): In<benilla_protocol::SessionEvent>, world: &mut World) {
    let benilla_protocol::SessionEvent::GameObjectResetState { guid } = ev else {
        return;
    };
    set_go(world, guid, |store, anim| {
        let wire = store.0.gameobject_state().unwrap_or(GO_STATE_ACTIVE);
        let changed = anim.state != Some(wire);
        if changed {
            anim.state = Some(wire);
        }
        changed
    });
}

/// A GameObject's first frame with its anim state.
type LoadedGoAnim = (
    Entity,
    &'static mut GoAnim,
    Has<crate::net::FreshSpawn>,
    Option<&'static DeferredOneShot>,
);

/// The model-loaded leg's deferred one-shot (`[GO+0x208]`, played at `0x71407a`): Spawn for a
/// create of update type 3 (`0x70c370`, pending at `0x70c388`), or the custom anim or Despawn a
/// packet announced before the model was in (`0x70bdf6`, `0x70bf30`), which write the same slot
/// after the create, so the last packet's wins.
fn arm_spawn_anim(mut commands: Commands, mut gos: Query<LoadedGoAnim, Added<GoAnim>>) {
    for (e, mut go, fresh, deferred) in &mut gos {
        if let Some(&DeferredOneShot(id)) = deferred {
            go.one_shot = Some(id);
            commands.entity(e).remove::<DeferredOneShot>();
        } else if fresh {
            debug!("go anim: {e} created by update type 3 queues Spawn ({ANIM_SPAWN})");
            go.one_shot = Some(ANIM_SPAWN);
        }
        if fresh {
            commands.entity(e).remove::<crate::net::FreshSpawn>();
        }
    }
}

/// `SMSG_GAMEOBJECT_DESPAWN_ANIM` arrived: a component inserted at packet time, so it is on the
/// entity before the same tick's `SMSG_DESTROY_OBJECT` frees it. It asserts nothing alone:
/// `SendObjectDeSpawnAnim` also fires for totems, DynamicObjects and two boss scripts' living
/// objects, so it only defers a destroy that arrives.
#[derive(Component)]
pub(crate) struct DespawnAnimAnnounced;

/// A one-shot a packet announced before the object's model was in, the `AnimationData` id of the
/// slot's code (`[GO+0x208]`: Custom0..3 at `0x70bdf6`, Despawn at `0x70bf30`), played by the
/// model-loaded leg; a later packet's write replaces it.
#[derive(Component)]
pub(crate) struct DeferredOneShot(u16);

/// The reference's pending-destroy mark (`[GO+0xe4]` bit `0x10`), set when a destroy reaches a
/// pinned object. Arming a non-resting substate pins (refcount `[obj+0xe8]`), slot 14 unpins at the
/// window end, and the deferred destroy then runs. benilla pins only [`ANIM_DESPAWN`]; an object
/// destroyed mid-transition still goes at once (not built).
///
/// The reference keeps a pinned object addressable by guid while it plays; benilla drops the guid
/// at destroy time, so a respawn reusing it cannot refresh a condemned object. Nothing observable
/// differs: the object still draws, and the server no longer answers for that guid.
#[derive(Component)]
pub(crate) struct PendingDestroy;

/// Caller 5, `SMSG_GAMEOBJECT_DESPAWN_ANIM` (`0x70bef0`): a loaded model plays Despawn inside the
/// handler (`0x70bf51`), once per packet, so a boss script's second announcement re-arms it; an
/// object whose model is not in defers it to its load (`0x70bf30`).
fn on_despawn_anim(In(ev): In<benilla_protocol::SessionEvent>, world: &mut World) {
    let benilla_protocol::SessionEvent::GameObjectDespawnAnim { guid } = ev else {
        return;
    };
    despawn_anim(world, guid);
}

/// [`on_despawn_anim`]'s body.
fn despawn_anim(world: &mut World, guid: u64) {
    play_one_shot(world, guid, ANIM_DESPAWN);
}

/// A GameObject's one-shot by guid (`0x70bde0`, `0x70bef0`): a loaded model plays it in the call
/// (`0x70be15`, `0x70bf51`); else it waits in the one slot for the load (`0x70bdf6`, `0x70bf30`).
fn play_one_shot(world: &mut World, guid: u64, id: u16) {
    if !benilla_protocol::guid::is_gameobject(guid) {
        return;
    }
    let Some(&e) = world.resource::<GuidIndex>().0.get(&guid) else {
        return;
    };
    if world.get::<GoAnim>(e).is_some() {
        set_go(world, guid, |_, anim| {
            anim.one_shot = Some(id);
            true
        });
    } else if let Ok(mut entity) = world.get_entity_mut(e) {
        entity.insert(DeferredOneShot(id));
    }
}

/// Releases a [`PendingDestroy`] object once it is not playing its despawn animation, after
/// [`drive_go_anim`] so the arming frame holds. Release is a fade, not a pop: the reference's
/// destroy deactivates the object, which hands the model to the model fade-out scheduler; here that
/// is [`crate::net::tear_down`].
fn release_despawn_pin(
    mut commands: Commands,
    pinned: Query<(Entity, Option<&GoAnim>), With<PendingDestroy>>,
) {
    for (e, go) in &pinned {
        if go.is_some_and(|g| g.transient.is_some_and(|t| t.id == ANIM_DESPAWN)) {
            continue;
        }
        commands
            .entity(e)
            .try_remove::<PendingDestroy>()
            .queue_silenced(crate::net::tear_down);
    }
}

/// The substate advance. The completion callback registered at model attach (`[M2+0x70]`) fires
/// once at the arm's window end, span × replay count, whatever the loop bit, and slot 14 dispatches
/// on the substate: a motion advances to its rest pose (2 Open → 3 Opened, 4 Close → 1 Closed, 5
/// Destroy → 6 Destroyed, 7 Rebuild → 1 Closed); Spawn (0) and Custom0..3 (8..11) re-run the
/// machine at the current state; a rest pose (1/3/6) re-arms itself with a fresh roll (arming past
/// slot 34's change guard), every window for ever.
///
/// Clearing `shown` makes [`drive_go_anim`], next in the chain, re-resolve the state that frame.
/// Reads never deref-mut, so a quiet object stays out of the `Changed` stream.
fn retire_transient_anim(
    mut gos: Query<(Entity, &mut GoAnim, &AnimationPlayer)>,
    mut dispatch: MessageWriter<GoStateDispatch>,
) {
    for (entity, mut go, player) in &mut gos {
        let done = |n| {
            player
                .animation(n)
                .is_none_or(bevy::animation::ActiveAnimation::is_finished)
        };
        if let Some(t) = go.transient {
            if done(t.node) {
                go.transient = None;
                // Forget the shown pose: the state arm re-resolves it as a silent rest snap.
                go.shown = None;
                // Re-enters with `old == new`: a GnomeMachine's Custom0 hum ends here.
                if completion_redispatches(t.id) {
                    dispatch.write(GoStateDispatch(entity));
                }
            }
            continue;
        }
        // A rest pose re-arms the same way; `rest_window` clears first so a refused re-arm
        // settles instead of spinning.
        if let Some(node) = go.rest_window {
            if done(node) {
                go.rest_window = None;
                go.shown = None;
            }
        }
    }
}

/// The arm's trace (`WOW_MOVE_TRACE_TAGS=goa`): requested and remapped id, roll, and the sequence
/// slot landed on, which picks the material lanes (keyed by `seq_index`) and shows whether an arm
/// re-rolls every window or stalls.
fn trace_arm(
    entity: Entity,
    lane: &str,
    requested: u16,
    want: u16,
    frozen: bool,
    roll: u16,
    clip: &benilla_assets::AnimClip,
) {
    if !benilla_assets::trace::enabled_for("goa") {
        return;
    }
    benilla_assets::trace::line(
        "goa",
        &format!(
            "{lane} e={entity} id={requested}->{want}{} roll={roll} seq={} freq={} dur={:.3}",
            if frozen { " frozen" } else { "" },
            clip.seq_index,
            clip.frequency,
            clip.duration,
        ),
    );
}

/// What the arm writes per object: its state and its model's clocks.
type ArmedGo = (
    Entity,
    &'static mut GoAnim,
    &'static mut AnimationPlayer,
    &'static mut AnimationTransitions,
    &'static ModelAnimations,
);

/// The objects the arm acts on: a changed state, on a model that drives no unit's body
/// (`AnimDriver`), whose torso the key handlers read.
type ArmDue = (Changed<GoAnim>, Without<crate::creature_anim::AnimDriver>);

/// Plays the sequence for a change of [`GoAnim::state`], first sight silent, as
/// [`crate::sound::gameobject`] does for the audio.
fn drive_go_anim(
    mut gos: Query<ArmedGo, ArmDue>,
    mut dispatch: MessageWriter<GoStateDispatch>,
    // The client's single `_rand` stream; op4's variation roll draws from it.
    mut rng: ResMut<benilla_assets::AnimRng>,
    anim_data: Option<Res<crate::creature_anim::AnimData>>,
) {
    let catalog = anim_data.as_deref().map(|a| &a.0);
    for (entity, mut go, mut player, mut tr, anims) in &mut gos {
        // ── The state arm ──────────────────────────────────────────────────────────────────────
        if let Some(state) = go.state {
            if go.shown != Some(state) {
                let prev = go.shown;
                go.shown = Some(state);
                // Dispatch before anything below can refuse the arm; a re-resolve from the retire
                // leaves `dispatched` alone and announces nothing.
                if go.dispatched != Some(state) {
                    go.dispatched = Some(state);
                    dispatch.write(GoStateDispatch(entity));
                }
                // A fresh substate replaces the live transient (the reference keeps one,
                // `[handler+0x10]`), so an old motion's completion never fires over it.
                go.transient = None;
                go.rest_window = None;
                if let Some(play) = resolve(prev, state) {
                    // Remap an unowned id, so a lidless model holds a real pose, not bind.
                    let (want, frozen) = remap_missing(anims, play.anim_id());
                    // The already-playing skip holds only on the remap legs: an owned id and the
                    // collapse to Stand jump past it. So the remapped fishing bobber settles, and a
                    // lava trap that owns its id re-rolls every window.
                    let skip =
                        want != 0 && !anims.owns(play.anim_id()) && go.armed_id == Some(want);
                    if skip {
                        continue;
                    }
                    // op4 walks the `AnimationData.dbc` fallback (`0x832bb7`): a kept Closed (147)
                    // on a model with only Close (146) holds Close's end.
                    let dir = catalog.map_or(
                        benilla_assets::ResolvedAnim {
                            id: want,
                            dir_flags: 0,
                        },
                        |cat| anims.resolve(want, cat),
                    );
                    // The arm rolls a variation; the loader seed takes 0.
                    let roll = rng.draw();
                    if let Some(clip) = anims.pick_variation(dir.id, roll) {
                        trace_arm(entity, "state", play.anim_id(), dir.id, frozen, roll, clip);
                        go.armed_id = Some(want);
                        // Snap a rest pose; ease a motion over its authored blend.
                        let blend = match play {
                            Play::Rest(_) => 0.0,
                            Play::Motion(_) => clip.blend_time.max(0.0),
                        };
                        let node = clip.node;
                        let active = arm_node(&mut tr, &mut player, node, blend);
                        if frozen {
                            // The reference arms a stand-in motion at rate 0, holding frame 0.
                            active.seek_to(0.0);
                            active.set_speed(0.0);
                            active.set_repeat(RepeatAnimation::Never);
                        } else {
                            // Explicit: `AnimationTransitions::play` keeps a node's speed, so one
                            // a frozen leg parked at rate 0 would stay stuck.
                            active.set_speed(1.0);
                            // One window, rest poses included: the period is the reference's arm
                            // period, with `R = 1` from a `(0,0)` replay pair. Which per-frame
                            // advance list a GameObject's model rides is untraced.
                            active.set_repeat(RepeatAnimation::Never);
                            // The fallback's direction mode (`0x826b00`): reversed, or held.
                            if dir.dir_flags != 0 {
                                dir.apply(active, 1.0, clip.duration);
                            }
                            match play {
                                Play::Motion(_) => {
                                    go.transient = Some(Transient { id: want, node });
                                }
                                Play::Rest(_) => go.rest_window = Some(node),
                            }
                        }
                    }
                    // Else nothing is playable after the remap, and the loader seed's arm holds.
                }
            }
        }
        // ── The one-shot Custom channel ──────────────────────────────────────── After the state
        // arm, so the bobber's same-frame flip and splash end splash-on-top. Slot 15 needs the
        // model to own the id (no remap); one window, so one `$GC0` splash. `is_some` first:
        // `take()` through the `Mut` would mark the component changed every frame.
        if go.one_shot.is_some() {
            let id = go.one_shot.take().expect("checked is_some");
            if anims.owns(id) {
                // Slot 15 arms through the same, so it rolls a variation too.
                let roll = rng.draw();
                if let Some(clip) = anims.pick_variation(id, roll) {
                    trace_arm(entity, "custom", id, id, false, roll, clip);
                    go.armed_id = Some(id);
                    go.rest_window = None;
                    let node = clip.node;
                    let active = arm_node(&mut tr, &mut player, node, clip.blend_time.max(0.0));
                    active.set_speed(1.0);
                    active.set_repeat(RepeatAnimation::Never);
                    go.transient = Some(Transient { id, node });
                }
            }
        }
    }
}

/// Arms `node` over `blend` with the weights the advance gives at the arm's instant: a zero blend
/// drops the old main now and the new node takes what the fades leave, so an arm after the frame's
/// advance (the completion, `0x832415`) poses ahead of the animate (`0x821a20`) as 12340's does.
fn arm_node<'p>(
    tr: &mut AnimationTransitions,
    player: &'p mut AnimationPlayer,
    node: bevy::animation::graph::AnimationNodeIndex,
    blend: f32,
) -> &'p mut bevy::animation::ActiveAnimation {
    if blend <= 0.0 {
        if let Some(old) = tr.get_main_animation().filter(|&old| old != node) {
            if let Some(old) = player.animation_mut(old) {
                old.set_weight(0.0);
            }
        }
    }
    tr.play(player, node, Duration::from_secs_f32(blend));
    let fading: f32 = player
        .playing_animations()
        .filter(|&(&n, _)| n != node)
        .map(|(_, a)| a.weight())
        .sum();
    let active = player
        .animation_mut(node)
        .expect("the play just started the node");
    active.set_weight((1.0 - fading).max(0.0));
    active
}

/// Gates a door or button's collider on its wire state, the server's passability: solid when
/// READY, disabled when open, since the static hull cannot swing.
fn reconcile_go_collision(
    commands: &mut Commands,
    gos: &Query<(&ObjectStore, Has<ColliderDisabled>), With<Collider>>,
    due: impl IntoIterator<Item = Entity>,
) {
    for entity in due {
        let Ok((store, disabled)) = gos.get(entity) else {
            continue;
        };
        if !collision_follows_state(store.0.gameobject_type_id()) {
            continue;
        }
        let solid = collider_is_solid(store.0.gameobject_state());
        if solid && disabled {
            commands.entity(entity).remove::<ColliderDisabled>();
        } else if !solid && !disabled {
            commands.entity(entity).insert(ColliderDisabled);
        }
    }
}

/// Caller 1's collision leg: a state edge of `GAMEOBJECT_BYTES_1` sets a door's solid bit in the
/// state change (`0x70d8d0` -> `0x70d510` at `0x70d8da`).
fn drive_go_collision(
    mut commands: Commands,
    gos: Query<(&ObjectStore, Has<ColliderDisabled>), With<Collider>>,
    mut edges: MessageReader<crate::net::FieldChanged>,
) {
    let due: bevy::ecs::entity::EntityHashSet = edges
        .read()
        .filter(|e| {
            e.kind == benilla_protocol::messages::ObjectType::GameObject
                && e.index == benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1
                && gameobject_state_of(e.old) != gameobject_state_of(e.new)
        })
        .map(|e| e.entity)
        .collect();
    reconcile_go_collision(&mut commands, &gos, due);
}

/// The model-loaded leg's collision: the type's leg at `0x714015` (`0x70fcd0` -> `0x70d600`, a
/// door's state set `0x70d8d0` setting its solid bit at `0x70d8ec`), in the call that loads the
/// model, where `entities::attach` inserts the collider.
fn arm_loaded_collision(
    mut commands: Commands,
    gos: Query<(&ObjectStore, Has<ColliderDisabled>), With<Collider>>,
    arrived: Query<Entity, Added<Collider>>,
) {
    reconcile_go_collision(&mut commands, &gos, arrived);
}

/// A ghost walks through doors: the mover's mask gains bit `0x8000` for a player body with
/// `PLAYER_FLAGS` ghost bit `0x10`, and the game object's candidacy virtual (vtable `+0x50`) tests
/// it to refuse type DOOR. Nothing else about a ghost's collision differs; the flag is the mover's,
/// so a possessed creature never sets it.
fn publish_ghost_door_exclusions(
    mut exclusions: ResMut<benilla_world::collision::MoverTraceExclusions>,
    mover: Query<&ObjectStore, With<crate::net::Embodied>>,
    doors: Query<(Entity, &ObjectStore, &crate::net::NetEntity), With<Collider>>,
) {
    let ghost = mover.single().is_ok_and(|s| s.0.player_is_ghost());
    if !ghost {
        // Clear only when non-empty, so a living player's frames never trip change detection.
        if !exclusions.0.is_empty() {
            exclusions.0.clear();
        }
        return;
    }
    exclusions.0.clear();
    exclusions.0.extend(
        doors
            .iter()
            .filter(|(_, store, net)| ghost_passable(net.kind, store.0.gameobject_type_id()))
            .map(|(entity, _, _)| entity),
    );
}

/// Whether a ghost's mover trace drops this collider: a GameObject of type DOOR. The kind test
/// matters: an absent `GAMEOBJECT_TYPE_ID` reads `0`, DOOR, and a unit has no GameObject block.
fn ghost_passable(kind: benilla_protocol::EntityKind, type_id: i32) -> bool {
    kind == benilla_protocol::EntityKind::GameObject && type_id == GO_TYPE_DOOR
}

/// What the event scanner reads per object: its clock, its park state, and the frame its fired
/// keys resolve in ([`crate::creature_anim::EventFrame`]).
pub(crate) type ScannedGo = (
    Entity,
    &'static ModelAnimations,
    &'static AnimationPlayer,
    Has<benilla_world::rig_anim::AnimParked>,
    &'static GlobalTransform,
    Option<&'static benilla_world::rig_anim::RigPose>,
);

/// Fires the event keys an animated object's clip crossed this frame, at its place in the scene's
/// animate list ([`crate::scene_keys`]). The reference registers an event callback per family-A
/// object (vtable `+0x30`), the [`GoAnim`] population; [`crate::sound::gameobject`] routes
/// `$GO0..5`/`$GC0..3` to `GameObjectDisplayInfo.Sound[0..9]`. The bobber's Custom0 `$GC0` splash
/// plays beside the server's object-sound packet, so on vmangos it sounds twice, as in the
/// reference.
pub(crate) fn fire_go_keys(
    entity: Entity,
    anims: &ModelAnimations,
    player: &AnimationPlayer,
    frame: &crate::creature_anim::EventFrame<'_>,
    last: &mut crate::creature_anim::TrackMemory,
    out: &mut MessageWriter<AnimSoundEvent>,
) {
    let playing = anims
        .clips
        .iter()
        .filter_map(|c| player.animation(c.node).map(|a| (c, a.seek_time())))
        .min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((clip, cur)) = playing {
        if let Some(prev) = advance_track(last, entity, clip.node, cur) {
            scan_events(clip, entity, prev, cur, frame, out);
        }
    }
}

/// The sequence arm run inside its caller's step: the state path sets the sequence in the same call
/// that changes the state (`0x70d690` -> `0x70d510` -> `0x70d1e0`), so each caller group arms before
/// its slot ends. [`drive_go_anim`] acts only on a state it has not shown, so a second run is a no-op.
fn arm_go_sequences(world: &mut World) {
    if let Err(e) = world.run_system_cached(drive_go_anim) {
        warn!("go anim: the in-step arm did not run: {e}");
    }
}

/// The model-loaded leg's arm (`0x713f50`): the state at `0x714015`, then the deferred one-shot
/// at `0x71407a`.
fn arm_loaded_go(world: &mut World) {
    arm_go_sequences(world);
}

/// The packet handlers' legs, each inside its packet's handling at its place on the wire
/// (`0x401fd0`): behind the object layer's handlers, whose merge writes the edges the values leg
/// reads, and the spell go's, inside whose handling 12340 sets the open-lock state late
/// (`0x80f776`, after the loot open at `0x80f6a0`), as the game plugins add this plugin after the
/// net and spell plugins.
fn register_handlers(app: &mut App) {
    use crate::net::NetHandlerApp;
    use benilla_protocol::SessionEventKind as K;
    app.net_handler(K::ObjectCreate, on_create_state)
        .net_handler(K::ObjectValues, on_values_state)
        .net_handler(K::SpellGo, on_spell_go_lock)
        .net_handler(K::GameObjectCustomAnim, on_custom_anim)
        .net_handler(K::GameObjectDespawnAnim, on_despawn_anim)
        .net_handler(K::GameObjectResetState, on_reset_state);
}

/// Each state caller writes [`GoAnim::state`] in the slot of its 12340 call and the sequence arms
/// there; the event scanner reads what the arms settled in the render.
pub(crate) fn plugin(app: &mut App) {
    use crate::game_loop::WorldStep;
    register_handlers(app);
    app.add_message::<GoLidOpen>()
        .add_message::<GoCustomAnim>()
        .add_message::<GoResetState>()
        .add_message::<GoStateDispatch>()
        .add_systems(
            Update,
            (
                // A door's solid bit, set on the state change's path (`0x70d8d0` -> `0x70d510` at
                // `0x70d8da`), ahead of the movement idle that reads the door set; and the
                // despawn pin's release, which reads what the packets armed.
                (drive_go_collision, release_despawn_pin)
                    .in_set(crate::game_loop::NetStep::Handlers),
                // The model-loaded leg, where the model attaches in the objects' display.
                // The model-loaded leg's state set (`0x714015`) sets a door's solid bit
                // (`0x70d8ec`) ahead of the deferred one-shot (`0x71407a`).
                (
                    seed_go_state,
                    arm_spawn_anim,
                    arm_loaded_collision,
                    arm_loaded_go,
                )
                    .chain()
                    .after(crate::entities::EntityVisualsSet)
                    .in_set(GoLoadedSet)
                    .in_set(WorldStep::Objects),
            ),
        );
    // The completion and its re-arm, after the clocks' advance set the finished flags.
    app.add_systems(
        PostUpdate,
        (retire_transient_anim, drive_go_anim)
            .chain()
            .in_set(GoCompletion),
    );
    // In the movement idle (`0x6f1490`), ahead of the mover: `WorldCollision::cast_mover` reads the
    // set inside the player controller, and a later step would hand it the previous frame's doors.
    app.add_systems(
        crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Movement),
        publish_ghost_door_exclusions
            .in_set(WorldStage::Input)
            .before(crate::player::PlayerControlSet),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_world::model_fade::DespawnFade;

    /// An absent `GAMEOBJECT_TYPE_ID` reads `0`, DOOR, on every unit, so the kind must be checked.
    #[test]
    fn a_ghosts_trace_drops_doors_and_only_doors() {
        use benilla_protocol::EntityKind;

        assert!(
            ghost_passable(EntityKind::GameObject, 0),
            "a DOOR GameObject is what the reference's refuses to make a candidate"
        );
        assert!(
            !ghost_passable(EntityKind::GameObject, 1),
            "a BUTTON is not — it shares the state-driven collider lane, not this one; the \
             reference's predicate is an equality against 0"
        );
        assert!(
            !ghost_passable(EntityKind::Unit, 0),
            "and a UNIT reading type 0 is the absent field, not a door: units keep colliding"
        );
        assert!(
            !ghost_passable(EntityKind::Player, 0),
            "same for a player — the absent-field trap is not unit-specific"
        );
    }

    /// vmangos omits the zero field, so `None` is ACTIVE, open, for every door that spawns open.
    #[test]
    fn an_absent_wire_state_is_open_not_unknown() {
        assert!(!collider_is_solid(None), "absent == ACTIVE(0) == passable");
        assert!(!collider_is_solid(Some(GO_STATE_ACTIVE)));
        assert!(collider_is_solid(Some(GO_STATE_READY)));
        // ALTERNATIVE (destroyed) is passable too; only READY is solid.
        assert!(!collider_is_solid(Some(2)));
    }

    #[test]
    fn rest_poses_match_the_verified_table() {
        assert_eq!(rest_anim(1), Some(0x93)); // READY  → Closed
        assert_eq!(rest_anim(0), Some(0x95)); // ACTIVE → Opened (not the 0x94 Open motion)
        assert_eq!(rest_anim(2), Some(0x97)); // ALT    → Destroyed
        assert_eq!(rest_anim(7), None);
    }

    #[test]
    fn transitions_play_the_motion_then_settle() {
        assert!(matches!(resolve(Some(1), 0), Some(Play::Motion(0x94))));
        assert!(matches!(resolve(Some(0), 1), Some(Play::Motion(0x92))));
        // First sight snaps the rest pose: a door streamed in open must not swing.
        assert!(matches!(resolve(None, 0), Some(Play::Rest(0x95))));
        assert!(matches!(resolve(None, 1), Some(Play::Rest(0x93))));
        assert!(matches!(resolve(Some(2), 0), Some(Play::Rest(0x95))));
        // Destroy swings only from closed (the reference's condition is `OLD == 1`).
        assert!(matches!(resolve(Some(1), 2), Some(Play::Motion(0x96))));
        assert!(matches!(resolve(Some(0), 2), Some(Play::Rest(0x97))));
        assert!(matches!(resolve(Some(2), 1), Some(Play::Motion(0x98))));
    }

    /// The custom-anim handler; the bobber's bite, index 0 → 153, is the second sequence
    /// `G_FishingBobber.m2` authors.
    #[test]
    fn custom_anim_maps_the_wire_index_and_rejects_past_3() {
        assert_eq!(custom_anim_id(0), Some(153)); // Custom0, the bobber splash
        assert_eq!(custom_anim_id(1), Some(154));
        assert_eq!(custom_anim_id(2), Some(155));
        assert_eq!(custom_anim_id(3), Some(156));
        assert_eq!(custom_anim_id(4), None);
        assert_eq!(custom_anim_id(u32::MAX), None);
    }

    /// The delta [`step_clock`] uses next frame: with `TimePlugin` live a stalled frame would run
    /// a whole clip out in one step, so the test writes the clock.
    #[derive(Resource, Default)]
    struct NextStep(Option<Duration>);

    fn step_clock(mut time: ResMut<Time>, mut next: ResMut<NextStep>) {
        time.advance_by(next.0.take().unwrap_or(Duration::from_millis(1)));
    }

    /// Run one frame whose delta is exactly `ms`.
    fn advance(app: &mut App, ms: u64) {
        app.world_mut().resource_mut::<NextStep>().0 = Some(Duration::from_millis(ms));
        app.update();
    }

    /// `G_Crate01`'s door family as the asset has it (`benilla-formats/tests/m2_go_crate_lid.rs`):
    /// all four `flags` bit 0 clear, empty replay range; blend zeroed so an arm is a cut.
    const CRATE_FAMILY: [(u16, f32, u16); 4] = [
        (0x94, 0.666, 0),     // 148 Open: the lid sweeps 0° → 75°
        (0x95, 0.100, 0),     // 149 Opened: holds 75°
        (0x92, 0.667, 0),     // 146 Close: sweeps 75° → 0°
        (0x93, 0.167, 29491), // 147 Closed: holds 0° (the chain head, weighted like the traps')
    ];

    /// The crate's guid, a GameObject's.
    const CRATE: u64 = 0xF110_0000_0000_0E66;

    /// One GameObject with a crate's animation set, real `AnimationClip`s and graph, so Bevy's
    /// `advance_animations` ticks the completions [`retire_transient_anim`] watches.
    fn crate_app(extra_ids: &[(u16, f32, u16)]) -> (App, Entity) {
        crate_app_with(extra_ids, false)
    }

    /// [`crate_app`], with the completion and its re-arm where the scene's time advance calls them
    /// when `in_advance` (between the clocks' advance and the animate, [`GoCompletion`]), else in
    /// `Update` ahead of the next frame's advance.
    fn crate_app_with(extra_ids: &[(u16, f32, u16)], in_advance: bool) -> (App, Entity) {
        use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
        use bevy::animation::AnimationClip;

        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins.build().disable::<bevy::time::TimePlugin>(),
            AssetPlugin::default(),
            bevy::animation::AnimationPlugin,
        ));
        app.init_resource::<Time>();
        app.init_resource::<NextStep>();
        app.init_resource::<benilla_assets::AnimRng>();
        // Recorded in place of the audio consumer.
        app.add_message::<GoStateDispatch>();
        app.init_resource::<Dispatched>();
        app.init_resource::<GuidIndex>();
        app.add_systems(bevy::app::First, step_clock);
        if in_advance {
            app.add_systems(
                PostUpdate,
                (retire_transient_anim, drive_go_anim)
                    .chain()
                    .after(bevy::animation::transition::expire_completed_transitions),
            );
            app.add_systems(Update, (release_despawn_pin, record_dispatches).chain());
        } else {
            app.add_systems(
                Update,
                (
                    retire_transient_anim,
                    drive_go_anim,
                    release_despawn_pin,
                    record_dispatches,
                )
                    .chain(),
            );
        }

        let authored: Vec<(u16, f32, u16)> =
            CRATE_FAMILY.iter().chain(extra_ids).copied().collect();
        let handles: Vec<_> = authored
            .iter()
            .map(|&(_, dur, _)| {
                let mut c = AnimationClip::default();
                c.set_duration(dur);
                app.world_mut()
                    .resource_mut::<Assets<AnimationClip>>()
                    .add(c)
            })
            .collect();
        let (graph, nodes) = AnimationGraph::from_clips(handles);
        let graph = app
            .world_mut()
            .resource_mut::<Assets<AnimationGraph>>()
            .add(graph);

        let mut lookup = vec![0xffffu16; 160];
        for (slot, &(id, _, _)) in authored.iter().enumerate() {
            // `animationLookup` holds a chain's head: only the first slot claiming an id writes,
            // as the exporter bakes it.
            if lookup[id as usize] == 0xffff {
                lookup[id as usize] = slot as u16;
            }
        }
        let anims = ModelAnimations {
            graph: graph.clone(),
            clips: authored
                .iter()
                .zip(&nodes)
                .map(|(&(id, dur, frequency), &node)| benilla_assets::AnimClip {
                    anim_id: id,
                    seq_index: 0,
                    node,
                    // The crate's clips are bit-0-clear bands: the kernel loops them.
                    looping: true,
                    duration: dur,
                    move_speed: 0.0,
                    blend_time: 0.0,
                    bounds_center: Vec3::ZERO,
                    bounds_radius: 0.0,
                    bounds_min: Vec3::ZERO,
                    bounds_max: Vec3::ZERO,
                    events: Vec::new().into(),
                    arm_nodes: None,
                    upper_node: None,
                    frequency,
                    replay: (0, 0),
                    poses_bones: true,
                })
                .collect(),
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: lookup,
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        };
        // First sight is a closed chest, as it streams in.
        let go = app
            .world_mut()
            .spawn((
                anims,
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimationGraphHandle(graph),
                GoAnim {
                    state: Some(GO_STATE_READY),
                    ..Default::default()
                },
                ObjectStore(benilla_protocol::ObjectFields::default()),
                crate::net::Guid(CRATE),
            ))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(CRATE, go);
        (app, go)
    }

    /// Every [`GoStateDispatch`] the run produced, in order, in place of the audio consumer.
    #[derive(Resource, Default)]
    struct Dispatched(Vec<Entity>);

    fn record_dispatches(mut msgs: MessageReader<GoStateDispatch>, mut out: ResMut<Dispatched>) {
        out.0.extend(msgs.read().map(|d| d.0));
    }

    /// What the object is actually playing: the armed `AnimationData` id and its repeat mode.
    fn armed(app: &App, go: Entity) -> Option<(u16, RepeatAnimation)> {
        let e = app.world().entity(go);
        let node = e.get::<AnimationTransitions>()?.get_main_animation()?;
        let id = e
            .get::<ModelAnimations>()?
            .clips
            .iter()
            .find(|c| c.node == node)?
            .anim_id;
        Some((
            id,
            e.get::<AnimationPlayer>()?.animation(node)?.repeat_mode(),
        ))
    }

    /// The door family is `flags` bit 0 clear, so arming by the loop bit would swing Close for
    /// ever; the reference ends it at the window (slot 14: 4 Close → 1 Closed).
    #[test]
    fn the_looted_crate_settles_shut_instead_of_flapping_for_ever() {
        let (mut app, go) = crate_app(&[]);
        let state = |app: &mut App, s: u32| {
            app.world_mut()
                .entity_mut(go)
                .get_mut::<GoAnim>()
                .unwrap()
                .state = Some(s);
        };

        // Streamed in closed: the rest pose, snapped, one window that the reference re-arms at its
        // completion, so what must hold across windows is the armed id.
        app.update();
        assert_eq!(armed(&app, go), Some((0x93, RepeatAnimation::Never)));

        // The open-lock cast lands: the lid swings open, one window.
        state(&mut app, GO_STATE_ACTIVE);
        app.update();
        assert_eq!(
            armed(&app, go),
            Some((0x94, RepeatAnimation::Never)),
            "the Open motion is a transient substate — one window, whatever its loop bit says"
        );

        // At its window end the machine advances 2 Open → 3 Opened.
        advance(&mut app, 700);
        app.update();
        assert_eq!(
            armed(&app, go),
            Some((0x95, RepeatAnimation::Never)),
            "the completion advance settles the swing onto the Opened rest pose"
        );

        // The loot window closes (`CMSG_LOOT_RELEASE`): the lid swings shut, one window.
        state(&mut app, GO_STATE_READY);
        app.update();
        assert_eq!(armed(&app, go), Some((0x92, RepeatAnimation::Never)));

        // 4 Close → 1 Closed, and it stays there through the Closed pose's own re-arms.
        advance(&mut app, 700);
        app.update();
        assert_eq!(
            armed(&app, go),
            Some((0x93, RepeatAnimation::Never)),
            "the lid must settle on Closed"
        );
        for _ in 0..20 {
            advance(&mut app, 100);
            assert_eq!(
                armed(&app, go),
                Some((0x93, RepeatAnimation::Never)),
                "two seconds on — three Close windows — the crate is still shut"
            );
        }
    }

    /// The completion fires inside the time advance that ends the window (`0x82e790` at
    /// `0x8323dc`, called at `0x832415` from `0x81c9c0` at `0x79ac08`), and its re-arm is in
    /// before that paint's animate (`0x821a20` at `0x79ac13`): the frame whose advance ends Open
    /// already holds Opened, with no frame on the ended swing.
    #[test]
    fn the_completion_re_arms_in_the_advance_that_ends_the_window() {
        let (mut app, go) = crate_app_with(&[], true);
        app.update();
        app.world_mut()
            .entity_mut(go)
            .get_mut::<GoAnim>()
            .unwrap()
            .state = Some(GO_STATE_ACTIVE);
        app.update();
        app.update();
        assert_eq!(armed(&app, go), Some((0x94, RepeatAnimation::Never)));
        advance(&mut app, 700);
        assert_eq!(
            armed(&app, go),
            Some((0x95, RepeatAnimation::Never)),
            "the frame that ends Open re-arms Opened in its own advance"
        );
    }

    /// The completion's rest arm is a blend-0 cut inside the advance (`0x832415`), so the animate
    /// that follows (`0x821a20` at `0x79ac13`) poses Opened alone, not the ended Open beside it.
    #[test]
    fn the_completion_frame_poses_the_rest_arm_alone() {
        let (mut app, go) = crate_app_with(&[], true);
        app.update();
        app.world_mut()
            .entity_mut(go)
            .get_mut::<GoAnim>()
            .unwrap()
            .state = Some(GO_STATE_ACTIVE);
        app.update();
        app.update();
        advance(&mut app, 700);
        let e = app.world().entity(go);
        let anims = e.get::<ModelAnimations>().unwrap();
        let mut posed: Vec<(u16, f32)> = e
            .get::<AnimationPlayer>()
            .unwrap()
            .playing_animations()
            .filter(|(_, a)| a.weight() != 0.0)
            .filter_map(|(&n, a)| {
                let clip = anims.clips.iter().find(|c| c.node == n)?;
                Some((clip.anim_id, a.weight()))
            })
            .collect();
        posed.sort_by_key(|&(id, _)| id);
        assert_eq!(
            posed,
            vec![(0x95, 1.0)],
            "the evaluator after the completion sees Opened at full weight and nothing else"
        );
    }

    /// The arm rolls a variation, not the id's head; the loader seed takes 0. Onyxia's lava traps
    /// in small: a Closed chain weighted 29491 : 3276, rolled over many objects, whose second-take
    /// count must be neither 0 nor all, and near a tenth.
    #[test]
    fn the_arm_rolls_a_weighted_variation_not_the_head() {
        const N: usize = 400;
        let (mut app, go) = crate_app(&[(0x93, 0.866, 3276)]);
        let (anims, player, tr, graph) = {
            let e = app.world().entity(go);
            (
                e.get::<ModelAnimations>().unwrap().clone(),
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                e.get::<bevy::animation::graph::AnimationGraphHandle>()
                    .unwrap()
                    .clone(),
            )
        };
        let second = anims
            .clips
            .iter()
            .filter(|c| c.anim_id == 0x93)
            .nth(1)
            .expect("the chain's second take")
            .node;
        let mut gos = vec![go];
        for _ in 1..N {
            gos.push(
                app.world_mut()
                    .spawn((
                        anims.clone(),
                        player.clone(),
                        tr.clone(),
                        graph.clone(),
                        GoAnim {
                            state: Some(GO_STATE_READY),
                            ..Default::default()
                        },
                    ))
                    .id(),
            );
        }
        app.update();
        let rolled = gos
            .iter()
            .filter(|&&e| {
                app.world()
                    .entity(e)
                    .get::<AnimationPlayer>()
                    .unwrap()
                    .animation(second)
                    .is_some()
            })
            .count();
        assert!(
            rolled > 0,
            "not one of {N} arms reached the second take — the arm is taking the head, which is \
             the whole Onyxia lava-trap bug"
        );
        assert!(
            (N / 40..N / 4).contains(&rolled),
            "{rolled}/{N} on a 3276/32768 chain — the weighted walk is not weighting"
        );
    }

    /// The reference re-arms a rest pose every window, whatever its loop bit, with a fresh roll.
    #[test]
    fn a_rest_pose_re_arms_every_window_and_re_rolls_its_variation() {
        let (mut app, go) = crate_app(&[(0x93, 0.866, 3276)]);
        let nodes: Vec<_> = {
            let e = app.world().entity(go);
            e.get::<ModelAnimations>()
                .unwrap()
                .clips
                .iter()
                .filter(|c| c.anim_id == 0x93)
                .map(|c| c.node)
                .collect()
        };
        assert_eq!(nodes.len(), 2, "the chain is two takes");
        let mut seen = [0u32; 2];
        app.update();
        for _ in 0..300 {
            let player = app.world().entity(go).get::<AnimationPlayer>().unwrap();
            for (i, n) in nodes.iter().enumerate() {
                if player.animation(*n).is_some() {
                    seen[i] += 1;
                }
            }
            // Longer than either take's band, so whichever is armed completes and re-arms.
            advance(&mut app, 900);
        }
        assert!(
            seen[0] > 0 && seen[1] > 0,
            "over 300 windows the pose showed takes {seen:?} — a rest pose that never re-armed \
             would show exactly one, and Onyxia's floor would spurt once and go quiet"
        );
        // The pose itself never wanders off Closed: re-arming is not the substate advance.
        assert!(matches!(armed(&app, go), Some((0x93, _))));
    }

    /// A rest pose's re-arm is no dispatch (a brazier's `$GO2` `TorchLoop` hums on); a real
    /// state set and a Custom completion (`old == new`) are.
    #[test]
    fn only_a_state_change_and_a_custom_completion_re_enter_the_dispatch() {
        let (mut app, go) = crate_app(&[(153, 0.667, 0)]); // Custom0, which the crate authors
        app.update();
        let seen = |app: &App| app.world().resource::<Dispatched>().0.len();
        assert_eq!(seen(&app), 1, "the spawn's own SetGoState is a dispatch");

        // Fifty rest windows: the pose re-arms in each, and none may announce a dispatch.
        for _ in 0..50 {
            advance(&mut app, 200);
        }
        assert!(matches!(armed(&app, go), Some((0x93, _))), "still Closed");
        assert_eq!(seen(&app), 1, "a rest pose's own re-arm is not a dispatch");

        // A real SetGoState: the lid opens.
        app.world_mut()
            .entity_mut(go)
            .get_mut::<GoAnim>()
            .unwrap()
            .state = Some(GO_STATE_ACTIVE);
        app.update();
        assert_eq!(seen(&app), 2);
        // The Open motion settling onto Opened is slot 14's row, not the dispatch. Two ticks: one
        // runs the clip past its window, the next sees the finished flag.
        advance(&mut app, 700);
        app.update();
        assert_eq!(
            seen(&app),
            2,
            "a transition motion advancing to its rest pose does not re-enter the dispatch"
        );

        // A Custom0 block, whose completion does.
        app.world_mut()
            .entity_mut(go)
            .get_mut::<GoAnim>()
            .unwrap()
            .one_shot = Some(153);
        app.update();
        assert_eq!(seen(&app), 2, "arming a Custom is not itself a dispatch");
        advance(&mut app, 700);
        app.update();
        assert_eq!(seen(&app), 3, "its completion re-runs the machine");
        assert!(
            app.world()
                .resource::<Dispatched>()
                .0
                .iter()
                .all(|&e| e == go),
            "every dispatch names the object it ran on"
        );
    }

    /// The Custom channel shares the one transient slot (`[handler+0x10]`) with the motions.
    #[test]
    fn a_custom_block_still_runs_one_window_and_hands_back_to_the_state() {
        let (mut app, go) = crate_app(&[(153, 0.667, 0)]); // Custom0, which the crate authors
        app.update();
        assert_eq!(armed(&app, go), Some((0x93, RepeatAnimation::Never)));

        app.world_mut()
            .entity_mut(go)
            .get_mut::<GoAnim>()
            .unwrap()
            .one_shot = Some(153);
        app.update();
        assert_eq!(armed(&app, go), Some((153, RepeatAnimation::Never)));

        advance(&mut app, 700);
        app.update();
        assert_eq!(
            armed(&app, go),
            Some((0x93, RepeatAnimation::Never)),
            "one Custom window, then the state pose — never a churning loop"
        );
    }

    /// Our guid, the caster.
    const ME: u64 = 0x0000_0000_0000_0007;
    /// A chest whose guid carries template entry 123.
    const CHEST: u64 = 0xF110_0000_7B00_0001;
    /// Pick Lock: OPEN_LOCK on `LockType` 1.
    const PICK_LOCK: u32 = 1804;

    /// One chest with lock 5, whose skill slot for `LockType` 1 takes `action`; the go_anim handlers
    /// in the table, our guid set.
    fn lock_app(action: u32) -> (App, Entity) {
        use benilla_formats::{LockCatalog, LockSlot, OpenLock, SpellCatalog, SpellDisplay};
        use benilla_protocol::messages::ObjectType;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<GuidIndex>()
            .init_resource::<benilla_assets::AnimRng>()
            .add_message::<GoStateDispatch>()
            .add_message::<crate::net::FieldChanged>()
            .insert_resource(crate::net::SelfGuid(Some(ME)));
        register_handlers(&mut app);
        let pick = SpellDisplay {
            open_lock: Some(OpenLock {
                lock_type: 1,
                effect: 0,
            }),
            ..Default::default()
        };
        app.insert_resource(crate::ui_action::Spells {
            catalog: SpellCatalog::from_displays([(PICK_LOCK, pick)].into_iter().collect()),
            ..crate::ui_action::Spells::empty_for_tests()
        });
        let mut slots = [LockSlot::default(); benilla_formats::MAX_LOCK_SLOTS];
        slots[0] = LockSlot {
            key_type: benilla_formats::LOCK_KEY_SKILL,
            index: 1,
            skill: 0,
            action,
        };
        app.insert_resource(crate::go_templates::Locks(LockCatalog::from_rows([(
            5, slots,
        )])));
        let mut templates = crate::go_templates::GameObjectTemplates::default();
        let mut data = [0i32; 24];
        data[0] = 5;
        templates.insert(123, 3, 0, "Chest".into(), &data);
        app.insert_resource(templates);
        // A closed chest: state READY, type 3 in byte 1.
        let store = benilla_protocol::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1,
            GO_STATE_READY | (3 << 8),
        )])
        .into_created(ObjectType::GameObject);
        let chest = app
            .world_mut()
            .spawn((
                ObjectStore(store),
                GoAnim::seen_in(GO_STATE_READY),
                crate::net::Guid(CHEST),
            ))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(CHEST, chest);
        (app, chest)
    }

    /// `SMSG_SPELL_GO` of `spell_id` by `caster`, with `hits`.
    fn spell_go(caster: u64, spell_id: u32, hits: Vec<u64>) -> benilla_protocol::SessionEvent {
        benilla_protocol::SessionEvent::SpellGo {
            caster,
            cast_count: 0,
            spell_id,
            cast_flags: 0,
            server_time: 0,
            hits,
            misses: Vec::new(),
            reflects: Vec::new(),
            target: None,
            go_target: Some(CHEST),
            target_mask: 0,
            src: None,
            dest: None,
            ammo: None,
            item_caster: None,
            trajectory: None,
            dest_counter: 0,
            points: Vec::new(),
        }
    }

    /// One poll's packets in arrival order, each through its handlers: a values block merges into
    /// the chest's store with its edges first, as the object layer's handler does ahead of ours.
    fn poll(app: &mut App, chest: Entity, packets: Vec<benilla_protocol::SessionEvent>) {
        for ev in packets {
            if let benilla_protocol::SessionEvent::ObjectValues { fields, .. } = &ev {
                crate::net::apply_fields_for_test(app.world_mut(), chest, fields.clone());
            }
            crate::net::handlers::dispatch(app.world_mut(), vec![ev]);
        }
    }

    /// The chest's wire state set to `state` by a values block.
    fn values(state: u32) -> benilla_protocol::SessionEvent {
        benilla_protocol::SessionEvent::ObjectValues {
            guid: CHEST,
            fields: benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1,
                state | (3 << 8),
            )]),
        }
    }

    fn state_of(app: &App, chest: Entity) -> Option<u32> {
        app.world().get::<GoAnim>(chest).and_then(|g| g.state)
    }

    /// The packet handlers run in arrival order inside the poll (`0x401fd0`), each setting the state
    /// inside its call: our open-lock spell go (`0x80f776`) and a values block's state edge
    /// (`0x7110a4`) in one poll end on whichever came last.
    #[test]
    fn a_spell_go_and_a_values_update_in_one_poll_end_on_the_later_packets_state() {
        // The open, then the server's close: closed.
        let (mut app, chest) = lock_app(0);
        poll(
            &mut app,
            chest,
            vec![
                spell_go(ME, PICK_LOCK, vec![CHEST]),
                values(GO_STATE_ACTIVE),
                values(GO_STATE_READY),
            ],
        );
        assert_eq!(state_of(&app, chest), Some(GO_STATE_READY));

        // The server's close, then the open: open.
        let (mut app, chest) = lock_app(0);
        poll(
            &mut app,
            chest,
            vec![
                values(GO_STATE_ACTIVE),
                values(GO_STATE_READY),
                spell_go(ME, PICK_LOCK, vec![CHEST]),
            ],
        );
        assert_eq!(state_of(&app, chest), Some(GO_STATE_ACTIVE));
    }

    /// The open-lock leg (`0x80e1b0`) takes our own cast with one hit, and the matched slot's action
    /// picks the state: 0 and 1 open, 2 closes, anything else leaves it.
    #[test]
    fn an_open_lock_cast_sets_its_slots_action_only_for_our_single_hit_cast() {
        // (action, the state before, the state after)
        for (action, before, after) in [
            (0, GO_STATE_READY, GO_STATE_ACTIVE),
            (1, GO_STATE_READY, GO_STATE_ACTIVE),
            (2, GO_STATE_ACTIVE, GO_STATE_READY),
            (3, GO_STATE_ACTIVE, GO_STATE_ACTIVE),
        ] {
            let (mut app, chest) = lock_app(action);
            app.world_mut().get_mut::<GoAnim>(chest).unwrap().state = Some(before);
            poll(&mut app, chest, vec![spell_go(ME, PICK_LOCK, vec![CHEST])]);
            assert_eq!(state_of(&app, chest), Some(after), "action {action}");
        }
        let (mut app, chest) = lock_app(0);
        poll(
            &mut app,
            chest,
            vec![
                spell_go(0x0000_0000_0000_0008, PICK_LOCK, vec![CHEST]),
                spell_go(ME, PICK_LOCK, vec![CHEST, CHEST]),
                spell_go(ME, 133, vec![CHEST]),
            ],
        );
        assert_eq!(
            state_of(&app, chest),
            Some(GO_STATE_READY),
            "another's cast, two hits, or no OPEN_LOCK effect leave the chest shut"
        );
    }

    /// The values leg reads the edges the object layer's handler writes on the same packet, so on
    /// the built client it is registered after that handler on both kinds that merge fields; the
    /// open-lock leg follows the spell go's own handler.
    #[test]
    fn the_state_legs_follow_the_object_layers_merge_on_the_built_client() {
        use benilla_protocol::SessionEventKind as K;
        let app = crate::game_plugins::schedule_tests::headless_client();
        let table = app
            .world()
            .resource::<crate::net::handlers::NetHandlers>()
            .census();
        for (kind, theirs, ours) in [
            (K::ObjectValues, "::on_object_values", "::on_values_state"),
            (K::ObjectCreate, "::on_object_create", "::on_create_state"),
            (
                K::SpellGo,
                "::spell::net::on_spell_go",
                "::on_spell_go_lock",
            ),
        ] {
            let names = &table[&kind];
            let at = |n: &str| {
                names
                    .iter()
                    .position(|h| h.ends_with(n))
                    .unwrap_or_else(|| panic!("{n} handles {kind:?}: {names:?}"))
            };
            assert!(at(theirs) < at(ours), "{kind:?}: {names:?}");
        }
    }

    /// The reset-state opcode re-shows the descriptor's state over a client-side one; a create of
    /// update type 3 queues Spawn once.
    #[test]
    fn reset_state_reshows_the_wire_state_and_a_create2_queues_spawn() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<GuidIndex>()
            .init_resource::<benilla_assets::AnimRng>()
            .add_message::<GoStateDispatch>()
            .add_systems(Update, arm_spawn_anim);
        const LID: u64 = 0xF110_0000_0000_0001;
        let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1,
            GO_STATE_READY,
        )]));
        let lid = app
            .world_mut()
            .spawn((
                store,
                GoAnim {
                    state: Some(GO_STATE_ACTIVE),
                    ..Default::default()
                },
                crate::net::FreshSpawn,
            ))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(LID, lid);
        app.world_mut()
            .run_system_cached_with(
                on_reset_state,
                benilla_protocol::SessionEvent::GameObjectResetState { guid: LID },
            )
            .unwrap();
        assert_eq!(
            app.world().entity(lid).get::<GoAnim>().unwrap().state,
            Some(GO_STATE_READY),
            "inside the handler"
        );
        app.update();
        let go = app.world().entity(lid).get::<GoAnim>().unwrap();
        assert_eq!(go.state, Some(GO_STATE_READY), "the lid closes back");
        assert_eq!(go.one_shot, Some(ANIM_SPAWN));
        assert!(app
            .world()
            .entity(lid)
            .get::<crate::net::FreshSpawn>()
            .is_none());
    }

    /// A one-shot announced before the model is in waits in the one slot (`[GO+0x208]`) the
    /// create's Spawn pended in (`0x70c388`): a custom anim (`0x70bdf6`) and a despawn
    /// (`0x70bf30`) each overwrite it, and the load plays the last write (`0x71407a`).
    #[test]
    fn a_one_shot_before_the_model_is_in_plays_the_last_write_at_the_load() {
        const GO: u64 = 0xF110_0000_0000_0002;
        let run = |packets: &[benilla_protocol::SessionEvent]| -> Option<u16> {
            let mut app = App::new();
            app.add_plugins(MinimalPlugins)
                .init_resource::<GuidIndex>()
                .add_systems(Update, arm_spawn_anim);
            let e = app
                .world_mut()
                .spawn((
                    ObjectStore(benilla_protocol::ObjectFields::default()),
                    crate::net::FreshSpawn,
                ))
                .id();
            app.world_mut().resource_mut::<GuidIndex>().0.insert(GO, e);
            for ev in packets {
                let ev = ev.clone();
                match ev {
                    benilla_protocol::SessionEvent::GameObjectCustomAnim { .. } => {
                        app.world_mut().run_system_cached_with(on_custom_anim, ev)
                    }
                    _ => app.world_mut().run_system_cached_with(on_despawn_anim, ev),
                }
                .unwrap();
            }
            // The model's load.
            app.world_mut().entity_mut(e).insert(GoAnim::default());
            app.update();
            assert!(app.world().get::<DeferredOneShot>(e).is_none());
            app.world().get::<GoAnim>(e).unwrap().one_shot
        };
        let custom =
            |anim_id| benilla_protocol::SessionEvent::GameObjectCustomAnim { guid: GO, anim_id };
        let despawn = benilla_protocol::SessionEvent::GameObjectDespawnAnim { guid: GO };
        assert_eq!(run(&[]), Some(ANIM_SPAWN), "the create's Spawn alone");
        assert_eq!(run(&[custom(2)]), Some(155), "Custom2 over the Spawn");
        assert_eq!(run(&[despawn.clone(), custom(1)]), Some(154));
        assert_eq!(run(&[custom(1), despawn]), Some(ANIM_DESPAWN));
        assert_eq!(run(&[custom(4)]), Some(ANIM_SPAWN), "past 3 is rejected");
    }

    /// UBRS's Rookery Eggs: vmangos sends `SMSG_GAMEOBJECT_DESPAWN_ANIM` then `SMSG_DESTROY_OBJECT`
    /// in one tick, and the egg plays 157 Despawn (2.667 s on `G_DragonEggFreeze`) before it goes.
    #[test]
    fn an_announced_despawn_plays_its_window_before_the_object_pops() {
        let (mut app, go) = crate_app(&[(157, 2.667, 0)]);
        app.update();
        assert_eq!(armed(&app, go), Some((0x93, RepeatAnimation::Never)));

        // The wire pair, in the order vmangos sends it: the announcement plays in its handler, then
        // the destroy finds the object pinned.
        despawn_anim(app.world_mut(), CRATE);
        app.world_mut().entity_mut(go).insert(PendingDestroy);
        app.update();
        assert_eq!(
            armed(&app, go),
            Some((157, RepeatAnimation::Never)),
            "the announcement arms 157 Despawn for ONE window"
        );
        assert!(
            app.world().get::<crate::net::Guid>(go).is_some(),
            "the pin holds the OBJECT alive across its own destroy, not just its model"
        );

        advance(&mut app, 2700);
        app.update();
        assert!(
            app.world().get::<DespawnFade>(go).is_some(),
            "the window ended — the pin drops and the deferred destroy hands the model to the fade"
        );
        assert!(
            app.world().get::<crate::net::Guid>(go).is_none(),
            "…and the deferred destroy is the teardown: the object ends as the fade begins"
        );
        assert!(
            app.world().get::<PendingDestroy>(go).is_none(),
            "and the pin comes off with it, so the release stops re-arming the fade"
        );
    }

    /// A model without 157, or an object with no animation machine, never pins and goes straight
    /// to the fade: a looted chest such as the static `DeadmineCargoBoxes.m2`.
    #[test]
    fn an_unownable_despawn_anim_goes_straight_to_the_fade() {
        let (mut app, go) = crate_app(&[]); // the crate family only, no 157
        app.update();

        despawn_anim(app.world_mut(), CRATE);
        app.world_mut().entity_mut(go).insert(PendingDestroy);
        app.update();
        assert!(
            app.world().get::<DespawnFade>(go).is_some(),
            "nothing to play ⇒ the teardown fade, same frame — never a pop"
        );
    }

    /// `SendObjectDeSpawnAnim` is on `WorldObject`, and two vmangos boss scripts send it for
    /// living objects (Sapphiron for himself); only an arriving destroy marks [`PendingDestroy`].
    #[test]
    fn an_announcement_without_a_destroy_never_despawns_anything() {
        let (mut app, go) = crate_app(&[(157, 2.667, 0)]);
        app.update();

        despawn_anim(app.world_mut(), CRATE);
        app.update();
        assert_eq!(armed(&app, go), Some((157, RepeatAnimation::Never)));

        advance(&mut app, 2700);
        app.update();
        assert!(app.world().get_entity(go).is_ok(), "no destroy, no despawn");
        assert_eq!(
            armed(&app, go),
            Some((0x93, RepeatAnimation::Never)),
            "and the window hands back to the state pose, like any other one-shot"
        );
    }

    /// A `ModelAnimations` that owns exactly `ids`; only the lookup table matters to the remap.
    fn owning(ids: &[u16]) -> ModelAnimations {
        let hi = ids.iter().copied().max().unwrap_or(0) as usize;
        let mut lookup = vec![0xffffu16; hi + 1];
        for (slot, &id) in ids.iter().enumerate() {
            lookup[id as usize] = slot as u16;
        }
        ModelAnimations {
            graph: Handle::default(),
            clips: Vec::new(),
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: lookup,
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    #[test]
    fn an_owned_id_is_never_remapped() {
        let full = owning(&[146, 147, 148, 149]);
        for id in [146, 147, 148, 149] {
            assert_eq!(remap_missing(&full, id), (id, false));
        }
    }

    #[test]
    fn a_missing_rest_pose_freezes_the_neighbouring_motion() {
        // The Ahn'Qiraj gate roots own Stand and Open only: Open frozen at frame 0 is closed.
        let roots = owning(&[0, 148]);
        assert_eq!(remap_missing(&roots, 147), (148, true));
        // The mirror leg: only Close, frozen at frame 0, which is open.
        let no_open = owning(&[146]);
        assert_eq!(remap_missing(&no_open, 149), (146, true));
    }

    #[test]
    fn the_remap_falls_through_the_door_family_in_the_verified_order() {
        assert_eq!(remap_missing(&owning(&[148]), 146), (146, false));
        assert_eq!(remap_missing(&owning(&[147]), 146), (147, false));
        assert_eq!(remap_missing(&owning(&[146]), 147), (147, false));
        assert_eq!(remap_missing(&owning(&[0]), 147), (0, false));
        assert_eq!(remap_missing(&owning(&[146]), 148), (148, false));
        assert_eq!(remap_missing(&owning(&[150]), 148), (150, false));
        assert_eq!(remap_missing(&owning(&[0]), 148), (149, false));
        assert_eq!(remap_missing(&owning(&[0]), 149), (151, false));
    }

    /// Slot 14's table: rows 0 and 8..11 land, re-running the machine; motion rows advance and rest
    /// rows re-arm without it.
    #[test]
    fn only_spawn_and_the_custom_block_re_enter_the_state_dispatch() {
        for id in [145, 153, 154, 155, 156] {
            assert!(completion_redispatches(id), "substate id {id}");
        }
        // Motions, rest poses, and Despawn (157), whose substate 12 is past slot 14's `cmp 0xb`.
        for id in [146, 147, 148, 149, 150, 151, 152, 157] {
            assert!(!completion_redispatches(id), "substate id {id}");
        }
    }

    #[test]
    fn ids_outside_the_door_group_get_no_remap() {
        // `lea eax,[esi-0x92]; cmp eax,3; ja`: only 146..149 index the jump table.
        let none = owning(&[0]);
        for id in [145, 150, 151, 152, 157] {
            assert_eq!(remap_missing(&none, id), (id, false));
        }
    }

    #[test]
    fn ownership_reads_the_lookup_table_not_the_clip_list() {
        // `nAnimationLookup` stops just past a model's highest id; `clips` is empty, so a clip
        // scan would answer "owns nothing".
        let book = owning(&[146, 147, 148, 149]);
        assert!(book.owns(147) && !book.owns(0) && !book.owns(150));
    }

    /// A door whose model loads open is passable in the model load's own call (`0x714015` ->
    /// `0x70fcd0` -> `0x70d600`, the door's solid bit at `0x70d8ec`), not at the next state edge.
    #[test]
    fn a_door_that_loads_open_is_passable_when_its_collider_attaches() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_message::<crate::net::FieldChanged>()
            .add_systems(Update, arm_loaded_collision);
        let door = |state: u32| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1,
                state,
            )]))
        };
        let open = app
            .world_mut()
            .spawn((door(GO_STATE_ACTIVE), Collider::sphere(1.0)))
            .id();
        let shut = app
            .world_mut()
            .spawn((door(GO_STATE_READY), Collider::sphere(1.0)))
            .id();
        app.update();
        assert!(
            app.world().entity(open).contains::<ColliderDisabled>(),
            "an open door is passable the frame its collider attaches"
        );
        assert!(!app.world().entity(shut).contains::<ColliderDisabled>());
    }

    #[test]
    fn chest_animates_but_keeps_its_collider() {
        assert!(go_animates(3));
        assert!(!collision_follows_state(3));
        assert!(go_animates(0) && collision_follows_state(0));
        assert!(go_animates(1) && collision_follows_state(1));
    }

    #[test]
    fn the_type_gate_is_the_verified_census() {
        // The 20 family-A types (0x1c-byte handler, 36-slot vtable with the real arm).
        for t in [
            0, 1, 2, 3, 6, 8, 9, 10, 12, 16, 17, 18, 19, 23, 24, 26, 27, 28, 29, 30,
        ] {
            assert!(go_animates(t), "type {t} runs the machine");
        }
        // The 11 family-B types, whose vtable slots are the base's empty bodies.
        for t in [4, 5, 7, 11, 13, 14, 15, 20, 21, 22, 25] {
            assert!(!go_animates(t), "type {t} keeps the loader seed");
        }
        // Past the table: the unsigned `ja` default, no handler.
        assert!(!go_animates(31) && !go_animates(99));
        // TEXT (every book) and GOOBER.
        assert!(go_animates(9) && go_animates(10));
        // Type 0 is also what an absent type id reads as, so the default animates.
        assert!(go_animates(0));
    }
}
