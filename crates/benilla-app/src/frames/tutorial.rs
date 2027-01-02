//! The tutorial system behind the stock `TutorialFrame.xml`: two bit banks, the fire-once trigger,
//! the flag setter, the popup sound and the trigger sites.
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
//! and the controller's swim start once its commands apply ([`swim_start`]).

#[cfg(test)]
use benilla_ui::script::UiScript;

use bevy::prelude::*;

use benilla_ui::script::ScriptValue;

use crate::ui_host::script::live::UiEvents;
use benilla_session::net::{ClientCommand, EnteredWorldMessage, NetCommands};

/// The popup cue the trigger plays (`0x5308a5`).
const TUTORIAL_POPUP_SOUND: &str = "TutorialPopup";

/// The internal (0-based) ids of the sites this app produces, named by their published title;
/// the sites not built yet are #1617.
pub(crate) mod id {
    pub(crate) const QUESTGIVERS: u32 = 0x00;
    pub(crate) const MOVEMENT: u32 = 0x01;
    pub(crate) const CAMERAS: u32 = 0x02;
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

/// The world entry's tutorials (`0x528010`), in its order: Welcome (`0x52837d`), Movement
/// (`0x528384`), Cameras (`0x52838b`), then Questgivers (`0x528392`).
pub(crate) const WORLD_ENTER_TRIGGERS: [u32; 4] =
    [id::WELCOME, id::MOVEMENT, id::CAMERAS, id::QUESTGIVERS];

/// The world entry's tutorials at its step, after the release point's reset (`0x528378`).
pub(crate) fn queue_world_enter(ui: &mut UiEvents) {
    for id in WORLD_ENTER_TRIGGERS {
        queue_trigger(ui, id);
    }
}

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

/// The two banks and the completed list.
#[derive(Resource, Default)]
pub(crate) struct Tutorials {
    /// Bank A (`0xbd1ae0`): shown. `None` until the packet lands.
    fire_once: Option<Vec<u8>>,
    /// Bank B (`0xbd1af0`): flagged.
    acknowledged: Option<Vec<u8>>,
    /// `showTutorials` off: a trigger flags its tutorial seen, with no popup (`0x530871`).
    muted: bool,
    /// The completed list (`0xbd19f0`), `id + 1` each in completion order, sixty at most.
    completed: Vec<u32>,
}

impl Tutorials {
    /// Put a tutorial on the completed list, for a test of its save.
    #[cfg(test)]
    pub(crate) fn complete_for_test(&mut self, id: u32) {
        self.completed.push(id + 1);
    }

    /// `SMSG_TUTORIAL_FLAGS` (`0x530920`): both banks copied from the payload.
    pub(crate) fn apply_flags(&mut self, bytes: &[u8]) {
        self.fire_once = Some(bytes.to_vec());
        self.acknowledged = Some(bytes.to_vec());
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

    /// The flag setter (`0x530450`): bank B's bit gates (`0x530478`), both banks set, the completed
    /// list joined (`0x530492`); `true` when `CMSG_TUTORIAL_FLAG` goes out (`0x5304d3`). An absent
    /// bank B is a no-op here, where the reference dereferences it.
    fn flag(&mut self, id: u32) -> bool {
        let Some(bank_b) = self.acknowledged.as_mut() else {
            return false;
        };
        if bank_bit(bank_b, id) != Some(false) {
            return false;
        }
        set_bank_bit(bank_b, id);
        if let Some(bank_a) = self.fire_once.as_mut() {
            set_bank_bit(bank_a, id);
        }
        self.complete(id);
        true
    }

    /// `0x530100`: `id + 1` into the first empty slot unless already listed.
    fn complete(&mut self, id: u32) {
        if !self.completed.contains(&(id + 1)) && self.completed.len() < 60 {
            self.completed.push(id + 1);
        }
    }

    /// `ClearTutorials()` (`0x530510`): every bit of both banks set;
    /// `ResetTutorials()` (`0x530630`): every bit cleared and the completed list emptied.
    fn clear(&mut self, reset: bool) {
        let fill = if reset { 0 } else { 0xFF };
        for bank in [&mut self.fire_once, &mut self.acknowledged]
            .into_iter()
            .flatten()
        {
            bank.iter_mut().for_each(|b| *b = fill);
        }
        if reset {
            self.completed.clear();
            return;
        }
        // 0x530573-0x5305c6: ids 0..59 whose bank B bit is clear, every one without bank B
        // (0x53057b), join the completed list (0x5305a0-0x5305b9).
        for id in 0..60 {
            let flagged = self
                .acknowledged
                .as_deref()
                .is_some_and(|b| bank_bit(b, id) == Some(true));
            if !flagged {
                self.complete(id);
            }
        }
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

    /// `showTutorials` off, as its change callback leaves it.
    #[cfg(test)]
    pub(crate) fn mute_for_test(&mut self) {
        self.muted = true;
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
}

impl TutorialLive<'_> {
    /// The trigger's head (`0x530840`); the VM's trigger plays the cue of an owed event (`0x5308a5`).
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
            Head::Fire => true,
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
    let cue = benilla_ui::script::SoundRequest::KitName(TUTORIAL_POPUP_SOUND.to_string());
    crate::sound::ui::play_request(world, cue);
    let args = vec![ScriptValue::Int(i64::from(id) + 1)];
    crate::ui_host::script::live::with_live_world(world, |s| {
        s.fire_event("TUTORIAL_TRIGGER", args)
    });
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
    crate::ui_host::script::live::in_turn(world, move |w| trigger_now(w, id));
}

const PLAYER_FLAGS_RESTING: u32 = 0x20;

/// The player-flags watcher's resting arm (`0x6e1100`): the bit moved and now set triggers Resting
/// (`0x6e1115`), then Hearthstones (`0x6e111c`), at the handler's step.
pub(crate) fn player_flags_watch(old: u32, new: u32, ui: &mut UiEvents) {
    if (old ^ new) & PLAYER_FLAGS_RESTING != 0 && new & PLAYER_FLAGS_RESTING != 0 {
        queue_trigger(ui, id::RESTING);
        queue_trigger(ui, id::HEARTHSTONES);
    }
}

/// The rest state watcher's tutorial (`0x6da630`): its row for the new state (`0x6da686`), of which
/// only state 1 names one; past the rows (`0x6da66d`) and the others none (`0x6da690`).
pub(crate) fn rest_state_tutorial(state: u8) -> Option<u32> {
    (state == 1).then_some(id::RESTED)
}

/// The active mover's swim start (`0x721210`): Swimming (`0x72123a`), at the swim decision's step,
/// ahead of its usable update (`0x730de8`, `0x730f1e`).
pub(crate) fn swim_start(commands: &mut Commands) {
    commands.queue(|world: &mut World| {
        trigger_now(world, id::SWIMMING);
        crate::ui_host::script::live::fire_handler_events(world);
    });
}

/// The world-enter bring-up: the flags read at character select applied if there were any, ahead of
/// the entry's own triggers ([`queue_world_enter`]). With none the banks stand as they are: only
/// the packet (`0x530920`) and the verbs write them, and a server sends it once a connection.
fn on_world_enter(
    mut entered: MessageReader<EnteredWorldMessage>,
    mut tutorials: ResMut<Tutorials>,
    cvars: Option<Res<crate::runtime::cvars::Cvars>>,
) {
    for e in entered.read() {
        // `0x5303a0`: the completed list comes back out of `flaggedTutorials`.
        if let Some(value) = cvars.as_ref().and_then(|c| c.get("flaggedTutorials")) {
            tutorials.completed = benilla_ui::script::decode_tracked(value);
            tutorials.completed.truncate(60);
        }
        if let Some(bytes) = &e.tutorial_flags {
            tutorials.apply_flags(bytes);
        }
    }
}

/// The UI shutdown's save (`0x530300`): the list goes back into `flaggedTutorials`, ahead of the
/// CVar files.
pub(crate) fn save_flagged(world: &mut World) {
    let Some(list) = world
        .get_resource::<Tutorials>()
        .map(|t| benilla_ui::script::encode_tracked(&t.completed))
    else {
        return;
    };
    crate::runtime::cvars::set(world, "flaggedTutorials", &list);
}

pub(crate) struct TutorialPlugin;

impl Plugin for TutorialPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        app.add_observer(on_cvar);
        app.init_resource::<Tutorials>().add_systems(
            Update,
            // The banks stand before the entry's triggers run (`0x52837d`).
            // The world entry the poll's packet brings, after the glue's Enter World wrote
            // its CVar at the click, frames ahead of the entry.
            on_world_enter
                .after(benilla_session::char_select::RealmEntrySet)
                .in_set(crate::game_loop::NetStep::Handlers),
        );
    }
}

/// `showTutorials`' change callback.
fn on_cvar(ev: On<crate::runtime::cvars::CvarChanged>, mut tutorials: ResMut<Tutorials>) {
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

    /// The swim start's trigger (`0x72123a`) runs once the controller's commands apply: Swimming
    /// fires as 28.
    #[test]
    fn the_swim_start_triggers_swimming_when_its_commands_apply() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut w, _rx) = world_with_vm(id::SWIMMING);
        w.run_system_once(|mut commands: Commands| swim_start(&mut commands))
            .unwrap();
        assert_eq!(seen(&w), "28:nil:nil");
    }

    /// The resting arm (`0x6e1100`) on the bit moved and set: Resting, then Hearthstones; the rest
    /// state's rows (`0x6da686`) name Rested for state 1 alone.
    #[test]
    fn the_resting_bit_and_the_rest_state_name_their_tutorials() {
        let (mut w, _rx) = world_with_vm(id::RESTING);
        w.init_resource::<UiEvents>();
        for (old, new) in [(0, 0x20), (0x20, 0x20 | 0x10), (0x20, 0), (0x10, 0x30)] {
            let mut ui = w.resource_mut::<UiEvents>();
            player_flags_watch(old, new, &mut ui);
        }
        crate::ui_host::script::live::fire_handler_events(&mut w);
        assert_eq!(
            seen(&w),
            "30:nil:nil,31:1:nil",
            "Resting then Hearthstones, bank A set by the first; later rises shown already"
        );
        assert_eq!(rest_state_tutorial(1), Some(id::RESTED));
        for state in [0, 2, 3, 255] {
            assert_eq!(rest_state_tutorial(state), None);
        }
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

    /// Clear sets every bit of both banks (`0x53053c`, `0x530565`); Reset clears them and the
    /// completed list.
    #[test]
    fn clear_and_reset_write_both_banks() {
        let mut t = banked();
        assert!(t.flag(id::CHATTING));
        t.clear(false);
        let (a, b) = t.bits();
        assert!(a.unwrap().iter().all(|&x| x == 0xFF) && b.unwrap().iter().all(|&x| x == 0xFF));
        assert_eq!(
            t.completed,
            vec![id::CHATTING + 1],
            "with bank B held and now full, clear adds nothing"
        );
        t.clear(true);
        let (a, b) = t.bits();
        assert!(a.unwrap().iter().all(|&x| x == 0) && b.unwrap().iter().all(|&x| x == 0));
        assert!(t.completed.is_empty());
        assert_eq!(t.head(id::CHATTING), Head::Fire, "a reset bank fires again");
    }

    /// `0x53057b`: without bank B (no flags packet yet), clear walks ids 0..59 into the completed
    /// list after those already in it (`0x5305a0`-`0x5305b9`).
    #[test]
    fn clear_without_bank_b_completes_every_id() {
        let mut t = Tutorials {
            completed: vec![id::FRIENDS + 1],
            ..Tutorials::default()
        };
        t.clear(false);
        let mut want = vec![id::FRIENDS + 1];
        want.extend((1..=60).filter(|&n| n != id::FRIENDS + 1));
        assert_eq!(t.completed, want);
        t.clear(false);
        assert_eq!(
            t.completed.len(),
            60,
            "a second clear finds every id listed"
        );
    }

    /// The flags read at character select fill both banks at the world entry; a later entry on the
    /// same connection brings none and leaves both as they are.
    #[test]
    fn the_world_entry_applies_the_flags_and_keeps_the_banks_without_them() {
        let mut app = App::new();
        app.add_message::<EnteredWorldMessage>()
            .init_resource::<Tutorials>()
            .add_systems(Update, on_world_enter);
        let mut enter = |tutorial_flags: Option<Vec<u8>>| {
            app.world_mut()
                .write_message(EnteredWorldMessage { tutorial_flags });
            app.update();
            let (a, b) = app.world().resource::<Tutorials>().bits();
            (a.map(<[u8]>::to_vec), b.map(<[u8]>::to_vec))
        };
        assert_eq!(enter(None), (None, None), "no packet yet: no bank");
        let mut flags = vec![0u8; 32];
        flags[5] = 0x02; // Welcome
        let filled = (Some(flags.clone()), Some(flags.clone()));
        assert_eq!(enter(Some(flags)), filled);
        assert_eq!(enter(None), filled, "back in on the same connection");
    }

    /// The verbs read the banks at the call: a `/reload`'s fresh VM reads the same banks with
    /// nothing pushed (`0x5307a0`, `0x530700`).
    #[test]
    fn a_rebuilt_vm_reads_the_banks_at_the_call() {
        let (mut w, _rx) = world_with_vm(id::CHATTING);
        flag_now(&mut w, id::CHATTING);
        let read = |w: &mut World| {
            crate::ui_host::script::live::with_live_world(w, |s| {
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
        crate::frames::action::show_line_in_world(
            &mut w,
            "test",
            benilla_ui::frames::action::errors::UiError::key("ERR_INV_FULL"),
        );
        assert_eq!(seen(&w), "");
        crate::frames::action::show_line_in_world(
            &mut w,
            "test",
            benilla_ui::frames::action::errors::UiError::key("ERR_BAG_FULL"),
        );
        assert_eq!(seen(&w), "58:nil:nil");
    }

    /// The world entry triggers Welcome, Movement, Cameras, then Questgivers, each at once in its
    /// turn (`0x52837d`-`0x528393`); no input or timer is involved.
    #[test]
    fn the_world_entry_triggers_its_four_tutorials_in_order() {
        let (mut w, _rx) = world_with_vm(id::WELCOME);
        w.init_resource::<UiEvents>();
        queue_world_enter(&mut w.resource_mut::<UiEvents>());
        crate::ui_host::script::live::fire_handler_events(&mut w);
        let ids: Vec<String> = seen(&w)
            .split(',')
            .map(|e| e.split(':').next().unwrap_or_default().to_string())
            .collect();
        assert_eq!(ids, ["42", "2", "3", "1"]);
        queue_world_enter(&mut w.resource_mut::<UiEvents>());
        crate::ui_host::script::live::fire_handler_events(&mut w);
        assert_eq!(
            seen(&w).split(',').count(),
            4,
            "a second entry: bank A holds all four"
        );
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
