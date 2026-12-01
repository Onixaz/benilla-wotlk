//! The tutorial system behind the stock `TutorialFrame.xml`: two bit banks, the fire-once trigger,
//! the flag setter, the timers, the popup sound and the trigger sites.
//!
//! Both banks are filled from the same `SMSG_TUTORIAL_FLAGS` (`0x530920`); until it lands nothing
//! fires. Bank A (`0xbd1ae0`) is the shown bank: the trigger (`0x530840`) tests it, plays the
//! popup cue, fires `TUTORIAL_TRIGGER(id + 1)` and only then sets the bit; with `showTutorials`
//! off it sets the bit and flags the tutorial instead. Bank B (`0xbd1af0`) is the flagged bank:
//! the flag setter (`0x530450`) tests it, sets both banks, joins the completed list and sends
//! `CMSG_TUTORIAL_FLAG`. So A ⊇ B, and doing the thing suppresses its tutorial, account-wide.
//!
//! Every site triggers at its own step: a verb inside its call (the VM's trigger), a handler at
//! its step in its event queue ([`queue_trigger`]), an exclusive step at once ([`trigger_now`]),
//! and a system without the `World` once its commands apply ([`TutorialAsks`]).

#[cfg(test)]
use benilla_ui::script::UiScript;
use std::time::{Duration, Instant};

use bevy::prelude::*;

use benilla_ui::script::ScriptValue;

use crate::char_select::ClientState;
use crate::net::{ClientCommand, EnteredWorldMessage, NetCommands, ObjectStore, SelfPlayer};
use crate::player::Player;
use crate::ui_script::live::UiEvents;

/// The popup cue the trigger plays (`0x5308a5`).
const TUTORIAL_POPUP_SOUND: &str = "TutorialPopup";

/// The internal (0-based) ids of the sites this app produces, named by their published title.
pub(crate) mod id {
    pub(crate) const QUESTGIVERS: u32 = 0x00;
    pub(crate) const MOVEMENT: u32 = 0x01;
    pub(crate) const CAMERAS: u32 = 0x02;
    pub(crate) const TARGETING: u32 = 0x03;
    pub(crate) const LOOTING: u32 = 0x06;
    pub(crate) const BACKPACK: u32 = 0x07;
    pub(crate) const USING_ITEMS: u32 = 0x08;
    pub(crate) const BAGS: u32 = 0x09;
    pub(crate) const FOOD: u32 = 0x0a;
    pub(crate) const DRINK: u32 = 0x0b;
    pub(crate) const GROUPING: u32 = 0x11;
    pub(crate) const VENDORS: u32 = 0x13;
    pub(crate) const QUEST_LOG: u32 = 0x14;
    pub(crate) const FRIENDS: u32 = 0x15;
    pub(crate) const CHATTING: u32 = 0x16;
    pub(crate) const EQUIPPABLE_ITEMS: u32 = 0x17;
    pub(crate) const DEATH: u32 = 0x18;
    pub(crate) const RESTED: u32 = 0x19;
    pub(crate) const FATIGUE: u32 = 0x1a;
    pub(crate) const SWIMMING: u32 = 0x1b;
    pub(crate) const BREATH: u32 = 0x1c;
    pub(crate) const RESTING: u32 = 0x1d;
    pub(crate) const HEARTHSTONES: u32 = 0x1e;
    pub(crate) const PVP_COMBAT: u32 = 0x1f;
    /// The questgiver turn-in verbs' tutorial (`0x58ccea`, `0x58cf74`, `0x58d00b`).
    pub(crate) const QUEST_TURN_IN: u32 = 0x21;
    pub(crate) const TRAVEL: u32 = 0x22;
    pub(crate) const GROUPS: u32 = 0x26;
    /// Raised with [`GROUPS`] when an accepted quest's type is 1 (`0x6df448`).
    pub(crate) const GROUP_QUEST: u32 = 0x28;
    pub(crate) const WELCOME: u32 = 0x29;
    pub(crate) const RANGED_WEAPONS: u32 = 0x2b;
    pub(crate) const RAID_GROUPS: u32 = 0x2d;
    pub(crate) const BATTLEGROUND_QUEUE: u32 = 0x2f;
    pub(crate) const PORT_TO_BATTLEGROUND: u32 = 0x30;
    pub(crate) const KEYRINGS: u32 = 0x31;
    /// The player joins a threat list, warning on, at level 14 or more (`0x52b370`).
    pub(crate) const THREAT: u32 = 0x35;
    /// A critter joins its companion list (`0x542751`).
    pub(crate) const COMPANION_CRITTER: u32 = 0x33;
    /// A mount joins its companion list (`0x54275a`).
    pub(crate) const COMPANION_MOUNT: u32 = 0x34;
    /// The bag-full line is displayed (`0x52170c`).
    pub(crate) const BAG_FULL: u32 = 0x39;
}

/// The level-gated arm of the `SMSG_LEVELUP_INFO` handler (`0x6e35d2`): in the handler's own
/// order, each fires when the packet's level is at least its threshold.
const LEVEL_TRIGGERS: [(u32, u32); 9] = [
    (2, 0x36),
    (4, 0x0d),
    (6, 0x16),
    (7, 0x15),
    (7, 0x25),
    (8, 0x20),
    (10, 0x0c),
    (12, 0x26),
    (15, 0x32),
];

/// The tutorials a level-up packet for `level` triggers, in the handler's order.
pub(crate) fn level_triggers(level: u32) -> impl Iterator<Item = u32> {
    LEVEL_TRIGGERS
        .into_iter()
        .filter(move |&(threshold, _)| level >= threshold)
        .map(|(_, id)| id)
}

/// The Targeting popup's delay at its one site.
pub(crate) const TARGETING_DELAY_MS: u32 = 10_000;

/// The Movement popup's silence window, taken as 90 s after world enter with no movement input;
/// what the stamp holds is untraced.
const MOVEMENT_SILENCE: Duration = Duration::from_millis(90_000);

/// A bank bit, byte-wise: the client's `id >> 5` dword indexing on little-endian dwords.
fn bank_bit(bank: &[u8], id: u32) -> Option<bool> {
    bank.get((id >> 3) as usize)
        .map(|b| b & (1 << (id & 7)) != 0)
}

fn set_bank_bit(bank: &mut [u8], id: u32) {
    if let Some(b) = bank.get_mut((id >> 3) as usize) {
        *b |= 1 << (id & 7);
    }
}

/// What the trigger's head (`0x530840`) leaves its caller to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Head {
    /// No bank, or the bit already set: nothing.
    Nothing,
    /// The cue and the event are owed, then bank A's bit.
    Fire,
    /// `showTutorials` off: the bit set and the tutorial flagged; `true` when the flag sends.
    Flagged(bool),
}

/// The two banks, the timers and the completed list.
#[derive(Resource, Default)]
pub(crate) struct Tutorials {
    /// Bank A (`0xbd1ae0`): shown. `None` until the packet lands.
    fire_once: Option<Vec<u8>>,
    /// Bank B (`0xbd1af0`): flagged.
    acknowledged: Option<Vec<u8>>,
    /// The delayed triggers (`TUTORIALTIMER` nodes): `(id, due)`.
    timers: Vec<(u32, Instant)>,
    /// `showTutorials` off: a trigger flags its tutorial seen, with no popup (`0x530871`).
    muted: bool,
    /// The completed list (`0xbd19f0`), `id + 1` each in completion order, sixty at most.
    completed: Vec<u32>,
}

impl Tutorials {
    /// `SMSG_TUTORIAL_FLAGS` (`0x530920`): both banks copied from the payload.
    pub(crate) fn apply_flags(&mut self, bytes: &[u8]) {
        self.fire_once = Some(bytes.to_vec());
        self.acknowledged = Some(bytes.to_vec());
    }

    /// The bring-up: both banks zeroed if present (the bit count stays).
    fn world_enter(&mut self) {
        for bank in [&mut self.fire_once, &mut self.acknowledged]
            .into_iter()
            .flatten()
        {
            bank.iter_mut().for_each(|b| *b = 0);
        }
    }

    /// The teardown: every pending timer flushed.
    fn world_leave(&mut self) {
        self.timers.clear();
    }

    /// The trigger's head (`0x530840`): no bank A, or its bit set (or past the bank), is nothing
    /// (`0x53084a`, `0x53086f`); off, the bit is set and the tutorial flagged (`0x530889`).
    fn head(&mut self, id: u32) -> Head {
        let Some(bank) = self.fire_once.as_mut() else {
            return Head::Nothing;
        };
        if bank_bit(bank, id) != Some(false) {
            return Head::Nothing;
        }
        if !self.muted {
            return Head::Fire;
        }
        set_bank_bit(bank, id);
        Head::Flagged(self.flag(id))
    }

    /// Bank A's bit, set once the trigger's event has fired (`0x5308c5`).
    fn set_shown(&mut self, id: u32) {
        if let Some(bank) = self.fire_once.as_mut() {
            set_bank_bit(bank, id);
        }
    }

    /// A delayed trigger: bank A's bit taken now and the publish held until due.
    fn trigger_later(&mut self, id: u32, delay_ms: u32, now: Instant) {
        let Some(bank) = self.fire_once.as_mut() else {
            return;
        };
        if bank_bit(bank, id) != Some(false) {
            return;
        }
        set_bank_bit(bank, id);
        self.timers
            .push((id, now + Duration::from_millis(u64::from(delay_ms))));
    }

    /// The flag setter (`0x530450`): bank B's bit gates (`0x530478`), both banks set, the completed
    /// list joined (`0x530492`); `true` when `CMSG_TUTORIAL_FLAG` goes out (`0x5304d3`). An absent
    /// bank B is a no-op here, where the reference dereferences it. The id's timer is cancelled.
    fn flag(&mut self, id: u32) -> bool {
        let Some(bank_b) = self.acknowledged.as_mut() else {
            return false;
        };
        if bank_bit(bank_b, id) != Some(false) {
            return false;
        }
        self.timers.retain(|(t, _)| *t != id);
        set_bank_bit(bank_b, id);
        if let Some(bank_a) = self.fire_once.as_mut() {
            set_bank_bit(bank_a, id);
        }
        // `0x530100`: the first empty slot unless already listed.
        if !self.completed.contains(&(id + 1)) && self.completed.len() < 60 {
            self.completed.push(id + 1);
        }
        true
    }

    /// `ClearTutorials()` (`0x530510`): every bit of both banks set and the timers flushed;
    /// `ResetTutorials()` (`0x530630`): every bit cleared and the completed list emptied.
    fn clear(&mut self, reset: bool) {
        if !reset {
            self.timers.clear();
        }
        let fill = if reset { 0 } else { 0xFF };
        for bank in [&mut self.fire_once, &mut self.acknowledged]
            .into_iter()
            .flatten()
        {
            bank.iter_mut().for_each(|b| *b = fill);
        }
        if reset {
            self.completed.clear();
        }
    }

    /// The tutorial timer tick: every due node, in arm order.
    fn due(&mut self, now: Instant) -> Vec<u32> {
        let mut due = Vec::new();
        self.timers.retain(|&(id, at)| {
            if at <= now {
                due.push(id);
                false
            } else {
                true
            }
        });
        due
    }

    /// Bank B's bit (`0x5222b0`); false before the packet lands.
    pub(crate) fn is_flagged(&self, id: u32) -> bool {
        self.acknowledged
            .as_deref()
            .and_then(|b| bank_bit(b, id))
            .unwrap_or(false)
    }

    /// Any bit of bank A (`0x530700`).
    fn any_shown(&self) -> bool {
        self.fire_once
            .as_deref()
            .is_some_and(|b| b.iter().any(|&x| x != 0))
    }

    /// Both banks held and clear, as the flags packet leaves them for a new character.
    #[cfg(test)]
    pub(crate) fn banked_for_test() -> Self {
        let mut t = Self::default();
        t.apply_flags(&[0u8; 32]);
        t
    }

    /// Bank A's set ids in id order, then bank A cleared.
    #[cfg(test)]
    pub(crate) fn take_shown_for_test(&mut self) -> Vec<u32> {
        let Some(bank) = self.fire_once.as_mut() else {
            return Vec::new();
        };
        let ids = (0..bank.len() as u32 * 8)
            .filter(|&id| bank_bit(bank, id) == Some(true))
            .collect();
        bank.iter_mut().for_each(|b| *b = 0);
        ids
    }

    #[cfg(test)]
    fn bits(&self) -> (Option<&[u8]>, Option<&[u8]>) {
        (self.fire_once.as_deref(), self.acknowledged.as_deref())
    }
}

/// `CMSG_TUTORIAL_FLAG` with the 0-based id (`0x5304be`).
fn send_flag(net: Option<&NetCommands>, id: u32) {
    if let Some(net) = net {
        let _ = net.0.send(ClientCommand::TutorialFlag { id });
    }
}

/// What the tutorial verbs read and write at their call.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct TutorialLive<'w> {
    tutorials: Option<ResMut<'w, Tutorials>>,
    sounds: Option<ResMut<'w, crate::sound::MessageSounds>>,
}

impl TutorialLive<'_> {
    /// The trigger's head (`0x530840`); the cue plays as the event is owed (`0x5308a5`).
    pub(crate) fn trigger_head(&mut self, id: u32, net: Option<&NetCommands>) -> bool {
        let Some(tutorials) = self.tutorials.as_mut() else {
            return false;
        };
        match tutorials.head(id) {
            Head::Nothing => false,
            Head::Flagged(sent) => {
                if sent {
                    send_flag(net, id);
                }
                false
            }
            Head::Fire => {
                if let Some(sounds) = self.sounds.as_mut() {
                    sounds.push_cue(TUTORIAL_POPUP_SOUND);
                }
                true
            }
        }
    }

    pub(crate) fn set_shown(&mut self, id: u32) {
        if let Some(t) = self.tutorials.as_mut() {
            t.set_shown(id);
        }
    }

    /// `FlagTutorial`'s setter (`0x530450`).
    pub(crate) fn flag(&mut self, id: u32, net: Option<&NetCommands>) {
        if self.tutorials.as_mut().is_some_and(|t| t.flag(id)) {
            send_flag(net, id);
        }
    }

    /// `ClearTutorials` and `ResetTutorials`, each sending its empty packet (`0x5305f6`,
    /// `0x5306c4`).
    pub(crate) fn clear(&mut self, reset: bool, net: Option<&NetCommands>) {
        if let Some(t) = self.tutorials.as_mut() {
            t.clear(reset);
        }
        if let Some(net) = net {
            let _ = net.0.send(if reset {
                ClientCommand::TutorialReset
            } else {
                ClientCommand::TutorialClear
            });
        }
    }

    pub(crate) fn flagged(&self, id: u32) -> bool {
        self.tutorials.as_ref().is_some_and(|t| t.is_flagged(id))
    }

    pub(crate) fn any_shown(&self) -> bool {
        self.tutorials.as_ref().is_some_and(|t| t.any_shown())
    }

    pub(crate) fn completed(&self) -> Vec<u32> {
        self.tutorials
            .as_ref()
            .map(|t| t.completed.clone())
            .unwrap_or_default()
    }
}

/// The trigger (`0x530840`) at an exclusive step with no call into Lua running: the head, the cue,
/// `TUTORIAL_TRIGGER(id + 1)` with the `World` lent (`0x5308b8`), then bank A's bit (`0x5308c5`).
pub(crate) fn trigger_now(world: &mut World, id: u32) {
    let owed = {
        let Some(mut tutorials) = world.get_resource_mut::<Tutorials>() else {
            return;
        };
        match tutorials.head(id) {
            Head::Nothing => false,
            Head::Flagged(sent) => {
                if sent {
                    send_flag(world.get_resource::<NetCommands>(), id);
                }
                false
            }
            Head::Fire => true,
        }
    };
    if owed {
        publish(world, id);
        if let Some(mut tutorials) = world.get_resource_mut::<Tutorials>() {
            tutorials.set_shown(id);
        }
    }
}

/// The popup cue (`0x5308a5`) and `TUTORIAL_TRIGGER(id + 1)` (`0x5308b8`), with the `World` lent.
fn publish(world: &mut World, id: u32) {
    if let Some(mut sounds) = world.get_resource_mut::<crate::sound::MessageSounds>() {
        sounds.push_cue(TUTORIAL_POPUP_SOUND);
    }
    let args = vec![ScriptValue::Int(i64::from(id) + 1)];
    crate::ui_script::live::with_live_world(world, |s| s.fire_event("TUTORIAL_TRIGGER", args));
}

/// The flag setter (`0x530450`) at an exclusive step: no event, so at once.
pub(crate) fn flag_now(world: &mut World, id: u32) {
    let sent = world
        .get_resource_mut::<Tutorials>()
        .is_some_and(|mut t| t.flag(id));
    if sent {
        send_flag(world.get_resource::<NetCommands>(), id);
    }
}

/// The trigger at the caller's step in its event queue: a handler's, or a raise turn's.
pub(crate) fn queue_trigger(ui: &mut UiEvents, id: u32) {
    ui.world(move |world| trigger_now(world, id));
}

/// The trigger at its caller's step (`0x530840`): in turn after the events queued so far, or now
/// with no event queue.
pub(crate) fn trigger_at_step(world: &mut World, id: u32) {
    crate::ui_script::live::in_turn(world, move |w| trigger_now(w, id));
}

/// The sites in systems that hold no `World`: each trigger and flag at the system's step, once its
/// commands apply, ahead of anything a later system raises.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct TutorialAsks<'w, 's> {
    ecs: Commands<'w, 's>,
}

impl TutorialAsks<'_, '_> {
    /// The trigger (`0x530840`).
    pub(crate) fn trigger(&mut self, id: u32) {
        self.ecs
            .queue(move |world: &mut World| trigger_now(world, id));
    }

    /// The flag setter (`0x530450`).
    pub(crate) fn flag(&mut self, id: u32) {
        self.ecs.queue(move |world: &mut World| flag_now(world, id));
    }

    /// A delayed trigger, held by the tutorial timers.
    pub(crate) fn trigger_later(&mut self, id: u32, delay_ms: u32) {
        self.ecs.queue(move |world: &mut World| {
            if let Some(mut t) = world.get_resource_mut::<Tutorials>() {
                t.trigger_later(id, delay_ms, Instant::now());
            }
        });
    }
}

/// The tutorial timers' tick: each due node publishes as an immediate trigger does, its bank A
/// bit taken when it was armed; with `showTutorials` off it is flagged instead (`0x530871`).
fn tick_tutorial_timers(world: &mut World) {
    let due = match world.get_resource_mut::<Tutorials>() {
        Some(mut t) if !t.timers.is_empty() => t.due(Instant::now()),
        _ => return,
    };
    for id in due {
        if world.resource::<Tutorials>().muted {
            flag_now(world, id);
        } else {
            publish(world, id);
        }
    }
}

/// The self descriptor's last-seen fields, for the edge-triggered sites: the ghost flag, the
/// resting flag, the PvP flag, the rest state.
#[derive(Default)]
struct SelfWatch {
    player_flags: Option<u32>,
    unit_flags: Option<u32>,
    rest_state: Option<u8>,
    swimming: Option<bool>,
}

const PLAYER_FLAGS_GHOST: u32 = 0x10;
const PLAYER_FLAGS_RESTING: u32 = 0x20;
const UNIT_FLAG_PVP_ATTACKABLE: u32 = 0x1000;

/// The self descriptor's edge sites: the ghost and resting flags, the PvP flag, the rested table's one live row, and the mover entering water. Each
/// fires on a change, never on the login descriptor; the bring-up resets the memory.
fn watch_self(
    self_q: Query<&ObjectStore, With<SelfPlayer>>,
    player: Res<Player>,
    mut cascade: ResMut<WorldEnterCascade>,
    mut watch: Local<SelfWatch>,
    mut asks: TutorialAsks,
) {
    if std::mem::take(&mut cascade.reset_watch) {
        *watch = SelfWatch::default();
    }
    // The first sight of each field arms silently.
    if let Ok(store) = self_q.single() {
        let player_flags = store.0.player_flags();
        let unit_flags = store.0.unit_flags();
        let rest_state = store.0.player_rest_state();
        if let Some(prev) = watch.player_flags {
            let rose = |bit: u32| prev & bit == 0 && player_flags & bit != 0;
            if rose(PLAYER_FLAGS_GHOST) {
                asks.trigger(id::DEATH);
            }
            if rose(PLAYER_FLAGS_RESTING) {
                asks.trigger(id::RESTING);
            }
        }
        if let Some(prev) = watch.unit_flags {
            if prev & UNIT_FLAG_PVP_ATTACKABLE == 0 && unit_flags & UNIT_FLAG_PVP_ATTACKABLE != 0 {
                asks.trigger(id::PVP_COMBAT);
            }
        }
        if let (Some(prev), Some(new)) = (watch.rest_state, rest_state) {
            // Only rest state 1 names a tutorial; the other rows carry the sentinel.
            if new != prev && new == 1 {
                asks.trigger(id::RESTED);
            }
        }
        watch.player_flags = Some(player_flags);
        watch.unit_flags = Some(unit_flags);
        watch.rest_state = rest_state;
    }
    if let Some(prev) = watch.swimming {
        if !prev && player.swimming {
            asks.trigger(id::SWIMMING);
        }
    }
    watch.swimming = Some(player.swimming);
}

/// The world-enter bring-up: the banks zeroed, then the bank captured during the login handshake
/// applied if there was one.
fn on_world_enter(
    mut entered: MessageReader<EnteredWorldMessage>,
    mut tutorials: ResMut<Tutorials>,
    mut cascade: ResMut<WorldEnterCascade>,
    cvars: Option<Res<crate::cvars::Cvars>>,
) {
    for e in entered.read() {
        tutorials.world_enter();
        // `0x5303a0`: the completed list comes back out of `flaggedTutorials`.
        if let Some(value) = cvars.as_ref().and_then(|c| c.get("flaggedTutorials")) {
            tutorials.completed = benilla_ui::script::decode_tracked(value);
            tutorials.completed.truncate(60);
        }
        if let Some(bytes) = &e.tutorial_flags {
            tutorials.apply_flags(bytes);
        }
        cascade.armed = true;
        cascade.entered_at = Some(Instant::now());
        cascade.moved = false;
        cascade.reset_watch = true;
    }
}

/// The reference enter-world cascade's two unconditional triggers, Welcome then Questgivers, once
/// per world session when the local player exists; and the Movement popup's silence window.
#[derive(Resource, Default)]
pub(crate) struct WorldEnterCascade {
    armed: bool,
    entered_at: Option<Instant>,
    /// A movement input happened this session (the Movement auto-acknowledge site).
    pub(crate) moved: bool,
    /// The descriptor watcher's memory is owed a reset (a new world session).
    reset_watch: bool,
}

fn run_world_enter_cascade(
    mut cascade: ResMut<WorldEnterCascade>,
    self_q: Query<(), With<SelfPlayer>>,
    mut asks: TutorialAsks,
) {
    if cascade.armed && !self_q.is_empty() {
        cascade.armed = false;
        asks.trigger(id::WELCOME);
        asks.trigger(id::QUESTGIVERS);
    }
    if let Some(at) = cascade.entered_at {
        if !cascade.moved && Instant::now().duration_since(at) >= MOVEMENT_SILENCE {
            cascade.entered_at = None;
            asks.trigger(id::MOVEMENT);
        }
    }
}

/// The world-input sites, bundled for the controller: a movement input flags Movement and arms
/// the 10 s Targeting popup; a mouse-look flags Cameras.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct InputHooks<'w, 's> {
    asks: TutorialAsks<'w, 's>,
    /// Optional, so a controller test's partial app runs without the tutorial plugin; with no
    /// banks the asks do nothing.
    cascade: Option<ResMut<'w, WorldEnterCascade>>,
}

impl InputHooks<'_, '_> {
    /// A movement input this frame (`test ecx,0x1030`, taken as the forward and side axes).
    pub(crate) fn moved(&mut self) {
        if let Some(c) = self.cascade.as_mut() {
            c.moved = true;
        }
        self.asks.flag(id::MOVEMENT);
        self.asks.trigger_later(id::TARGETING, TARGETING_DELAY_MS);
    }

    /// A mouse-look this frame (`[ebp+8] & 3`, the two buttons).
    pub(crate) fn mouselooked(&mut self) {
        self.asks.flag(id::CAMERAS);
    }
}

/// The group turning raid (Raid Groups, taken as the raid-type edge); the vendor's open triggers
/// Vendors itself (`0x584537`), the taxi map's Travel (`0x593792`), and the trainer list flags
/// nothing (`0x596450`).
#[derive(Default)]
struct WindowWatch {
    raid: Option<bool>,
}

fn watch_windows(
    group: Res<crate::ui_party::GroupState>,
    mut watch: Local<WindowWatch>,
    mut asks: TutorialAsks,
) {
    let raid = group.in_group && group.group_type == crate::ui_party::GROUPTYPE_RAID;
    if raid && watch.raid == Some(false) {
        asks.trigger(id::RAID_GROUPS);
    }
    watch.raid = Some(raid);
}

fn on_world_leave(
    mut tutorials: ResMut<Tutorials>,
    mut cascade: ResMut<WorldEnterCascade>,
    cvars: Option<ResMut<crate::cvars::Cvars>>,
) {
    tutorials.world_leave();
    // `0x530300`: the list goes back into `flaggedTutorials`.
    if let Some(mut cvars) = cvars {
        cvars.set(
            "flaggedTutorials",
            &benilla_ui::script::encode_tracked(&tutorials.completed),
        );
    }
    cascade.armed = false;
    cascade.entered_at = None;
}

pub(crate) struct TutorialPlugin;

impl Plugin for TutorialPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        app.add_observer(on_cvar);
        app.init_resource::<Tutorials>()
            .init_resource::<WorldEnterCascade>()
            .add_systems(
                Update,
                (
                    on_world_enter.before(run_world_enter_cascade),
                    run_world_enter_cascade,
                    watch_windows,
                    watch_self.after(on_world_enter),
                    // The timer tick, with the `World` lent to its events.
                    tick_tutorial_timers.in_set(crate::ui_script::UiDrain),
                ),
            )
            .add_systems(OnExit(ClientState::InWorld), on_world_leave);
    }
}

/// `showTutorials`' change callback.
fn on_cvar(ev: On<crate::cvars::CvarChanged>, mut tutorials: ResMut<Tutorials>) {
    if ev.is("showTutorials") {
        tutorials.muted = !ev.flag();
    }
}

/// The tutorial flags' packet handler.
mod net {
    use benilla_protocol::{SessionEvent, SessionEventKind};
    use bevy::prelude::*;

    use super::Tutorials;
    use crate::net::NetHandlerApp;

    /// Register the handler, from [`super::TutorialPlugin`].
    pub(super) fn register(app: &mut App) {
        app.net_handler(SessionEventKind::TutorialFlags, on_flags);
    }

    fn on_flags(In(ev): In<SessionEvent>, mut tutorials: ResMut<Tutorials>) {
        if let SessionEvent::TutorialFlags(bytes) = ev {
            tutorials.apply_flags(&bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn banked() -> Tutorials {
        let mut t = Tutorials::default();
        t.apply_flags(&[0u8; 32]);
        t
    }

    /// A world with the banks, the wire and a VM logging `TUTORIAL_TRIGGER` with the flagged bit
    /// of `probe` at each.
    fn world_with_vm(probe: u32) -> (World, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut w = World::new();
        w.insert_resource(banked());
        w.insert_resource(NetCommands(tx));
        w.init_resource::<crate::sound::MessageSounds>();
        let script = UiScript::new().unwrap();
        script
            .run(&format!(
                "SEEN = {{}} local f = CreateFrame('Frame') f:RegisterEvent('TUTORIAL_TRIGGER')
                 f:SetScript('OnEvent', function(_, e, n) SEEN[#SEEN + 1] = n .. ':' .. \
                 tostring(CanResetTutorials()) .. ':' .. tostring(IsTutorialFlagged({})) end)",
                probe + 1
            ))
            .unwrap();
        w.insert_non_send_resource(script);
        (w, rx)
    }

    fn seen(w: &World) -> String {
        w.non_send_resource::<UiScript>()
            .eval("return table.concat(SEEN, ',')")
            .unwrap()
    }

    /// No bank: silent. A clear bit: the event fires before bank A's bit (`0x5308b8`,
    /// `0x5308c5`), bank B untouched, nothing sent. Twice: once.
    #[test]
    fn the_trigger_fires_once_then_marks_bank_a_and_never_sends() {
        let (mut w, rx) = world_with_vm(id::WELCOME);
        w.remove_resource::<Tutorials>();
        w.init_resource::<Tutorials>();
        trigger_now(&mut w, id::WELCOME);
        assert_eq!(seen(&w), "", "no bank yet: silent");
        w.insert_resource(banked());
        trigger_now(&mut w, id::WELCOME);
        trigger_now(&mut w, id::WELCOME);
        assert_eq!(
            seen(&w),
            "42:nil:nil",
            "published as id + 1, once, bank A still clear at the event"
        );
        let (a, b) = w.resource::<Tutorials>().bits();
        assert_eq!(bank_bit(a.unwrap(), id::WELCOME), Some(true));
        assert_eq!(bank_bit(b.unwrap(), id::WELCOME), Some(false));
        assert!(rx.try_iter().next().is_none(), "the trigger sends nothing");
        trigger_now(&mut w, 300);
        assert_eq!(seen(&w), "42:nil:nil", "past the bank: a no-op");
    }

    /// `showTutorials` off (`0x530871`): a trigger shows nothing and flags the tutorial seen, sent
    /// once, so turning the option back on does not replay it.
    #[test]
    fn a_muted_trigger_flags_its_tutorial_instead_of_showing_it() {
        let (mut w, rx) = world_with_vm(id::WELCOME);
        w.resource_mut::<Tutorials>().muted = true;
        trigger_now(&mut w, id::WELCOME);
        assert_eq!(seen(&w), "", "no popup");
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(matches!(
            sent.as_slice(),
            [ClientCommand::TutorialFlag { id: id::WELCOME }]
        ));
        let (a, b) = w.resource::<Tutorials>().bits();
        assert_eq!(bank_bit(a.unwrap(), id::WELCOME), Some(true));
        assert_eq!(bank_bit(b.unwrap(), id::WELCOME), Some(true));
        w.resource_mut::<Tutorials>().muted = false;
        trigger_now(&mut w, id::WELCOME);
        assert_eq!(seen(&w), "", "already seen");
    }

    /// The delayed leg holds the id until due; a flag cancels it.
    #[test]
    fn a_delayed_trigger_waits_and_a_flag_cancels_it() {
        let now = Instant::now();
        let mut t = banked();
        t.trigger_later(id::TARGETING, TARGETING_DELAY_MS, now);
        assert!(
            t.due(now + Duration::from_millis(9_999)).is_empty(),
            "not yet"
        );
        assert_eq!(
            t.due(now + Duration::from_millis(10_000)),
            vec![id::TARGETING]
        );

        let mut t = banked();
        t.trigger_later(id::TARGETING, TARGETING_DELAY_MS, now);
        assert!(t.flag(id::TARGETING));
        assert!(
            t.due(now + Duration::from_millis(20_000)).is_empty(),
            "the flag cancelled the timer"
        );
    }

    /// The flag setter (`0x530450`): bank B gates, both banks set, one send; a second is silent;
    /// absent bank B is a no-op.
    #[test]
    fn the_flag_sets_both_banks_and_sends_once() {
        let mut t = Tutorials::default();
        assert!(!t.flag(id::CHATTING), "no bank: nothing");
        let mut t = banked();
        assert!(t.flag(id::CHATTING));
        assert!(!t.flag(id::CHATTING));
        let (a, b) = t.bits();
        assert_eq!(bank_bit(a.unwrap(), id::CHATTING), Some(true));
        assert_eq!(bank_bit(b.unwrap(), id::CHATTING), Some(true));
        assert_eq!(t.completed, vec![id::CHATTING + 1]);
        // Flagged first: the later trigger is silent (A ⊇ B).
        assert_eq!(t.head(id::CHATTING), Head::Nothing);
    }

    /// Clear sets every bit and flushes the timers; Reset clears every bit and keeps them.
    #[test]
    fn clear_and_reset_write_both_banks() {
        let now = Instant::now();
        let mut t = banked();
        t.trigger_later(id::TARGETING, TARGETING_DELAY_MS, now);
        t.clear(false);
        assert!(t.timers.is_empty(), "clear flushes the timers");
        let (a, b) = t.bits();
        assert!(a.unwrap().iter().all(|&x| x == 0xFF) && b.unwrap().iter().all(|&x| x == 0xFF));
        t.clear(true);
        t.trigger_later(id::TARGETING, TARGETING_DELAY_MS, now);
        assert_eq!(
            t.timers.len(),
            1,
            "a cleared bank lets the trigger through again"
        );
        t.clear(true);
        assert_eq!(t.timers.len(), 1, "reset does NOT flush the timers");
        let (a, b) = t.bits();
        assert!(a.unwrap().iter().all(|&x| x == 0) && b.unwrap().iter().all(|&x| x == 0));
    }

    /// World enter zeroes present banks and keeps their size; the packet fills both.
    #[test]
    fn world_enter_zeroes_and_the_packet_fills() {
        let mut t = Tutorials::default();
        t.world_enter();
        assert!(t.fire_once.is_none(), "no bank: nothing to zero");
        t.apply_flags(&[0xFFu8; 4]);
        t.world_enter();
        let (a, b) = t.bits();
        assert_eq!(a.unwrap(), &[0u8; 4]);
        assert_eq!(b.unwrap(), &[0u8; 4]);
        assert_eq!(bank_bit(a.unwrap(), 31), Some(false));
        assert_eq!(bank_bit(a.unwrap(), 32), None, "past a 4-byte bank");
    }

    /// The verbs read the banks at the call: a `/reload`'s fresh VM reads the same banks with
    /// nothing pushed (`0x5307a0`, `0x530700`).
    #[test]
    fn a_rebuilt_vm_reads_the_banks_at_the_call() {
        let (mut w, _rx) = world_with_vm(id::CHATTING);
        flag_now(&mut w, id::CHATTING);
        let read = |w: &mut World| {
            crate::ui_script::live::with_live_world(w, |s| {
                s.eval::<String>(&format!(
                    "return tostring(IsTutorialFlagged({})) .. tostring(CanResetTutorials())",
                    id::CHATTING + 1
                ))
                .unwrap()
            })
            .unwrap()
        };
        assert_eq!(read(&mut w), "11");
        w.insert_non_send_resource(UiScript::new().unwrap());
        assert_eq!(read(&mut w), "11", "a fresh VM reads the same banks");
    }

    /// The bag-full line's display triggers tutorial `0x39` at its head (`0x52170c`); another
    /// message triggers none.
    #[test]
    fn a_displayed_bag_full_line_triggers_its_tutorial() {
        let (mut w, _rx) = world_with_vm(id::BAG_FULL);
        w.init_resource::<UiEvents>();
        w.non_send_resource::<UiScript>()
            .run("ERR_BAG_FULL = 'That bag is full.' ERR_INV_FULL = 'Inventory is full.'")
            .unwrap();
        crate::ui_action::show_line_in_world(
            &mut w,
            "test",
            crate::ui_action::UiError::key("ERR_INV_FULL"),
        );
        assert_eq!(seen(&w), "");
        crate::ui_action::show_line_in_world(
            &mut w,
            "test",
            crate::ui_action::UiError::key("ERR_BAG_FULL"),
        );
        crate::ui_script::raises::fire_raises(&mut w);
        assert_eq!(seen(&w), "58:nil:nil");
    }

    /// The level-up packet's tutorials: every threshold at or below the level, in order.
    #[test]
    fn level_up_tutorials_follow_the_12340_thresholds() {
        assert_eq!(level_triggers(1).count(), 0);
        assert_eq!(level_triggers(2).collect::<Vec<_>>(), [0x36]);
        assert_eq!(
            level_triggers(10).collect::<Vec<_>>(),
            [0x36, 0x0d, 0x16, 0x15, 0x25, 0x20, 0x0c]
        );
        assert_eq!(level_triggers(80).count(), 9);
    }
}
