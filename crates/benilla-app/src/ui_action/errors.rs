//! The UI error line's resolvers and display ([`show_one`], [`show_in_turn`]). Cast failures
//! resolve in [`super::cast_fail`] and show through `super::cast_refusal`.

use benilla_ui::messages::MessageRecord;
use benilla_ui::script::{ScriptValue, UiScript};
use bevy::prelude::*;

use crate::spell::validator::MountedGate;
use crate::ui_items::{count_of, InventoryScope};
use benilla_session::net::ObjectStore;

/// One cast failure. `arg` fills the message's `%s`; the reference raises its local refusals
/// with none, except the crowd-control `0x8d`, which names the blocking aura's `SpellMechanic.dbc`
/// id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CastFail {
    pub spell_id: u32,
    pub reason: u8,
    pub arg: Option<u32>,
    /// The second argument word, which only the player's `0x97` and `0x90` arms read.
    pub arg2: Option<u32>,
    /// Whose refusal this is, which picks the reference's message table ([`Caster`]).
    pub caster: Caster,
    /// A retry after the item template landed (the `0x78`/`0x5c` cache miss). The reference's first
    /// pass exits past both the line and the log; its retry, the cache callback, calls the error
    /// display directly and never the combat log, so a redisplay is not logged.
    pub redisplay: bool,
    /// The casting item of an item use, the pending record's caster (`0x80624d`), which `0xb6` names (`0x808a0a`).
    pub item: Option<u64>,
}

/// Who failed to cast, which picks the reference's handler: `SMSG_CAST_RESULT` and
/// `SMSG_PET_CAST_FAILED` land in separate handlers, each with its own reason-to-errorId map; the
/// rest of [`super::cast_fail::cast_fail_text`] is shared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Caster {
    /// Ours: `SMSG_CAST_RESULT` and every local refusal.
    #[default]
    Player,
    /// The pet's or the charm's: `SMSG_PET_CAST_FAILED` only.
    Pet,
}

impl CastFail {
    /// A client-local refusal, with no argument word; always the player's, since the server
    /// decides every pet refusal.
    pub(crate) const fn local(spell_id: u32, reason: u8) -> Self {
        Self {
            spell_id,
            reason,
            arg: None,
            arg2: None,
            caster: Caster::Player,
            redisplay: false,
            item: None,
        }
    }

    /// The same entry, marked as a [`Self::redisplay`].
    pub(crate) const fn requeued(self) -> Self {
        Self {
            redisplay: true,
            ..self
        }
    }
}

/// Where a message shows: the `kind` field (`+0x04`) of the reference's message record, read from
/// the catalog ([`benilla_ui::messages`]).
pub(crate) use benilla_ui::messages::MsgKind;

/// One argText argument; the list is ordered and mixed because a template's specifiers are:
/// `ERR_USE_LOCKED_WITH_SPELL_KNOWN_SI` takes a string then an integer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FillArg {
    S(String),
    D(i64),
    /// A GlobalStrings key whose text fills a `%s`, as the VM's string lookup (`0x819d40`) reads
    /// it; a missing key shows the key itself.
    Global(String),
    /// Milliseconds that fill a `%s` as the rounded-up `INT_SPELL_DURATION` string (`0x61a9e0`).
    Duration(u64),
    /// The unit name's text for a unit it cannot name, filling a `%s` (`0x72a24d`-`0x72a267`): the
    /// engine's lookup of `UNKNOWNOBJECT`, else "Unknown Being" when that reads empty.
    UnknownBeing,
    /// The by-guid name's text for an object it cannot name, filling a `%s` (`0x74d8ef`-`0x74d90b`):
    /// the same lookup, else "UKNOWNOBJECT" when that reads empty.
    UnknownObject,
}

/// One error-display message, whatever its surface: a GlobalStrings key and the argText the
/// reference pushes after the id, at most three strings. Extra arguments are ignored and a starved
/// specifier shows verbatim, as the reference's printf does, so a short list is passed short.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UiError {
    pub key: &'static str,
    pub args: Vec<FillArg>,
}

impl UiError {
    /// A message with no arguments.
    pub(crate) fn key(key: &'static str) -> Self {
        Self {
            key,
            args: Vec::new(),
        }
    }

    /// One string, the `_S` family.
    pub(crate) fn s(key: &'static str, s: impl Into<String>) -> Self {
        Self {
            key,
            args: vec![FillArg::S(s.into())],
        }
    }

    /// Several strings in push order, the `_SS`/`_SSS` family.
    pub(crate) fn strings(key: &'static str, args: &[&str]) -> Self {
        Self {
            key,
            args: args.iter().map(|s| FillArg::S((*s).to_string())).collect(),
        }
    }

    /// A mixed list, for a template whose specifiers are not all `%s`.
    pub(crate) fn args(key: &'static str, args: Vec<FillArg>) -> Self {
        Self { key, args }
    }

    /// The first string argument.
    #[cfg(test)]
    pub(crate) fn arg_s(&self) -> Option<&str> {
        self.args.iter().find_map(|a| match a {
            FillArg::S(s) => Some(s.as_str()),
            FillArg::D(_)
            | FillArg::Global(_)
            | FillArg::Duration(_)
            | FillArg::UnknownBeing
            | FillArg::UnknownObject => None,
        })
    }

    /// The first integer argument.
    #[cfg(test)]
    pub(crate) fn arg_d(&self) -> Option<i64> {
        self.args.iter().find_map(|a| match a {
            FillArg::D(d) => Some(*d),
            FillArg::S(_)
            | FillArg::Global(_)
            | FillArg::Duration(_)
            | FillArg::UnknownBeing
            | FillArg::UnknownObject => None,
        })
    }
}

/// Where a line that arrives already resolved shows, with no key and no catalog record: the reference's message sink called as `(text, flag)` without the error display, flag 1 firing `UI_ERROR_MESSAGE` and 0 `UI_INFO_MESSAGE`, in the caller's turn. `SMSG_NOTIFICATION` passes 1, `SMSG_AREA_TRIGGER_MESSAGE` passes 0.
pub(crate) trait TextSink {
    fn text_line(&mut self, kind: MsgKind, text: String);
}

/// A handler's resolved line: a step in its turn, in order with its events.
impl TextSink for crate::ui_script::live::UiEvents {
    fn text_line(&mut self, kind: MsgKind, text: String) {
        self.world(move |world| show_text_in_world(world, kind, text));
    }
}

/// A test's record of the resolved lines, in order.
#[cfg(test)]
impl TextSink for Vec<(String, MsgKind)> {
    fn text_line(&mut self, kind: MsgKind, text: String) {
        self.push((text, kind));
    }
}

/// Show a resolved line now with the `World` lent: no record, so no sound; a chat line is added on the system type.
pub(crate) fn show_text_in_world(world: &mut World, kind: MsgKind, text: String) {
    let event = match kind {
        MsgKind::Error => "UI_ERROR_MESSAGE",
        MsgKind::Info => "UI_INFO_MESSAGE",
        MsgKind::Chat => return crate::ui_chat::add_chat_line_now(world, 0, text),
    };
    crate::ui_script::live::with_live_world(world, |script| {
        script.fire_event(event, vec![ScriptValue::Str(text)]);
    });
}

/// Resolve a [`UiError`] to its text, the template filled in push order. Deviation: an absent or
/// empty result shows nothing, where the reference shows an empty line (it never tests the string),
/// because a blank line is worse than none; only a chain missing a stock key reaches it.
pub(crate) fn ui_error_text(e: &UiError, get: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let globals: Vec<Option<String>> = e
        .args
        .iter()
        .map(|a| match a {
            FillArg::Global(key) => Some(get(key).unwrap_or_else(|| key.clone())),
            FillArg::Duration(ms) => Some(
                benilla_ui::strings::duration(*ms, "INT_SPELL_DURATION", true, get)
                    .unwrap_or_default(),
            ),
            FillArg::UnknownBeing => Some(
                benilla_ui::strings::engine_lookup("UNKNOWNOBJECT", get)
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| benilla_ui::script::UNKNOWN_BEING.to_owned()),
            ),
            FillArg::UnknownObject => Some(
                benilla_ui::strings::engine_lookup("UNKNOWNOBJECT", get)
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| benilla_ui::script::UKNOWNOBJECT.to_owned()),
            ),
            FillArg::S(_) | FillArg::D(_) => None,
        })
        .collect();
    let args: Vec<benilla_ui::strings::Arg<'_>> = e
        .args
        .iter()
        .zip(&globals)
        .map(|(a, text)| match a {
            FillArg::S(s) => benilla_ui::strings::Arg::S(s),
            FillArg::D(d) => benilla_ui::strings::Arg::D(*d),
            FillArg::Global(_)
            | FillArg::Duration(_)
            | FillArg::UnknownBeing
            | FillArg::UnknownObject => {
                benilla_ui::strings::Arg::S(text.as_deref().unwrap_or_default())
            }
        })
        .collect();
    let text = benilla_ui::strings::fill(&get(e.key)?, &args);
    (!text.is_empty()).then_some(text)
}

/// One resolved line: its text, its surface, and its catalog record, whose sound fields
/// (`+0x08`/`+0x0c`) the error display reads with the kind (`+0x04`).
pub(crate) struct Shown {
    record: Option<&'static MessageRecord>,
    kind: MsgKind,
    text: String,
}

impl Shown {
    /// A catalog message by GlobalStrings key, the reference's error display by id: its record
    /// gives the surface and the sound. A key with no row cannot occur in the reference, where a
    /// message is an index, so it warns and falls back to a silent [`MsgKind::Error`]; the warning
    /// is the only check on keys the source walk for `ERR_` literals cannot see.
    pub(crate) fn keyed(key: &str, text: String) -> Self {
        let record = benilla_ui::messages::by_key(key);
        if record.is_none() {
            warn!("message {key:?} is not a catalog row — surface and sound are a guess");
        }
        Self {
            record,
            kind: record.map_or(MsgKind::Error, |r| r.kind),
            text,
        }
    }

    /// A line with no catalog row, the wire's own text ([`TextSink`]), which reaches the sink
    /// without a record and so makes no sound.
    #[cfg(test)]
    pub(crate) fn unkeyed(kind: MsgKind, text: String) -> Self {
        Self {
            record: None,
            kind,
            text,
        }
    }
}

/// The one sink for a resolved line (`0x5216f0`): its row's sound played, then shown on its [`MsgKind`]'s surface, a [`MsgKind::Chat`] line on its row's chat type (26 `CHAT_MSG_SKILL`, else `CHAT_MSG_SYSTEM`); `who` tags the debug line.
pub(super) fn show_one(script: &mut UiScript, who: &str, Shown { record, kind, text }: Shown) {
    debug!("{who}: message ({kind:?}) {text:?}");
    // The bag-full row (message 11) triggers its tutorial first (`0x52170c`).
    if record.is_some_and(|r| r.id == 0xb) {
        script.trigger_tutorial(crate::tutorial::id::BAG_FULL);
    }
    // The row's speech or kit plays in the display call, ahead of its event (`0x52172d`, `0x521765`).
    if let Some(record) = record {
        script.play_line_sound(record.key);
    }
    match kind {
        // The display's chat arm on its row's chat type, through the chat add in the caller's turn (`0x521814` -> `0x509dd0`).
        MsgKind::Chat => {
            script.add_chat_text(record.map_or(0, |r| r.chat_type), text);
        }
        MsgKind::Info => {
            script.fire_event("UI_INFO_MESSAGE", vec![ScriptValue::Str(text)]);
        }
        MsgKind::Error => {
            script.fire_event("UI_ERROR_MESSAGE", vec![ScriptValue::Str(text)]);
        }
    }
}

/// Show a handler's line in turn with its events, as the message display fires synchronously (`0x5216f0`: `0x521863`, `0x52188a`).
pub(crate) fn show_in_turn(
    ui: &mut crate::ui_script::live::UiEvents,
    who: &'static str,
    line: UiError,
) {
    #[cfg(test)]
    LINES_IN_TURN.with(|lines| lines.borrow_mut().push(line.clone()));
    ui.world(move |world| show_line_in_world(world, who, line));
}

/// [`show_in_turn`], then `then` in the same step: a handler's writes after its line, which its
/// listeners read before them (`0x5216f0` returns before the handler goes on).
pub(crate) fn show_in_turn_then(
    ui: &mut crate::ui_script::live::UiEvents,
    who: &'static str,
    line: UiError,
    then: impl FnOnce(&mut World) + Send + Sync + 'static,
) {
    #[cfg(test)]
    LINES_IN_TURN.with(|lines| lines.borrow_mut().push(line.clone()));
    ui.world(move |world| {
        show_line_in_world(world, who, line);
        // The line's chat add and its event run before the handler goes on (`0x52183c`).
        crate::ui_script::live::fire_handler_events(world);
        then(world);
    });
}

#[cfg(test)]
thread_local! {
    /// Every line [`show_in_turn`] queued on this thread, for the handlers' tests.
    static LINES_IN_TURN: std::cell::RefCell<Vec<UiError>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The lines [`show_in_turn`] queued on this thread since the last take, in order.
#[cfg(test)]
pub(crate) fn take_lines_in_turn() -> Vec<UiError> {
    LINES_IN_TURN.with(|lines| std::mem::take(&mut *lines.borrow_mut()))
}

/// Show `line` now from a step over the `World`, which holds the VM.
pub(crate) fn show_line_in_world(world: &mut World, who: &'static str, line: UiError) {
    let Some(mut vm) = world
        .get_non_send_resource::<UiScript>()
        .map(UiScript::share)
    else {
        return;
    };
    show_line_with_vm(world, &mut vm, who, line);
}

/// [`show_line_in_world`] on `vm`, the calling VM's handle: a verb's line shown inside its call
/// whether or not the `World` holds the VM, which the world-entry load holds outside it
/// (`0x5216f0`: `0x52183c`, `0x521863`, `0x52188a`).
pub(crate) fn show_line_with_vm(
    world: &mut World,
    vm: &mut UiScript,
    who: &'static str,
    line: UiError,
) {
    let Some(shown) = ui_error_text(&line, &|key| vm.lua().globals().get::<String>(key).ok())
        .map(|t| Shown::keyed(line.key, t))
    else {
        return;
    };
    show_at_step(world, vm, who, shown);
}

/// Show a resolved line at an exclusive step: the display with the `World` lent, so its row's sound
/// plays and its listeners run before the step goes on (`0x5216f0`: `0x52172d`, `0x52183c`, `0x521863`).
pub(crate) fn show_at_step(world: &mut World, vm: &mut UiScript, who: &'static str, shown: Shown) {
    crate::ui_script::safe_world::lend_to(world, vm, |s| show_one(s, who, shown));
}

/// A custom spell-failed line shown on its own (`0x7fef10`): `SPELL_FAILED_CUSTOM_ERROR_<id>` through the message display on row `0x30` (`0x7fef51` -> `0x5216f0`), past the cast-failed display and its repeat test (`0x808200`).
pub(crate) fn show_custom_fail_in_world(world: &mut World, who: &'static str, id: i32) {
    let Some(mut vm) = world
        .get_non_send_resource::<UiScript>()
        .map(UiScript::share)
    else {
        return;
    };
    let key = format!("SPELL_FAILED_CUSTOM_ERROR_{id}");
    let Some(text) = vm
        .lua()
        .globals()
        .get::<String>(key)
        .ok()
        .filter(|t| !t.is_empty())
    else {
        return;
    };
    show_at_step(
        world,
        &mut vm,
        who,
        Shown::keyed("ERR_SPELL_FAILED_S", text),
    );
}

/// The `UNIT_FIELD_FLAGS` crowd-control bits the attack-start validator refuses on, in its test
/// order. The reference can raise `ERR_ATTACK_PREVENTED_BY_MECHANIC_S` (`0xa9`) with a mechanic
/// name instead, by a choice not yet traced; only the plain form is raised here.
const ATTACK_FLAG_REFUSALS: [(u32, &str); 4] = [
    (0x0004_0000, "ERR_ATTACK_STUNNED"),
    (0x0002_0000, "ERR_ATTACK_PACIFIED"),
    (0x0080_0000, "ERR_ATTACK_FLEEING"),
    (0x0040_0000, "ERR_ATTACK_CONFUSED"),
];

/// Phase A of the attack-start validator, the actor's own eligibility: the first failing gate
/// raises its `ERR_ATTACK_*` line and returns `true`, and no packet is sent. The actor is the
/// player: the pet's press asks [`attack_actor_blocked`], which shows nothing.
pub(crate) fn attack_actor_refusal(
    actor: Option<&ObjectStore>,
    self_guid: Option<u64>,
    mounted: MountedGate,
    sink: &mut dyn super::signals::SignalSink,
) -> bool {
    let Some(key) = attack_actor_blocked(actor, self_guid, mounted) else {
        return false;
    };
    debug!("attack refused locally by the actor's own state — {key}");
    sink.line(UiError::key(key));
    true
}

/// The same ladder without the message, in the reference's gate order. The pet's press
/// (`0x5d44f4`) and the walk's end ask this and show nothing; the world right-click shows the key
/// once its silent gate has passed (`0x73151c`). Mounted refuses only through [`MountedGate`]
/// (`0x729a70`).
pub(crate) fn attack_actor_blocked(
    actor: Option<&ObjectStore>,
    self_guid: Option<u64>,
    mounted: MountedGate,
) -> Option<&'static str> {
    // An unresolved actor skips the chain, as in the reference, though the pet bar's own gate never
    // lets an unresolved pet reach it.
    let actor = actor?;
    let fields = &actor.0;
    // Dead, or a player's ghost flag, since a ghost has health 1.
    let key = if fields.is_dead_or_ghost() {
        "ERR_ATTACK_DEAD"
    } else if fields
        .unit_charmed_by()
        .is_some_and(|g| Some(g) != self_guid)
    {
        // Charmed by anyone but us; a unit we control may swing.
        "ERR_ATTACK_CHARMED"
    } else if let Some((_, key)) = ATTACK_FLAG_REFUSALS
        .iter()
        .find(|(bit, _)| fields.unit_flags() & bit != 0)
    {
        key
    } else if mounted.refuses(actor) {
        "ERR_ATTACK_MOUNTED"
    } else {
        return None;
    };
    Some(key)
}

/// What the pre-send check's tool leg reads: `TotemCategory.dbc` and the carried items' templates.
#[derive(Clone, Copy)]
pub(crate) struct ToolCheck<'a> {
    pub(crate) categories: &'a benilla_formats::TotemCategoryCatalog,
    pub(crate) items: &'a crate::items::Items,
    pub(crate) commands: &'a benilla_session::net::NetCommands,
}

/// The reference's pre-send token check (`0x8091d0`), run on every cast path before any packet: the
/// first missing totem item (a presence test), then the first `TotemCategory` no carried tool
/// covers, then the no-reagent-cost waiver (`0x800d60`) and the first short reagent (a count),
/// refusing locally as `0x78`, `0x9c` (naming the category) or `0x5c` and returning `true`. On
/// 12340 the gathering tools are categories, so the tool leg is the source of "Requires Mining
/// Pick". Without `tools` the category leg is skipped; a missing self store skips the check, as
/// the reference's active-player gate does.
pub(crate) fn reagent_totem_refusal(
    spell_id: u32,
    def: Option<&benilla_formats::SpellDisplay>,
    self_store: Option<&ObjectStore>,
    objects: &crate::net::Objects,
    items: &crate::items::Items,
    tools: Option<ToolCheck>,
    spell_mods: &crate::spell::SpellModifiers,
    errors: &mut impl super::CastRefusals,
) -> bool {
    let (Some(d), Some(store)) = (def, self_store) else {
        return false;
    };
    if first_missing_totem(d, store, objects).is_some() {
        debug!("cast {spell_id} refused locally — missing totem (0x78)");
        errors.push_local(spell_id, 0x78);
        return true;
    }
    if let Some(category) = tools.and_then(|t| first_missing_tool(d, store, objects, t)) {
        debug!("cast {spell_id} refused locally — missing tool category {category} (0x9c)");
        errors.push_local_arg(spell_id, 0x9c, category);
        return true;
    }
    if crate::spell::usable::has_no_reagent_cost(d, store, spell_mods) {
        return false;
    }
    if first_short_reagent(spell_id, d, store, objects, items).is_some() {
        debug!("cast {spell_id} refused locally — short reagent (0x5c)");
        errors.push_local(spell_id, 0x5c);
        return true;
    }
    false
}

/// The first `TotemCategory` the carried tools do not cover: `0x8091d0`'s failing category.
fn first_missing_tool(
    d: &benilla_formats::SpellDisplay,
    store: &ObjectStore,
    objects: &crate::net::Objects,
    tools: ToolCheck,
) -> Option<u32> {
    let mut required = d
        .totem_categories
        .iter()
        .copied()
        .filter(|&c| c != 0)
        .peekable();
    required.peek()?;
    let carried = crate::ui_items::tool_categories(
        &store.0,
        objects,
        tools.items,
        tools.commands,
        InventoryScope::CARRIED,
    );
    required.find(|&c| !tools.categories.covered_by(c, carried.iter().copied()))
}

/// The first totem item absent from our bags: the slot the token check fails on.
pub(super) fn first_missing_totem(
    d: &benilla_formats::SpellDisplay,
    store: &ObjectStore,
    objects: &crate::net::Objects,
) -> Option<u32> {
    d.totems
        .iter()
        .copied()
        .filter(|&t| t != 0)
        .find(|&t| count_of(&store.0, objects, t, InventoryScope::CARRIED) == 0)
}

/// The first reagent we hold too few of (`0x8091d0`), its count raised by `0x8092b4`-`0x80931a` for the item's charged spell blocks naming this spell.
pub(super) fn first_short_reagent(
    spell_id: u32,
    d: &benilla_formats::SpellDisplay,
    store: &ObjectStore,
    objects: &crate::net::Objects,
    items: &crate::items::Items,
) -> Option<u32> {
    d.reagents
        .iter()
        .copied()
        .filter(|&(id, _)| id != 0)
        .find(|&(id, n)| {
            count_of(&store.0, objects, id, InventoryScope::CARRIED)
                < crate::spell::usable::reagent_required(spell_id, n, id, items)
        })
        .map(|(id, _)| id)
}

/// A mount (`0x6cedf0`) or dismount (`0x6cee10`) result code to its GlobalStrings key; a code past
/// the table (11, 4) shows nothing, nor do the success codes (10, 3).
pub(super) fn mount_result_key(mount: bool, code: u32) -> Option<&'static str> {
    if mount {
        match code {
            0 => Some("ERR_MOUNT_INVALIDMOUNTEE"),
            1 => Some("ERR_MOUNT_TOOFARAWAY"),
            2 => Some("ERR_MOUNT_ALREADYMOUNTED"),
            3 => Some("ERR_MOUNT_NOTMOUNTABLE"),
            4 => Some("ERR_MOUNT_NOTYOURPET"),
            5 => Some("ERR_MOUNT_OTHER"),
            6 => Some("ERR_MOUNT_LOOTING"),
            7 => Some("ERR_MOUNT_RACECANTMOUNT"),
            8 => Some("ERR_MOUNT_SHAPESHIFTED"),
            9 => Some("ERR_MOUNT_FORCEDDISMOUNT"),
            _ => None, // 10 is OK; an unknown code shows nothing
        }
    } else {
        match code {
            0 => Some("ERR_DISMOUNT_NOPET"),
            1 => Some("ERR_DISMOUNT_NOTMOUNTED"),
            2 => Some("ERR_DISMOUNT_NOTYOURPET"),
            _ => None, // 3 is OK
        }
    }
}
#[cfg(test)]
mod shown_tests {
    use super::{MsgKind, Shown};
    use crate::ui_chat::ChatLog;
    use benilla_ui::script::UiScript;
    use bevy::prelude::*;

    /// The chat lines added through the lent chat log, by chat type.
    #[derive(Default)]
    struct ChatAdds(Vec<(u8, String)>);

    impl benilla_ui::script::LiveState for ChatAdds {
        fn add_chat_line(
            &mut self,
            chat_type: u8,
            text: &str,
        ) -> Option<(&'static str, Vec<benilla_ui::script::ScriptValue>)> {
            self.0.push((chat_type, text.to_string()));
            None
        }

        fn unit_flags(&self, _: u64) -> Option<u32> {
            None
        }

        fn unit_health(&self, _: u64) -> Option<u32> {
            None
        }

        fn active_player(&self) -> Option<u64> {
            None
        }

        fn has_control(&self) -> bool {
            true
        }

        fn far_sight(&self) -> bool {
            false
        }
    }

    /// Through [`super::show_one`]: a keyed line plays its catalog row; an unkeyed line and
    /// an unknown key play nothing.
    #[test]
    fn a_keyed_line_plays_its_row_and_an_unkeyed_one_plays_nothing() {
        let mut world = World::new();
        world.init_resource::<ChatLog>();
        let mut script = UiScript::new().expect("VM");

        // The chat row is added inside the call through the lent chat log (`0x509dd0`).
        let mut log = ChatAdds::default();
        let lua = script.lua().clone();
        {
            benilla_ui::script::world_loan::lend_live(&lua, &mut log, || {
                for line in [
                    // A voiced refusal, a named cue, a chat row and a silent row.
                    Shown::keyed("ERR_OUT_OF_MANA", "Not enough mana".into()),
                    Shown::keyed("ERR_NEWTAXIPATH", "New flight path discovered!".into()),
                    Shown::keyed("ERR_ALREADY_IN_GROUP_S", "Bob is already in a group".into()),
                    Shown::keyed("ERR_CANT_STACK", "That item cannot stack".into()),
                    Shown::unkeyed(MsgKind::Error, "the server said so".into()),
                    Shown::keyed("ERR_NOT_A_REAL_MESSAGE", "invented".into()),
                ] {
                    super::show_one(&mut script, "test", line);
                }
            });
        }
        assert_eq!(log.0, [(0, "Bob is already in a group".to_string())]);

        // No host is lent, so each play waits in call order.
        let queued: Vec<_> = script
            .take_sounds()
            .into_iter()
            .map(|s| match s {
                benilla_ui::script::SoundRequest::Message(key) => {
                    benilla_ui::messages::by_key(key).expect("a row")
                }
                other => panic!("not a row's sound: {other:?}"),
            })
            .collect();
        let keys: Vec<&str> = queued.iter().map(|r| r.key).collect();
        assert_eq!(
            keys,
            [
                "ERR_OUT_OF_MANA",
                "ERR_NEWTAXIPATH",
                "ERR_ALREADY_IN_GROUP_S",
                "ERR_CANT_STACK",
            ],
            "the unkeyed line and the unknown key have no row to sound"
        );
        // What each asks the play for.
        assert_eq!(queued[0].type_tag, 0x0f, "the voice line");
        assert_eq!(queued[1].sound, Some("TaxiNodeDiscovered"), "the named cue");
        assert_eq!(queued[2].kind, MsgKind::Chat, "a chat row sounds too");
        assert_eq!(
            (queued[3].type_tag, queued[3].sound),
            (0x44, None),
            "played and silent — the play's own no-op"
        );
    }
}

#[cfg(test)]
mod mount_error_tests {
    use super::mount_result_key;

    #[test]
    fn success_codes_are_silent_and_failures_map() {
        assert_eq!(mount_result_key(true, 10), None); // MOUNTRESULT_OK
        assert_eq!(mount_result_key(false, 3), None); // DISMOUNTRESULT_OK
        assert_eq!(mount_result_key(true, 2), Some("ERR_MOUNT_ALREADYMOUNTED"));
        assert_eq!(mount_result_key(true, 8), Some("ERR_MOUNT_SHAPESHIFTED"));
        assert_eq!(mount_result_key(false, 1), Some("ERR_DISMOUNT_NOTMOUNTED"));
        // Off-table codes show nothing.
        assert_eq!(mount_result_key(true, 11), None);
        assert_eq!(mount_result_key(false, 4), None);
    }

    #[test]
    fn every_mount_key_resolves_in_the_real_global_strings() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let src = chain
            .read_file("Interface\\FrameXML\\GlobalStrings.lua")
            .expect("GlobalStrings.lua in the chain");
        let s = benilla_ui::script::UiScript::new().expect("VM");
        s.run(&String::from_utf8_lossy(&src)).expect("runs clean");
        let g = |key: &str| s.lua().globals().get::<String>(key).ok();

        for (mount, codes) in [(true, 0..=9), (false, 0..=2)] {
            for code in codes {
                let key = mount_result_key(mount, code).expect("failure code maps");
                let text = g(key).unwrap_or_default();
                assert!(!text.is_empty(), "{key} missing from GlobalStrings");
            }
        }
        assert_eq!(
            g("ERR_MOUNT_ALREADYMOUNTED").unwrap(),
            "You're already mounted."
        );
        assert_eq!(g("ERR_DISMOUNT_NOTMOUNTED").unwrap(), "You're not mounted!");
    }
}

#[cfg(test)]
mod ui_error_tests {
    use super::{ui_error_text, FillArg, UiError};

    fn filled(key: &'static str, s: Option<&str>, d: Option<u32>) -> UiError {
        let mut args = Vec::new();
        args.extend(s.map(|s| FillArg::S(s.to_string())));
        args.extend(d.map(|d| FillArg::D(i64::from(d))));
        UiError::args(key, args)
    }

    /// `%s` then `%d`; an absent or empty key shows nothing.
    #[test]
    fn fills_substitute_and_absent_keys_are_silent() {
        let get = |key: &str| match key {
            "REQ_S" => Some("Requires %s".to_string()),
            "REQ_SI" => Some("Requires %s %d".to_string()),
            "PLAIN" => Some("Can't attack while mounted.".to_string()),
            "EMPTY" => Some(String::new()),
            _ => None,
        };
        let t = |e: &UiError| ui_error_text(e, &get);
        assert_eq!(
            t(&filled("REQ_S", Some("Herbalism"), None)).as_deref(),
            Some("Requires Herbalism")
        );
        assert_eq!(
            t(&filled("REQ_SI", Some("Mining"), Some(100))).as_deref(),
            Some("Requires Mining 100")
        );
        assert_eq!(
            t(&UiError::key("PLAIN")).as_deref(),
            Some("Can't attack while mounted.")
        );
        assert_eq!(t(&UiError::key("EMPTY")), None);
        assert_eq!(t(&UiError::key("ABSENT")), None);
    }

    /// The lock-refusal keys against the shipped file.
    #[test]
    fn every_lock_refusal_key_resolves_in_the_real_global_strings() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let src = chain
            .read_file("Interface\\FrameXML\\GlobalStrings.lua")
            .expect("GlobalStrings.lua in the chain");
        let s = benilla_ui::script::UiScript::new().expect("VM");
        s.run(&String::from_utf8_lossy(&src)).expect("runs clean");
        let g = |key: &str| s.lua().globals().get::<String>(key).ok();

        assert_eq!(g("ERR_USE_LOCKED_WITH_SPELL_S").unwrap(), "Requires %s");
        assert_eq!(
            g("ERR_USE_LOCKED_WITH_SPELL_KNOWN_SI").unwrap(),
            "Requires %s %d"
        );
        assert_eq!(g("ERR_USE_LOCKED_WITH_ITEM_S").unwrap(), "Requires %s");
        assert_eq!(g("ERR_USE_LOCKED").unwrap(), "Item is locked.");
        assert_eq!(g("ERR_DOOR_LOCKED").unwrap(), "The door is locked.");
        assert_eq!(
            g("ERR_BUTTON_LOCKED").unwrap(),
            "That has already been used."
        );
        assert_eq!(g("ERR_USE_CANT_OPEN").unwrap(), "You can't open that.");
        // The engine's own refusal (`place_action`, errorId `0x9e`).
        assert_eq!(
            g("ERR_PASSIVE_ABILITY").unwrap(),
            "You can't put a passive ability in the action bar."
        );
        // The drain's `0x78` template.
        assert_eq!(g("SPELL_FAILED_TOTEMS").unwrap(), "Requires %s");

        // Through the formatter: the herb and vein lines.
        let herb = filled("ERR_USE_LOCKED_WITH_SPELL_S", Some("Herbalism"), None);
        assert_eq!(
            ui_error_text(&herb, &g).as_deref(),
            Some("Requires Herbalism")
        );
        let vein = filled(
            "ERR_USE_LOCKED_WITH_SPELL_KNOWN_SI",
            Some("Mining"),
            Some(155),
        );
        assert_eq!(
            ui_error_text(&vein, &g).as_deref(),
            Some("Requires Mining 155")
        );
    }
}

#[cfg(test)]
mod attack_actor_tests {
    use super::*;
    use crate::creature_anim::move_flags::MoveFlags;
    use crate::spell::cast_target::AutoDismount;
    use benilla_protocol::ObjectFields;

    const HEALTH: u16 = benilla_protocol::field::FIELD_UNIT_HEALTH;
    const MAXHEALTH: u16 = benilla_protocol::field::FIELD_UNIT_MAXHEALTH;
    const FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
    const CHARMEDBY: u16 = benilla_protocol::field::FIELD_UNIT_CHARMEDBY;
    const MOUNT: u16 = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
    const PLAYER_FLAGS: u16 = benilla_protocol::field::FIELD_PLAYER_FLAGS;

    fn actor(pairs: &[(u16, u32)]) -> ObjectStore {
        // A live, unowned, unmounted, unimpaired unit unless a case says otherwise.
        let mut all = vec![(HEALTH, 100), (MAXHEALTH, 100)];
        all.extend_from_slice(pairs);
        ObjectStore(ObjectFields::from_pairs(&all))
    }

    fn refusal(store: Option<&ObjectStore>, self_guid: Option<u64>) -> Option<&'static str> {
        refusal_at(
            store,
            self_guid,
            MoveFlags::empty(),
            AutoDismount::default(),
        )
    }

    fn refusal_at(
        store: Option<&ObjectStore>,
        self_guid: Option<u64>,
        move_flags: MoveFlags,
        auto_dismount: AutoDismount,
    ) -> Option<&'static str> {
        let mut lines: Vec<&'static str> = Vec::new();
        let mounted = MountedGate::player(move_flags, Some(&auto_dismount));
        let refused = attack_actor_refusal(store, self_guid, mounted, &mut lines);
        assert_eq!(
            refused,
            !lines.is_empty(),
            "a refusal and a message are the same event — the ref raises one per veto"
        );
        lines.first().copied()
    }

    /// Every gate of the validator's Phase A, each on its own, against an otherwise-healthy actor.
    #[test]
    fn each_actor_gate_raises_its_own_error() {
        assert_eq!(
            refusal(Some(&actor(&[])), Some(7)),
            None,
            "a fit actor swings"
        );
        assert_eq!(
            refusal(Some(&actor(&[(HEALTH, 0)])), Some(7)),
            Some("ERR_ATTACK_DEAD")
        );
        // A released ghost has health 1; the reference's ghost-flag leg refuses it.
        assert_eq!(
            refusal(Some(&actor(&[(HEALTH, 1), (PLAYER_FLAGS, 0x10)])), Some(7)),
            Some("ERR_ATTACK_DEAD")
        );
        assert_eq!(
            refusal(Some(&actor(&[(MOUNT, 1147)])), Some(7)),
            None,
            "a grounded mount auto-dismounts (`0x71b0c0`)"
        );
        assert_eq!(
            refusal_at(
                Some(&actor(&[(MOUNT, 1147)])),
                Some(7),
                crate::creature_anim::move_flags::FLYING,
                AutoDismount::default()
            ),
            Some("ERR_ATTACK_MOUNTED"),
            "airborne, autoDismountFlying is off"
        );
        for (bit, key) in ATTACK_FLAG_REFUSALS {
            assert_eq!(
                refusal(Some(&actor(&[(FLAGS, bit)])), Some(7)),
                Some(key),
                "unit flag {bit:#x}"
            );
        }
        // An unrelated flag bit is no refusal.
        assert_eq!(refusal(Some(&actor(&[(FLAGS, 0x1000)])), Some(7)), None);
    }

    /// The reference compares the charmer with the active player's guid.
    #[test]
    fn charmed_by_us_still_swings_and_charmed_away_does_not() {
        let mine = actor(&[(CHARMEDBY, 7), (CHARMEDBY + 1, 0)]);
        assert_eq!(refusal(Some(&mine), Some(7)), None);

        let theirs = actor(&[(CHARMEDBY, 9), (CHARMEDBY + 1, 0)]);
        assert_eq!(refusal(Some(&theirs), Some(7)), Some("ERR_ATTACK_CHARMED"));
        // An unknown own guid never matches another's charm.
        assert_eq!(refusal(Some(&theirs), None), Some("ERR_ATTACK_CHARMED"));
    }

    /// The reference's order: dead before the flags, the flags before mounted.
    #[test]
    fn the_first_failing_gate_names_the_message() {
        let both = actor(&[(HEALTH, 0), (MOUNT, 1147), (FLAGS, 0x0004_0000)]);
        assert_eq!(refusal(Some(&both), Some(7)), Some("ERR_ATTACK_DEAD"));
        let cc = actor(&[(MOUNT, 1147), (FLAGS, 0x0004_0000)]);
        assert_eq!(refusal(Some(&cc), Some(7)), Some("ERR_ATTACK_STUNNED"));
    }

    /// A descriptor with no health field yet is not a corpse.
    #[test]
    fn an_unresolved_actor_is_never_a_refusal() {
        assert_eq!(refusal(None, Some(7)), None);
        assert_eq!(
            refusal(Some(&ObjectStore(ObjectFields::default())), Some(7)),
            None
        );
    }

    #[test]
    fn every_attack_error_key_resolves_in_the_real_global_strings() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let src = chain
            .read_file("Interface\\FrameXML\\GlobalStrings.lua")
            .expect("GlobalStrings.lua in the chain");
        let s = benilla_ui::script::UiScript::new().expect("VM");
        s.run(&String::from_utf8_lossy(&src)).expect("runs clean");
        let g = |key: &str| s.lua().globals().get::<String>(key).ok();

        for key in [
            "ERR_NO_ATTACK_TARGET",               // 0xa0
            "ERR_INVALID_ATTACK_TARGET",          // 0xa1
            "ERR_ATTACK_STUNNED",                 // 0xa2
            "ERR_ATTACK_PACIFIED",                // 0xa3
            "ERR_ATTACK_MOUNTED",                 // 0xa4
            "ERR_ATTACK_FLEEING",                 // 0xa5
            "ERR_ATTACK_CONFUSED",                // 0xa6
            "ERR_ATTACK_CHARMED",                 // 0xa7
            "ERR_ATTACK_DEAD",                    // 0xa8
            "ERR_ATTACK_PREVENTED_BY_MECHANIC_S", // 0xa9
        ] {
            assert!(!g(key).unwrap_or_default().is_empty(), "{key} missing");
        }
        assert_eq!(g("ERR_ATTACK_DEAD").unwrap(), "Can't attack while dead.");
    }
}

#[cfg(test)]
mod totem_reagent_tests {
    use super::*;
    use benilla_formats::SpellDisplay;
    use benilla_protocol::ObjectFields;

    fn store() -> ObjectStore {
        // Empty bags: every count reads 0.
        ObjectStore(ObjectFields::default())
    }

    /// The object index the count walks read, with nothing streamed.
    fn objects() -> crate::ui_items::TestObjects {
        crate::ui_items::TestObjects::new()
    }

    fn spell(totems: [u32; 2], reagents: [(u32, u32); 8]) -> SpellDisplay {
        SpellDisplay {
            totems,
            reagents,
            ..Default::default()
        }
    }

    /// `0x8091d0`'s tool leg: against empty bags Mining's category 165 refuses `0x9c` naming it,
    /// after the totem leg and before the reagents; without the category table the leg is
    /// skipped.
    #[test]
    fn a_missing_tool_category_refuses_with_the_category() {
        let mut objs = objects();
        let st = store();
        let categories =
            benilla_formats::TotemCategoryCatalog::from_rows([benilla_formats::TotemCategory {
                id: 165,
                name: "Mining Pick".into(),
                category_type: 0x18,
                mask: 0x8,
            }]);
        let items = crate::items::Items::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = benilla_session::net::NetCommands(tx);
        let tools = ToolCheck {
            categories: &categories,
            items: &items,
            commands: &commands,
        };
        let mut reagents = [(0, 0); 8];
        reagents[0] = (2770, 5);
        let mining = SpellDisplay {
            totem_categories: [165, 0],
            reagents,
            ..Default::default()
        };
        let mut errors: Vec<CastFail> = Vec::new();
        assert!(reagent_totem_refusal(
            2575,
            Some(&mining),
            Some(&st),
            &objs.get(),
            &items,
            Some(tools),
            &Default::default(),
            &mut errors
        ));
        assert_eq!(
            (errors[0].reason, errors[0].arg),
            (0x9c, Some(165)),
            "the tool leg runs before the reagents"
        );
        let mut errors: Vec<CastFail> = Vec::new();
        assert!(reagent_totem_refusal(
            2575,
            Some(&mining),
            Some(&st),
            &objs.get(),
            &items,
            None,
            &Default::default(),
            &mut errors
        ));
        assert_eq!(errors.as_slice(), &[CastFail::local(2575, 0x5c)]);
    }

    /// `0x800d60`: the waiver sits after the totem and tool legs, so a waived reagent passes while
    /// a missing totem still refuses `0x78`.
    #[test]
    fn the_waiver_skips_reagents_but_never_totems() {
        let mut objs = objects();
        let items = crate::items::Items::default();
        let store_with = |pairs: &[(u16, u32)]| ObjectStore(ObjectFields::from_pairs(pairs));
        let mut reagents = [(0, 0); 8];
        reagents[0] = (17056, 1);
        let mut errors: Vec<CastFail> = Vec::new();
        // Preparation: UNIT_FIELD_FLAGS bit 0x20 and AttributesEx5 bit 0x2.
        let prepared = store_with(&[(benilla_protocol::field::FIELD_UNIT_FLAGS, 0x20)]);
        let prep_spell = SpellDisplay {
            attributes_ex5: 0x2,
            reagents,
            ..Default::default()
        };
        assert!(!reagent_totem_refusal(
            130,
            Some(&prep_spell),
            Some(&prepared),
            &objs.get(),
            &items,
            None,
            &Default::default(),
            &mut errors
        ));
        // The same spell without the attribute still refuses its reagent.
        let plain = SpellDisplay {
            reagents,
            ..Default::default()
        };
        assert!(reagent_totem_refusal(
            130,
            Some(&plain),
            Some(&prepared),
            &objs.get(),
            &items,
            None,
            &Default::default(),
            &mut errors
        ));
        // A missing totem refuses even while the class mask waives the reagents.
        let masked = store_with(&[(
            benilla_protocol::field::FIELD_PLAYER_NO_REAGENT_COST_2,
            1 << 3,
        )]);
        let mut mods = crate::spell::SpellModifiers::default();
        mods.set_class_family(3);
        let spell_with_totem = SpellDisplay {
            spell_family: 3,
            spell_family_flags: 1u128 << (32 + 3),
            totems: [2901, 0],
            reagents,
            ..Default::default()
        };
        assert!(reagent_totem_refusal(
            130,
            Some(&spell_with_totem),
            Some(&masked),
            &objs.get(),
            &items,
            None,
            &mods,
            &mut errors
        ));
        assert!(errors.iter().any(|e| e.reason == 0x78), "{errors:?}");
        let spell = SpellDisplay {
            totems: [0, 0],
            ..spell_with_totem
        };
        assert!(!reagent_totem_refusal(
            130,
            Some(&spell),
            Some(&masked),
            &objs.get(),
            &items,
            None,
            &mods,
            &mut errors
        ));
    }

    /// Against empty bags: a totem spell refuses `0x78`, a reagent spell `0x5c`, totems first; a
    /// spell with neither passes, and no spell or no store skips the check.
    #[test]
    fn missing_materials_refuse_with_the_refs_reasons() {
        let mut objs = objects();
        let items = crate::items::Items::default();
        let st = store();
        let mining = spell([2901, 0], [(0, 0); 8]);
        let mut errors: Vec<CastFail> = Vec::new();
        assert!(reagent_totem_refusal(
            2575,
            Some(&mining),
            Some(&st),
            &objs.get(),
            &items,
            None,
            &Default::default(),
            &mut errors
        ));
        assert_eq!(errors.as_slice(), &[CastFail::local(2575, 0x78)]);

        let mut reagents = [(0, 0); 8];
        reagents[0] = (17056, 1); // Slow Fall's Light Feather
        let slow_fall = spell([0, 0], reagents);
        let mut errors: Vec<CastFail> = Vec::new();
        assert!(reagent_totem_refusal(
            130,
            Some(&slow_fall),
            Some(&st),
            &objs.get(),
            &items,
            None,
            &Default::default(),
            &mut errors
        ));
        assert_eq!(errors.as_slice(), &[CastFail::local(130, 0x5c)]);

        let both = spell([2901, 0], reagents);
        let mut errors: Vec<CastFail> = Vec::new();
        assert!(reagent_totem_refusal(
            1,
            Some(&both),
            Some(&st),
            &objs.get(),
            &items,
            None,
            &Default::default(),
            &mut errors
        ));
        assert_eq!(errors.as_slice(), &[CastFail::local(1, 0x78)]);

        let plain = spell([0, 0], [(0, 0); 8]);
        let mut errors: Vec<CastFail> = Vec::new();
        assert!(!reagent_totem_refusal(
            133,
            Some(&plain),
            Some(&st),
            &objs.get(),
            &items,
            None,
            &Default::default(),
            &mut errors
        ));
        assert!(!reagent_totem_refusal(
            2575,
            None,
            Some(&st),
            &objs.get(),
            &items,
            None,
            &Default::default(),
            &mut errors
        ));
        assert!(!reagent_totem_refusal(
            2575,
            Some(&mining),
            None,
            &objs.get(),
            &items,
            None,
            &Default::default(),
            &mut errors
        ));
        assert!(errors.is_empty());
    }

    /// `0x8092b4`-`0x80931a`: every reagent-item spell block naming the cast spell with nonzero charges raises the count the slot needs by one.
    #[test]
    fn a_reagent_items_own_cast_charges_raise_its_count() {
        use benilla_protocol::messages::ItemSpellEntry;
        let block = |index, spell_id, charges| ItemSpellEntry {
            index,
            spell_id,
            trigger: 0,
            charges,
            cooldown_ms: 0,
            category: 0,
            category_cooldown_ms: 0,
        };
        let mut items = crate::items::Items::default();
        let mut template = crate::items::test_template("Charged reagent");
        template.spells = vec![
            block(0, 900, 1),
            block(1, 900, 0),
            block(2, 900, -1),
            block(3, 901, 2),
        ];
        items.insert_template(17056, Some(template));
        assert_eq!(
            crate::spell::usable::reagent_required(900, 1, 17056, &items),
            3,
            "two charged blocks of this spell add one each; charges 0 does not"
        );
        assert_eq!(
            crate::spell::usable::reagent_required(901, 1, 17056, &items),
            2
        );
        assert_eq!(
            crate::spell::usable::reagent_required(902, 1, 17056, &items),
            1
        );
    }

    /// Against empty bags, the first nonzero totem and reagent.
    #[test]
    fn first_failing_slot_is_named() {
        let mut objs = objects();
        let items = crate::items::Items::default();
        let st = store();
        let mut reagents = [(0, 0); 8];
        reagents[1] = (17056, 1);
        let d = spell([0, 7005], reagents);
        assert_eq!(first_missing_totem(&d, &st, &objs.get()), Some(7005));
        assert_eq!(
            first_short_reagent(1, &d, &st, &objs.get(), &items),
            Some(17056)
        );
        let none = spell([0, 0], [(0, 0); 8]);
        assert_eq!(first_missing_totem(&none, &st, &objs.get()), None);
        assert_eq!(
            first_short_reagent(1, &none, &st, &objs.get(), &items),
            None
        );
    }
}

#[cfg(test)]
mod chat_arm_tests {
    use benilla_ui::script::UiScript;
    use bevy::prelude::*;

    use super::{show_line_in_world, UiError};

    /// A world past its entry with a spy on the chat events and `PLAYER_TARGET_CHANGED`, each
    /// entry carrying `STATE` as the listener read it.
    fn world() -> World {
        let mut world = World::new();
        let _wire = crate::ui_chat::insert_add_resources(&mut world);
        let script = UiScript::new().unwrap();
        script
            .run(
                r#"SEEN = {} STATE = 1 ERR_SKILL_GAINED_S = "You have gained the %s skill."
                local f = CreateFrame("Frame")
                f:RegisterEvent("CHAT_MSG_SKILL")
                f:RegisterEvent("CHAT_MSG_SYSTEM")
                f:RegisterEvent("PLAYER_TARGET_CHANGED")
                f:SetScript("OnEvent", function(_, e, t)
                    SEEN[#SEEN + 1] = e .. ":" .. tostring(t) .. ":" .. STATE
                end)"#,
            )
            .unwrap();
        world.insert_non_send_resource(script);
        world
    }

    fn seen(world: &World) -> String {
        world
            .non_send_resource::<UiScript>()
            .eval("return table.concat(SEEN, ',')")
            .unwrap()
    }

    /// A handler's chat-kind line goes out on its row's chat type (`0x521814` -> `0x509dd0`): a
    /// type-26 row fires `CHAT_MSG_SKILL`, not `CHAT_MSG_SYSTEM`, in the handler's turn.
    #[test]
    fn a_skill_rows_line_fires_chat_msg_skill_in_the_handlers_turn() {
        let mut world = world();
        show_line_in_world(
            &mut world,
            "test",
            UiError::s("ERR_SKILL_GAINED_S", "Swords"),
        );
        crate::ui_script::live::fire_handler_events(&mut world);
        assert_eq!(
            seen(&world),
            "CHAT_MSG_SKILL:You have gained the Swords skill.:1"
        );
    }

    /// The display's chat arm adds its line inside the handler (`0x521814` -> `0x509dd0`, recorded
    /// at `0x50a8a5`, signalled at `0x4fdd5c`): its listener reads the state before the handler's
    /// next write, and its event fires ahead of the handler's next event.
    #[test]
    fn a_handlers_chat_line_is_read_before_its_next_write_and_event() {
        let mut world = world();
        {
            let mut ui = world.resource_mut::<crate::ui_script::live::UiEvents>();
            super::show_in_turn(&mut ui, "test", UiError::s("ERR_SKILL_GAINED_S", "Swords"));
            ui.write(|s| s.run("STATE = 2").unwrap());
            ui.fire("PLAYER_TARGET_CHANGED", Vec::new());
        }
        crate::ui_script::live::fire_handler_events(&mut world);
        assert_eq!(
            seen(&world),
            "CHAT_MSG_SKILL:You have gained the Swords skill.:1,PLAYER_TARGET_CHANGED:nil:2"
        );
    }
}
