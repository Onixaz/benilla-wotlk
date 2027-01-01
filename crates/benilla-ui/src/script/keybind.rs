//! The key-binding table behind `GetBinding`, `SetBinding`, `LoadBindings` and their kin, in the
//! reference's two halves. The commands are what `Bindings.xml` declared (the core's off the
//! player's chain, then each addon's): a name, its Lua body, `runOnUp`, and the one flat list
//! `GetBinding` walks, whose section headers are rows of their own. The keys are a separate table
//! of chord to command name, spelled `[ALT-][CTRL-][SHIFT-]<TOKEN>` and matched by string equality,
//! which `SetBinding` writes without reading the command: the live set the dispatcher probes, the
//! stored account and character sets, and the defaults `WTF\DefaultBindings.wtf` fills.

use crate::script::binding_abi::NumArg;
use std::collections::HashMap;

use mlua::{Lua, MultiValue, Value};

use crate::bindings_xml::Binding;

/// One key of a set: the chord and the command name it runs, as `SetBinding` stored it.
pub type KeyBinding = (String, String);

/// 12340's four binding modes (`0x55e470`, `0x55e550`, `0x5641c0`): 0 default, 1 combat
/// (`0x5206e0`), 2 and 3 available for scripts.
pub const BINDING_MODES: usize = 4;

/// A binding set's four mode tables (`0..=3`), indexed by 0-based mode.
pub type ModeBindings = [Vec<KeyBinding>; BINDING_MODES];

/// `SetBinding`'s only refusal: the alias step of the binding table's setter, then the key-string
/// validator; no command is consulted. `Some` is the key to store, upper-cased because the table's
/// hash and compare fold case. The alias step ignores case but the validator does not, so
/// `"mousewheelup"` is refused.
pub fn normalize_binding_key(key: &str) -> Option<String> {
    // Eleven punctuation names become their character on a whole-string match only, so
    // `SHIFT-LEFTBRACKET` is refused where `SHIFT-[` passes.
    const ALIASES: [(&str, &str); 11] = [
        ("LEFTBRACKET", "["),
        ("RIGHTBRACKET", "]"),
        ("SLASH", "/"),
        ("BACKSLASH", "\\"),
        ("SEMICOLON", ";"),
        ("APOSTROPHE", "'"),
        ("COMMA", ","),
        ("PERIOD", "."),
        ("TILDE", "`"),
        ("PLUS", "="),
        ("MINUS", "-"),
    ];
    let key = ALIASES
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(key))
        .map_or(key, |(_, literal)| literal);
    is_valid_binding_key(key).then(|| key.to_ascii_uppercase())
}

/// The reference's key-string validator, arm for arm.
fn is_valid_binding_key(key: &str) -> bool {
    // 1. Modifier prefixes, in any order and any number of times.
    let mut rest = key;
    while let Some(next) = ["SHIFT-", "CTRL-", "ALT-"]
        .iter()
        .find_map(|p| rest.strip_prefix(p))
    {
        rest = next;
    }
    // 2. One character or none passes: `SHIFT-` alone is a legal key.
    if rest.chars().count() <= 1 {
        return true;
    }
    // 3. `F`, `NUMPAD` or `BUTTON` followed by digits only.
    for prefix in ["F", "NUMPAD", "BUTTON"] {
        if let Some(digits) = rest.strip_prefix(prefix) {
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    // 4. The 26 names: no lone modifier, `SCROLLLOCK` or `PAUSE`.
    const NAMES: [&str; 26] = [
        "SPACE",
        "NUMPADPLUS",
        "NUMPADMINUS",
        "NUMPADMULTIPLY",
        "NUMPADDIVIDE",
        "NUMPADDECIMAL",
        "ESCAPE",
        "ENTER",
        "BACKSPACE",
        "TAB",
        "LEFT",
        "UP",
        "RIGHT",
        "DOWN",
        "INSERT",
        "DELETE",
        "HOME",
        "END",
        "PAGEUP",
        "PAGEDOWN",
        "NUMLOCK",
        "CAPSLOCK",
        "PRINTSCREEN",
        "NUMPADEQUALS",
        "MOUSEWHEELDOWN",
        "MOUSEWHEELUP",
    ];
    NAMES.contains(&rest)
}

/// One command a `Bindings.xml` declared.
#[derive(Clone, Debug)]
struct Entry {
    name: String,
    /// `runOnUp="true"`: the release runs the body again.
    run_on_up: bool,
    /// `hidden="true"`: a full binding, left out of `GetNumBindings`/`GetBinding`.
    hidden: bool,
    /// The `<Binding>` element's Lua chunk, verbatim.
    body: String,
}

/// One row of the list `GetNumBindings`/`GetBinding` walk, in load order.
#[derive(Clone, Debug)]
enum Row {
    /// A section header, `HEADER_<header>`: the reference stores `sprintf("HEADER_%s", header)` as
    /// a row of its own with a display ordinal and no script.
    Header(String),
    /// A command, an index into [`KeybindState::entries`].
    Command(usize),
}

/// The commands and the key sets; lives in [`Model`].
#[derive(Default)]
pub(crate) struct KeybindState {
    entries: Vec<Entry>,
    /// The display list, headers and commands in load order.
    rows: Vec<Row>,
    by_name: HashMap<String, usize>,
    /// The live keys per mode (`0..=3`), in bind order: one command per chord per mode, and a
    /// command's keys in the order `GetBindingKey` answers them.
    live: ModeBindings,
    /// Set 0, the defaults `LoadBindings(0)` restores, in file order.
    defaults: ModeBindings,
    /// Stored sets: `[0]` account (set 1), `[1]` character (set 2, if any).
    stored: [Option<ModeBindings>; 2],
    /// Enabled binding modes bitmask (`+0x134`, `0x55e550`), bit `1 << mode`.
    enabled_modes: u32,
    /// Toggled binding modes bitmask (`+0x138`, `0x55e550`), XORed with `enabled_modes` on lookup.
    flipped_modes: u32,
    /// The set the live table edits (`GetCurrentBindingSet`): 1 account, 2 character.
    current_set: u32,
    /// Bumped by every change to the live table, modes, or commands: the app's signal to
    /// re-derive dispatch.
    generation: u64,
    /// The sets a copy wrote since the load, bit `1 << set` (`0x562b80`); the UI shutdown's save
    /// writes the files they name (`0x55f3d0`).
    dirty_sets: u8,
    /// The `<ModifiedClick>` table, whose sets load and save with the keys.
    pub(crate) clicks: super::modified_click::ModifiedClicks,
}

/// Normalize every mode of a 4-mode set through [`key_list`].
fn mode_key_lists(modes: ModeBindings) -> ModeBindings {
    let mut mode = 0;
    modes.map(|keys| {
        let list = key_list_in(keys, mode);
        mode += 1;
        list
    })
}

/// Wrap a mode-0 key list into a 4-mode table (modes 1..3 empty).
fn mode0_only(keys: Vec<KeyBinding>) -> ModeBindings {
    [key_list(keys), Vec::new(), Vec::new(), Vec::new()]
}

/// The literal a bind stores for an empty command (`0x562ed0`).
pub const UNBOUND: &str = "NONE";

/// `SetBinding(set, key, command)` on one mode's key list (`0x562ed0`): the same command leaves the
/// key where it is, so its key index holds; any other moves it to the end of the new command's
/// keys (`0x55f430` closes the gap it leaves, `0x55e7e0` numbers it last). In mode 0 an empty
/// command unbinds the key; in modes 1..=3 it binds the literal `NONE`, which the active walk
/// (`0x55e470`) takes as a hit, so the key no longer reaches a lower mode's command. The key is one
/// [`normalize_binding_key`] accepted.
fn bind_key(list: &mut Vec<KeyBinding>, key: String, command: Option<&str>, mode: usize) {
    let command = match command.filter(|c| !c.is_empty()) {
        Some(c) => Some(c),
        None if mode > 0 => Some(UNBOUND),
        None => None,
    };
    if let Some(c) = command {
        if list.iter().any(|(k, held)| k == &key && held == c) {
            return;
        }
    }
    list.retain(|(k, _)| k != &key);
    if let Some(command) = command {
        list.push((key, command.to_owned()));
    }
}

/// A list of `(key, command)` pairs applied in order through [`bind_key`], a key the validator
/// refuses dropped: how the `.wtf` loader fills a set, line by line.
fn key_list(pairs: impl IntoIterator<Item = KeyBinding>) -> Vec<KeyBinding> {
    key_list_in(pairs, 0)
}

/// [`key_list`] for one mode's list.
fn key_list_in(pairs: impl IntoIterator<Item = KeyBinding>, mode: usize) -> Vec<KeyBinding> {
    let mut list = Vec::new();
    for (key, command) in pairs {
        if let Some(key) = normalize_binding_key(&key) {
            bind_key(&mut list, key, Some(&command), mode);
        }
    }
    list
}

/// A `.wtf` bindings file as the reference's reader takes it: lines split on CR and LF, a line
/// counted only when it opens with `bind ` in any case, then the key up to the next space and the
/// rest of the line as the command, handed to `SetBinding`.
pub fn parse_bindings_wtf(text: &str) -> Vec<KeyBinding> {
    text.split(['\r', '\n'])
        .filter_map(|line| {
            let rest = line
                .get(..5)
                .filter(|p| p.eq_ignore_ascii_case("bind "))
                .map(|_| &line[5..])?;
            let (key, command) = rest.split_once(' ').unwrap_or((rest, ""));
            Some((key.to_owned(), command.to_owned()))
        })
        .collect()
}

impl KeybindState {
    /// The rows `GetNumBindings`/`GetBinding` enumerate: every header and every command but a
    /// `hidden="true"` one, which the reference numbers from a second counter, negated, so
    /// `GetBinding`'s ordinal walk never reaches it and `GetNumBindings` counts only the first.
    fn visible(&self) -> impl Iterator<Item = &Row> {
        self.rows.iter().filter(|r| match r {
            Row::Header(_) => true,
            Row::Command(i) => !self.entries[*i].hidden,
        })
    }

    /// Whether binding mode `mode` (`0..=3`) is currently active (`0x55e470`): mode 0 is always
    /// active; modes 1..=3 are active when `((flipped_modes ^ enabled_modes) & (1 << mode)) != 0`.
    fn mode_active(&self, mode: usize) -> bool {
        mode == 0 || ((self.flipped_modes ^ self.enabled_modes) & (1u32 << mode)) != 0
    }

    /// Look up `key` (already upper-cased) in a specific mode `0..=3` or, when `mode` is `None`,
    /// walking active modes `3, 2, 1, 0` (`0x55e470`).
    fn lookup_command(&self, key: &str, mode: Option<usize>) -> Option<&str> {
        if let Some(m) = mode {
            return self
                .live
                .get(m)?
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, c)| c.as_str());
        }
        for m in (0..BINDING_MODES).rev() {
            if !self.mode_active(m) {
                continue;
            }
            if let Some((_, c)) = self.live[m].iter().find(|(k, _)| k == key) {
                return Some(c.as_str());
            }
        }
        None
    }

    /// `0x55e550`: enable or disable binding mode `mode` (`1..=3`; mode 0 is ignored). Updates
    /// `enabled_modes` (`+0x134`) and clears `flipped_modes` (`+0x138`) for that bit. Returns `true`
    /// when the effective active bit changed, bumping `generation`.
    fn switch_mode(&mut self, mode: u32, enable: bool) -> bool {
        if mode == 0 || (mode as usize) >= BINDING_MODES {
            return false;
        }
        let bit = 1u32 << mode;
        let before = (self.flipped_modes ^ self.enabled_modes) & bit;
        if enable {
            self.enabled_modes |= bit;
        } else {
            self.enabled_modes &= !bit;
        }
        self.flipped_modes &= !bit;
        let after = (self.flipped_modes ^ self.enabled_modes) & bit;
        if before == after {
            return false;
        }
        self.generation += 1;
        true
    }

    /// The live keys bound to `command` in mode 0, in bind order; names compare case-insensitively.
    fn keys_of<'a>(&'a self, command: &'a str) -> impl Iterator<Item = &'a String> + 'a {
        self.live[0]
            .iter()
            .filter(move |(_, c)| c.eq_ignore_ascii_case(command))
            .map(|(k, _)| k)
    }

    /// A key's command and key index in `mode` (`0x55e4e0`): a set mode reads its own slot; `None`
    /// is the active walk (`0x55e470`), the topmost active mode that holds the key. The index is
    /// the key's place among that mode's keys for the same command, in bind order.
    fn command_and_index(&self, key: &str, mode: Option<usize>) -> Option<(&str, usize)> {
        let m = match mode {
            Some(m) => m,
            None => (0..BINDING_MODES)
                .rev()
                .find(|&m| self.mode_active(m) && self.live[m].iter().any(|(k, _)| k == key))?,
        };
        let list = self.live.get(m)?;
        let command = list.iter().find(|(k, _)| k == key)?.1.as_str();
        let index = list
            .iter()
            .take_while(|(k, _)| k != key)
            .filter(|(_, c)| c.eq_ignore_ascii_case(command))
            .count();
        Some((command, index))
    }

    /// The keys `GetBindingKey` answers (`0x55e9b0`): for index 0, 1, ... the first key whose
    /// command in `mode` is `command` at that index (`0x55e750`), stopping at the first index with
    /// none. In the active walk a key shadowed by a higher mode leaves its index empty, which ends
    /// the answer there.
    fn keys_in_mode(&self, command: &str, mode: Option<usize>) -> Vec<String> {
        let mut keys: Vec<&str> = Vec::new();
        for list in &self.live {
            for (k, _) in list {
                if !keys.contains(&k.as_str()) {
                    keys.push(k);
                }
            }
        }
        let held: Vec<(&str, usize)> = keys
            .into_iter()
            .filter_map(|k| {
                let (c, i) = self.command_and_index(k, mode)?;
                c.eq_ignore_ascii_case(command).then_some((k, i))
            })
            .collect();
        let mut out = Vec::new();
        while let Some(&(k, _)) = held.iter().find(|&&(_, i)| i == out.len()) {
            out.push(k.to_owned());
        }
        out
    }

    /// Open a section: a `HEADER_<header>` row, unless one of that name exists, which the reference
    /// refuses and loads the binding under the section already open.
    fn open_header(&mut self, header: &str) {
        let name = format!("HEADER_{header}");
        if !self
            .rows
            .iter()
            .any(|r| matches!(r, Row::Header(h) if h.eq_ignore_ascii_case(&name)))
        {
            self.rows.push(Row::Header(name));
        }
    }

    /// `SetBinding(key[, command][, mode])` on the live set: refused only for a key string the
    /// validator rejects. The command is never read, so a name no `Bindings.xml` declared is
    /// stored and answered like any other.
    fn set_binding(&mut self, key: &str, command: Option<&str>, mode: usize) -> bool {
        let Some(key) = normalize_binding_key(key) else {
            return false;
        };
        let slot = mode.min(BINDING_MODES - 1);
        bind_key(&mut self.live[slot], key, command, slot);
        self.generation += 1;
        true
    }

    /// `LoadBindings(set)`: 0 defaults, 1 account, 2 character, which falls back to the account
    /// set (the reference's starts as a copy), each falling back to the defaults. Loading defaults
    /// keeps the current set, as the window's Reset To Default does.
    fn load(&mut self, set: u32) {
        let list = match set {
            0 => &self.defaults,
            1 => self.stored[0].as_ref().unwrap_or(&self.defaults),
            2 => self.stored[1]
                .as_ref()
                .or(self.stored[0].as_ref())
                .unwrap_or(&self.defaults),
            _ => return,
        };
        self.live = list.clone();
        self.clicks.load(set);
        if set != 0 {
            self.current_set = set;
        }
        self.generation += 1;
    }

    /// The set the live table edits: 1 account, 2 character.
    pub(crate) fn current_set(&self) -> u32 {
        self.current_set
    }

    /// `SaveBindings(which)`: store the live table as set `which` and make it current. Saving the
    /// account set drops the character set, the window's confirmed delete.
    fn save(&mut self, which: u32) {
        if which != 1 && which != 2 {
            return;
        }
        self.stored[(which - 1) as usize] = Some(self.live.clone());
        if which == 1 {
            self.stored[1] = None;
        }
        self.clicks.save(which);
        self.current_set = which;
        // Each copy marks its set (`0x564109`; the account's into the character's `0x564118`).
        self.dirty_sets |= 1 << which;
        if which == 1 {
            self.dirty_sets |= 1 << 2;
        }
    }

    /// Append one parsed `Bindings.xml`, as the loader does: a foreign `platform` skips the node; a
    /// name already defined skips it before its header is read, so the first definition keeps it
    /// and no handed-out index moves; a `header` adds its `HEADER_<header>` row before the
    /// binding's own.
    ///
    /// `fallback_header` is an addon's name. Deviation: an addon file whose first binding has no
    /// header opens a `HEADER_<addon>` row, where the reference files those rows under the
    /// previous file's last header, because under a foreign header the player could not find
    /// them. The core file passes `None` and is read as the reference reads it.
    fn register(
        &mut self,
        os: super::ClientOs,
        fallback_header: Option<&str>,
        bindings: &[Binding],
    ) {
        let mut opened = false;
        for b in bindings {
            // The loader's compare ignores case.
            if b.platform
                .as_deref()
                .is_some_and(|p| !p.eq_ignore_ascii_case(os.binding_platform()))
            {
                continue;
            }
            let key = b.name.to_ascii_uppercase();
            if self.by_name.contains_key(&key) {
                continue;
            }
            match (&b.header, fallback_header) {
                (Some(h), _) => self.open_header(h),
                (None, Some(addon)) if !opened => self.open_header(addon),
                _ => {}
            }
            opened = true;
            let idx = self.entries.len();
            self.by_name.insert(key, idx);
            self.entries.push(Entry {
                name: b.name.clone(),
                run_on_up: b.run_on_up,
                hidden: b.hidden,
                body: b.body.clone(),
            });
            self.rows.push(Row::Command(idx));
        }
        self.generation += 1;
    }
}

impl super::UiScript {
    /// Register the core's `Interface\FrameXML\Bindings.xml`, at the reference's point in the UI
    /// load: after the `FrameXML.toc` walk, before the addons.
    pub fn register_bindings(&self, bindings: &[Binding]) {
        let mut model = self.model_mut();
        let os = model.os;
        model.keybinds.register(os, None, bindings);
    }

    /// Register one addon's parsed `Bindings.xml`, at the reference's point in the addon load:
    /// after its `.toc` files, before its saved variables.
    pub fn register_addon_bindings(&mut self, addon: &str, bindings: &[Binding]) {
        let mut model = self.model_mut();
        let os = model.os;
        model.keybinds.register(os, Some(addon), bindings);
    }

    /// Set 0, the defaults, from `WTF\DefaultBindings.wtf` ([`parse_bindings_wtf`]), as the
    /// reference loads it: each pair through `SetBinding(0, key, command)`.
    pub fn set_default_bindings(&mut self, pairs: Vec<KeyBinding>) {
        set_field!(self, keybinds.defaults, mode0_only(pairs));
    }

    /// Set 0, the defaults (mode 0), in file order.
    pub fn default_bindings(&self) -> Vec<KeyBinding> {
        self.model_mut().keybinds.defaults[0].clone()
    }

    /// Set 0, all four binding modes (`0..=3`), in file order.
    pub fn default_binding_modes(&self) -> ModeBindings {
        self.model_ref().keybinds.defaults.clone()
    }

    /// Seed stored set 1 (account) or 2 (character) (mode 0) from `benilla-config/bindings/`;
    /// `None` clears it. The live table is untouched until [`Self::load_binding_set`].
    pub fn seed_binding_set(&mut self, set: u32, keys: Option<Vec<KeyBinding>>) {
        self.seed_binding_set_modes(set, keys.map(mode0_only));
    }

    /// Seed all four modes (`0..=3`) of stored set 1 (account) or 2 (character).
    pub fn seed_binding_set_modes(&mut self, set: u32, keys: Option<ModeBindings>) {
        let keys = keys.map(mode_key_lists);
        let mut model = self.model_mut();
        match set {
            1 => model.keybinds.stored[0] = keys,
            2 => model.keybinds.stored[1] = keys,
            _ => {}
        }
    }

    /// The load's finish (`0x562d60`): no set owes its file, then `set` (the character's if it
    /// exists, else the account's) copied into the live one.
    pub fn load_binding_set(&mut self, set: u32) {
        let mut model = self.model_mut();
        model.keybinds.dirty_sets = 0;
        model.keybinds.load(set);
    }

    /// `0x55e550`: enable or disable binding mode `mode` (`1..=3`), firing `UPDATE_BINDINGS`
    /// when the effective mode bit changed.
    pub fn set_binding_mode(&mut self, mode: u32, enable: bool) -> bool {
        let changed = self.model_mut().keybinds.switch_mode(mode, enable);
        if changed {
            self.fire_event("UPDATE_BINDINGS", Vec::new());
        }
        changed
    }

    /// Whether binding mode `mode` (`0..=3`) is currently active (`0x55e470`).
    pub fn binding_mode_enabled(&self, mode: u32) -> bool {
        (mode as usize) < BINDING_MODES && self.model_ref().keybinds.mode_active(mode as usize)
    }

    /// The live keys as `(chord, command)` in active-mode order (`0`, then enabled `1..=3` so
    /// higher active modes override lower ones, matching `0x55e470`'s `3..=0` walk), for dispatch.
    pub fn binding_keys(&self) -> Vec<KeyBinding> {
        let model = self.model_ref();
        let kb = &model.keybinds;
        let mut out = Vec::new();
        for mode in 0..BINDING_MODES {
            if kb.mode_active(mode) {
                out.extend(kb.live[mode].iter().cloned());
            }
        }
        out
    }

    /// The live table (mode 0) as `(command, chords)`: every declared command in registration
    /// order, then any other name a key is bound to, for the save and the tests.
    pub fn keybind_snapshot(&self) -> Vec<(String, Vec<String>)> {
        let model = self.model_mut();
        let kb = &model.keybinds;
        let mut out: Vec<(String, Vec<String>)> = kb
            .entries
            .iter()
            .map(|e| (e.name.clone(), kb.keys_of(&e.name).cloned().collect()))
            .collect();
        for (key, command) in &kb.live[0] {
            if kb.by_name.contains_key(&command.to_ascii_uppercase()) {
                continue;
            }
            match out
                .iter_mut()
                .find(|(n, _)| n.eq_ignore_ascii_case(command))
            {
                Some((_, keys)) => keys.push(key.clone()),
                None => out.push((command.clone(), vec![key.clone()])),
            }
        }
        out
    }

    /// Bumped by every table change; re-derive dispatch when it moves.
    pub fn keybinds_generation(&self) -> u64 {
        self.model_ref().keybinds.generation
    }

    /// The sets a `SaveBindings` wrote since the load, bit `1 << set`, which the UI shutdown's
    /// save reads (`0x55f3d0`: `0x55f3e8` the account's, `0x55f410` the character's).
    pub fn binding_sets_dirty(&self) -> u8 {
        self.model_ref().keybinds.dirty_sets
    }

    /// Which set the live table edits: 1 account, 2 character.
    pub fn current_binding_set(&self) -> u32 {
        self.model_mut().keybinds.current_set
    }

    /// Stored set 1 (account) or 2 (character) (mode 0), what its `bindings-cache.wtf` holds;
    /// `None` for a character with no set of its own.
    pub fn stored_binding_set(&self, set: u32) -> Option<Vec<KeyBinding>> {
        self.stored_binding_set_modes(set)
            .map(|mut m| std::mem::take(&mut m[0]))
    }

    /// Stored set 1 (account) or 2 (character), all four binding modes (`0..=3`).
    pub fn stored_binding_set_modes(&self, set: u32) -> Option<ModeBindings> {
        let model = self.model_ref();
        match set {
            1 => model.keybinds.stored[0].clone(),
            2 => model.keybinds.stored[1].clone(),
            _ => None,
        }
    }

    /// Whether a character-specific stored set exists (the window's checkbox).
    pub fn character_bindings_exist(&self) -> bool {
        self.model_mut().keybinds.stored[1].is_some()
    }
}

/// Register one addon's `Bindings.xml` from a bare `&Lua`: `LoadAddOn` runs inside a Lua binding
/// with no `UiScript` to reach.
pub(crate) fn register_addon_bindings(lua: &Lua, addon: &str, bindings: &[Binding]) {
    let mut model = crate::script::model_mut_of(lua);
    let os = model.os;
    model.keybinds.register(os, Some(addon), bindings);
}

/// The binding table's command run: look the command up by name; on a release run nothing unless it
/// is `runOnUp`; else set the global `keystate` to `"down"` or `"up"`, run the body, and set
/// `keystate` to nil, since the client's in-world `_G` has none (`reference/3.3.5a-globals.tsv`).
/// `Ok(false)` when nothing ran.
pub(crate) fn run_command(lua: &Lua, command: &str, down: bool) -> mlua::Result<bool> {
    let (name, body) = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        let kb = &model.keybinds;
        let Some(&i) = kb.by_name.get(&command.to_ascii_uppercase()) else {
            return Ok(false);
        };
        let e = &kb.entries[i];
        if !down && !e.run_on_up {
            return Ok(false);
        }
        (e.name.clone(), e.body.clone())
    };
    let g = lua.globals();
    g.set("keystate", if down { "down" } else { "up" })?;
    let ran = lua
        .load(body.as_str())
        .set_name(name)
        .set_mode(mlua::ChunkMode::Text)
        .exec();
    g.set("keystate", Value::Nil)?;
    ran.map(|()| true)
}

/// Parse an optional 1-based Lua binding mode (`1..=4` -> `Some(0..=3)`), as `0x56355d`,
/// `0x563638`, `0x56258c`, and `0x562632` do: `lua_isnumber`, `lua_tonumber` (a numeric string by
/// Lua's own conversion, so `"0x2"` is mode 2), `_ftol2`, less one, at most 3 unsigned.
fn lua_binding_mode(lua: &Lua, val: Option<&Value>) -> Option<usize> {
    let n = lua.coerce_number(val?.clone()).ok().flatten()?;
    let idx = super::binding_abi::ftol(n).wrapping_sub(1) as u32;
    (idx < BINDING_MODES as u32).then_some(idx as usize)
}

/// The tail the command setters share (`0x5635e0` to `0x563940`): the protected-action check, the
/// bind on the live set, and 1 for a bound key, else nil.
fn set_command(lua: &Lua, key: &str, command: &str, mode: usize) -> mlua::Result<Option<i64>> {
    if !super::taint::lockdown_allows(lua) {
        return Ok(None);
    }
    let mut model = crate::script::model_mut_of(lua);
    let bound = model.keybinds.set_binding(key, Some(command), mode);
    if bound {
        model.raise("UPDATE_BINDINGS", Vec::new());
    }
    Ok(bound.then_some(1))
}

/// A chord and its modifier reductions in the reference's reduced-binding order (`0x5622e0`): up to
/// three `MOD-` prefixes, every subset tried from all of them down to the bare key.
pub(super) fn reduced_keys(key: &str) -> Vec<String> {
    let mut mods = Vec::new();
    let mut rest = key;
    while mods.len() < 3 {
        match rest.find('-') {
            Some(i) if i > 0 => {
                mods.push(&rest[..=i]);
                rest = &rest[i + 1..];
            }
            _ => break,
        }
    }
    const MASKS: [&[u8]; 4] = [&[0], &[1, 0], &[3, 2, 1, 0], &[7, 6, 5, 3, 4, 2, 1, 0]];
    MASKS[mods.len()]
        .iter()
        .map(|&mask| {
            let mut k: String = (0..mods.len())
                .filter(|j| mask & (1 << j) != 0)
                .map(|j| mods[j])
                .collect();
            k.push_str(rest);
            k
        })
        .collect()
}

/// The binding globals. `GetBinding(i)` answers the row's name and then every key bound to it (`1 +
/// matches` values), so a `HEADER_*` row answers its name alone, which the stock window reads as
/// three names (`Blizzard_BindingUI.lua:84`, `:87`). Only `GetNumBindings` and `GetBinding` skip
/// hidden rows.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    lua.globals().set(
        "GetNumBindings",
        lua.create_function(|lua, ()| {
            let model = crate::script::model_mut_of(lua);
            Ok(model.keybinds.visible().count())
        })?,
    )?;
    lua.globals().set(
        "GetBinding",
        lua.create_function(|lua, (i, mode): (NumArg, Option<Value>)| {
            // `is-number` or the usage error, `_ftol2` (`0x55e8fd`) less 1.
            let i = super::binding_abi::ftol_arg(lua, i, "Usage: GetBinding(index[, mode])")?;
            let model = crate::script::model_mut_of(lua);
            let kb = &model.keybinds;
            let row = usize::try_from(i).ok().and_then(|i| i.checked_sub(1));
            let Some(row) = row.and_then(|i| kb.visible().nth(i)) else {
                return Ok(MultiValue::new());
            };
            // `0x55e8d0`: mode 0 unless argument 2 names one (`1..=4`).
            let mode = lua_binding_mode(lua, mode.as_ref()).unwrap_or(0);
            let mut out = Vec::new();
            match row {
                Row::Header(h) => out.push(Value::String(lua.create_string(h)?)),
                Row::Command(c) => {
                    let name = &kb.entries[*c].name;
                    out.push(Value::String(lua.create_string(name)?));
                    for k in kb.keys_in_mode(name, Some(mode)) {
                        out.push(Value::String(lua.create_string(&k)?));
                    }
                }
            }
            Ok(MultiValue::from_iter(out))
        })?,
    )?;
    // The bind (`0x563520` -> `0x562ed0`) asks the protected-action check first, kind 13, which
    // refuses tainted code while protected actions are barred: the setter then answers nil.
    lua.globals().set(
        "SetBinding",
        lua.create_function(
            |lua, (key, command, mode): (String, Option<String>, Option<Value>)| {
                if !super::taint::lockdown_allows(lua) {
                    return Ok(None);
                }
                let mode = lua_binding_mode(lua, mode.as_ref()).unwrap_or(0);
                let mut model = crate::script::model_mut_of(lua);
                let ok = model.keybinds.set_binding(&key, command.as_deref(), mode);
                // The bound key's signal, inside the call (`0x5635a0`).
                if ok {
                    model.raise("UPDATE_BINDINGS", Vec::new());
                }
                Ok(if ok { Some(1) } else { None })
            },
        )?,
    )?;
    // `SetBindingSpell`, `Item` and `Macro(key, target[, mode])` (`0x5635e0`, `0x563700`,
    // `0x563820`): `SetBinding` of `"<PREFIX> <target>"`, the command the runner reads back
    // (`0x563150`). Both arguments must be strings or numbers; optional `mode` is 1-based `1..=4`.
    for (verb, usage, prefix) in [
        (
            "SetBindingSpell",
            "Usage: SetBindingSpell(\"KEY\", \"spellname\"[, mode])",
            "SPELL",
        ),
        (
            "SetBindingItem",
            "Usage: SetBindingItem(\"KEY\", \"itemname\"[, mode])",
            "ITEM",
        ),
        (
            "SetBindingMacro",
            "Usage: SetBindingMacro(\"KEY\", \"macroname\"|macroid[, mode])",
            "MACRO",
        ),
    ] {
        lua.globals().set(
            verb,
            lua.create_function(move |lua, args: MultiValue| {
                let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Nil);
                let key = super::binding_abi::optional_string(lua, &arg(0));
                let target = super::binding_abi::optional_string(lua, &arg(1));
                let (Some(key), Some(target)) = (key, target) else {
                    return Err(mlua::Error::runtime(usage));
                };
                let mode = lua_binding_mode(lua, args.get(2)).unwrap_or(0);
                set_command(lua, &key, &format!("{prefix} {target}"), mode)
            })?,
        )?;
    }
    // `SetBindingClick(key, button[, mouseButton][, mode])` (`0x563940`): `"CLICK
    // <button>:<mouseButton>"`, the mouse button `LeftButton` when absent.
    lua.globals().set(
        "SetBindingClick",
        lua.create_function(|lua, args: MultiValue| {
            const USAGE: &str =
                "Usage: SetBindingClick(\"KEY\", \"buttonName\"[, \"mouseButton\"][, mode])";
            let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Nil);
            let key = super::binding_abi::optional_string(lua, &arg(0));
            let button = super::binding_abi::optional_string(lua, &arg(1));
            let (Some(key), Some(button)) = (key, button) else {
                return Err(mlua::Error::runtime(USAGE));
            };
            let mouse = super::binding_abi::optional_string(lua, &arg(2))
                .unwrap_or_else(|| "LeftButton".to_string());
            let mode = lua_binding_mode(lua, args.get(3)).unwrap_or(0);
            set_command(lua, &key, &format!("CLICK {button}:{mouse}"), mode)
        })?,
    )?;
    // `RunBinding(command[, "up"])`: the command's body through the command run, a release when the
    // second argument is `"up"` in any case, else a press. Not a hardware event, so the movement
    // functions' gate refuses unless a key's own body is already running.
    lua.globals().set(
        "RunBinding",
        lua.create_function(|lua, (command, state): (Value, Option<Value>)| {
            let command =
                super::binding_abi::string_arg(lua, command, "Usage: RunBinding(\"COMMAND\")")?;
            let up = state
                .as_ref()
                .and_then(|v| super::binding_abi::optional_string(lua, v))
                .is_some_and(|s| s.eq_ignore_ascii_case("up"));
            run_command(lua, &command, !up)?;
            Ok(())
        })?,
    )?;
    lua.globals().set(
        "GetBindingKey",
        lua.create_function(|lua, (command, mode): (String, Option<Value>)| {
            let model = crate::script::model_mut_of(lua);
            let kb = &model.keybinds;
            // `0x55e9b0`: the active walk unless argument 2 names a mode, every matching key.
            let mode = lua_binding_mode(lua, mode.as_ref());
            let mut out = Vec::new();
            for k in kb.keys_in_mode(&command, mode) {
                out.push(Value::String(lua.create_string(&k)?));
            }
            Ok(MultiValue::from_iter(out))
        })?,
    )?;
    lua.globals().set(
        "GetBindingAction",
        lua.create_function(
            |lua, (key, check_override, mode): (String, Option<Value>, Option<Value>)| {
                let model = crate::script::model_mut_of(lua);
                let key = key.to_ascii_uppercase();
                let mode = lua_binding_mode(lua, mode.as_ref());
                // `0x562490`: the override first, when the caller asks.
                let over = super::binding_abi::bool_or_default(check_override.as_ref(), false)
                    .then(|| model.override_bindings.active(&key))
                    .flatten();
                let name = over
                    .or_else(|| model.keybinds.lookup_command(&key, mode))
                    .unwrap_or("");
                lua.create_string(name)
            },
        )?,
    )?;
    // `GetBindingByKey(key[, mode])` (`0x5625f0`): the command bound to `key` or to its first
    // modifier reduction that has one (`0x5622e0`), else no value.
    lua.globals().set(
        "GetBindingByKey",
        lua.create_function(|lua, args: MultiValue| {
            let key = match args.front() {
                Some(Value::String(s)) => s.to_string_lossy(),
                Some(Value::Integer(i)) => i.to_string(),
                Some(Value::Number(n)) => super::binding_abi::lua_number_text(*n),
                _ => {
                    return Err(mlua::Error::runtime(
                        "Usage: GetBindingByKey(\"action\"[, mode])",
                    ))
                }
            };
            let mode = lua_binding_mode(lua, args.get(1));
            let model = crate::script::model_mut_of(lua);
            let found = reduced_keys(&key.to_ascii_uppercase())
                .into_iter()
                .find_map(|k| {
                    // `0x562140`: a key's override stands before its binding.
                    model
                        .override_bindings
                        .active(&k)
                        .map(str::to_string)
                        .or_else(|| model.keybinds.lookup_command(&k, mode).map(str::to_string))
                });
            match found {
                Some(c) => Ok(MultiValue::from_iter([Value::String(
                    lua.create_string(c)?,
                )])),
                None => Ok(MultiValue::new()),
            }
        })?,
    )?;
    // `LoadBindings` and `SaveBindings` copy a set through `0x562b80`, which asks kind 13 first.
    lua.globals().set(
        "LoadBindings",
        lua.create_function(|lua, set: NumArg| {
            // A bare `lua_tonumber`, so a non-number is set 0, then `_ftol2` (`0x564082`); a set of
            // 3 or more is a usage error before the copy is reached (`0x564087`, `0x564092`), the
            // test signed. Deviation: a negative set copies nothing, where the reference's copy
            // reads the records before its array (`0x562bda`).
            let set = super::binding_abi::ftol(super::binding_abi::bare_number(lua, set));
            if set >= 3 {
                return Err(mlua::Error::RuntimeError(
                    "Usage: LoadBindings(0||1||2)".into(),
                ));
            }
            let set = set as u32;
            if super::taint::lockdown_allows(lua) {
                let mut model = crate::script::model_mut_of(lua);
                model.keybinds.load(set);
                model.keybinds.dirty_sets |= 1;
                // The copy into the live set signals and marks it (`0x562b80` at `0x5640a8`).
                model.raise("UPDATE_BINDINGS", Vec::new());
            }
            Ok(())
        })?,
    )?;
    // `0x5640c0`: the current set moves before the copy is asked, so a refused save still makes
    // `which` current.
    lua.globals().set(
        "SaveBindings",
        lua.create_function(|lua, which: NumArg| {
            // A bare `lua_tonumber` and `_ftol2` (`0x5640d3`); anything but 1 or 2 is a usage error
            // (`0x5640e4`).
            let which = super::binding_abi::ftol(super::binding_abi::bare_number(lua, which));
            let which = match which {
                1 | 2 => which as u32,
                _ => {
                    return Err(mlua::Error::RuntimeError(
                        "Usage: SaveBindings(1||2)".into(),
                    ))
                }
            };
            if super::taint::lockdown_allows(lua) {
                crate::script::model_mut_of(lua).keybinds.save(which);
            } else if which == 1 || which == 2 {
                crate::script::model_mut_of(lua).keybinds.current_set = which;
            }
            Ok(())
        })?,
    )?;
    lua.globals().set(
        "GetCurrentBindingSet",
        lua.create_function(|lua, ()| {
            let model = crate::script::model_mut_of(lua);
            Ok(model.keybinds.current_set)
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{parse_bindings_wtf, reduced_keys};
    use crate::bindings_xml::parse;
    use crate::script::UiScript;

    /// The reduction tries every modifier subset, most first, ending on the bare key.
    #[test]
    fn a_chord_reduces_through_its_modifier_subsets() {
        assert_eq!(reduced_keys("W"), ["W"]);
        assert_eq!(reduced_keys("SHIFT-W"), ["SHIFT-W", "W"]);
        assert_eq!(
            reduced_keys("ALT-CTRL-W"),
            ["ALT-CTRL-W", "CTRL-W", "ALT-W", "W"]
        );
        assert_eq!(reduced_keys("-"), ["-"]);
    }

    /// Three commands in the reference's shape, bodies counting their runs, and their defaults.
    const CORE: &str = r#"<Bindings>
        <Binding name="MOVEFORWARD" runOnUp="true" header="MOVEMENT">
            FWD_LAST = keystate
        </Binding>
        <Binding name="JUMP">JUMPS = (JUMPS or 0) + 1</Binding>
        <Binding name="CAMERAZOOMIN" header="CAMERA">ZOOMS = (ZOOMS or 0) + 1</Binding>
    </Bindings>"#;
    const DEFAULTS: &str = "bind W MOVEFORWARD\r\nbind UP MOVEFORWARD\r\nbind SPACE JUMP\r\n\
                            bind NUMPAD0 JUMP\r\nbind MOUSEWHEELUP CAMERAZOOMIN\r\n";

    fn script() -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_default_bindings(parse_bindings_wtf(DEFAULTS));
        s.load_binding_set(1);
        s.register_bindings(&parse(CORE).unwrap());
        s
    }

    /// Every row `GetBinding` answers, each as its values in order.
    fn rows(s: &UiScript) -> Vec<Vec<String>> {
        s.eval(
            "local out = {} \
             for i = 1, GetNumBindings() do out[i] = { GetBinding(i) } end \
             return out",
        )
        .unwrap()
    }

    fn row(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    #[test]
    fn the_list_reads_like_the_reference() {
        let s = script();
        // A header row answers its name alone; a command, its name and then every key, no category.
        assert_eq!(
            rows(&s),
            [
                row(&["HEADER_MOVEMENT"]),
                row(&["MOVEFORWARD", "W", "UP"]),
                row(&["JUMP", "SPACE", "NUMPAD0"]),
                row(&["HEADER_CAMERA"]),
                row(&["CAMERAZOOMIN", "MOUSEWHEELUP"]),
            ]
        );
        // Every key, not two.
        s.run(r#"SetBinding("F", "JUMP")"#).unwrap();
        assert_eq!(rows(&s)[2], row(&["JUMP", "SPACE", "NUMPAD0", "F"]));
        assert!(s
            .eval::<bool>("return GetBinding(0) == nil and GetBinding(6) == nil")
            .unwrap());
        assert_eq!(
            s.eval::<String>(r#"return GetBindingAction("NUMPAD0")"#)
                .unwrap(),
            "JUMP"
        );
        assert_eq!(
            s.eval::<String>(r#"return GetBindingAction("G")"#).unwrap(),
            "",
            "an unbound key reads as the empty command, like the client"
        );
    }

    /// The core file is read as the reference reads it: a first row with no header files under
    /// none, where an addon's opens a row of its own name (the deviation on `register`).
    #[test]
    fn the_core_file_opens_no_header_of_its_own() {
        let s = UiScript::new().unwrap();
        s.register_bindings(
            &parse(r#"<Bindings><Binding name="A">x()</Binding></Bindings>"#).unwrap(),
        );
        assert_eq!(rows(&s), [row(&["A"])]);
    }

    #[test]
    fn set_binding_steals_and_refuses_only_a_key_string_that_is_not_a_key() {
        let s = script();
        let g0 = s.keybinds_generation();
        // W leaves MOVEFORWARD (UP slides up) and joins the end of JUMP's list.
        assert!(s
            .eval::<bool>(r#"return SetBinding("W", "JUMP") == 1"#)
            .unwrap());
        assert!(s
            .eval::<bool>(
                r#"local k1, k2 = GetBindingKey("MOVEFORWARD"); return k1 == "UP" and k2 == nil"#
            )
            .unwrap());
        assert_eq!(
            s.eval::<String>(r#"return GetBindingAction("W")"#).unwrap(),
            "JUMP"
        );
        s.run(r#"SetBinding("SPACE")"#).unwrap();
        assert_eq!(
            s.eval::<String>(r#"return GetBindingAction("SPACE")"#)
                .unwrap(),
            ""
        );
        // The command is never read: a name no file declared is stored and answered.
        assert!(s
            .eval::<bool>(r#"return SetBinding("CTRL-Y", "TOGGLESTATS") == 1"#)
            .unwrap());
        assert_eq!(
            s.eval::<String>(r#"return GetBindingAction("CTRL-Y")"#)
                .unwrap(),
            "TOGGLESTATS"
        );
        // The wheel binds to a `runOnUp` command: the reference never reads the command.
        assert!(s
            .eval::<bool>(r#"return SetBinding("SHIFT-MOUSEWHEELUP", "MOVEFORWARD") == 1"#)
            .unwrap());
        assert!(s
            .eval::<bool>(r#"return SetBinding("MOUSEWHEELDOWN", "CAMERAZOOMIN") == 1"#)
            .unwrap());
        // Refused by the key-string validator, on the pure unbind too.
        for bad in ["SHIFT", "ALT", "UNKNOWN", "SCROLLLOCK", "SHIFT-LEFTBRACKET"] {
            assert!(
                s.eval::<bool>(&format!(r#"return SetBinding("{bad}", "JUMP") == nil"#))
                    .unwrap(),
                "{bad} is not a bindable key string"
            );
            assert!(
                s.eval::<bool>(&format!(r#"return SetBinding("{bad}") == nil"#))
                    .unwrap(),
                "{bad} fails the same validator on the pure unbind"
            );
        }
        for good in [
            "SHIFT-CTRL-ALT-K",
            "CTRL-SHIFT-K",
            "-",
            "BUTTON5",
            "NUMPAD7",
            "F11",
            "NUMPADEQUALS",
            "PRINTSCREEN",
        ] {
            assert!(
                s.eval::<bool>(&format!(r#"return SetBinding("{good}", "JUMP") == 1"#))
                    .unwrap(),
                "{good} is a bindable key string"
            );
        }
        assert!(s
            .eval::<bool>(r#"return SetBinding("LEFTBRACKET", "JUMP") == 1"#)
            .unwrap());
        assert_eq!(
            s.eval::<String>(r#"return GetBindingAction("[")"#).unwrap(),
            "JUMP",
            "the alias is normalized to its literal character before it is stored"
        );
        // The validator is case-sensitive: a lower-case key string is refused.
        assert!(s
            .eval::<bool>(r#"return SetBinding("shift-w", "JUMP") == nil"#)
            .unwrap());
        assert!(
            s.keybinds_generation() > g0,
            "mutations bump the generation"
        );
    }

    #[test]
    fn the_three_set_model_loads_saves_and_deletes_like_the_reference() {
        let s = script();
        assert_eq!(s.current_binding_set(), 1);
        assert!(!s.character_bindings_exist());
        s.run(r#"SetBinding("F", "JUMP")"#).unwrap();
        s.run("SaveBindings(2)").unwrap();
        assert_eq!(s.current_binding_set(), 2);
        assert!(s.character_bindings_exist());
        assert_eq!(
            s.binding_sets_dirty(),
            1 << 2,
            "the character's file is owed"
        );
        // Reset To Default keeps the character set current.
        s.run("LoadBindings(0)").unwrap();
        assert_eq!(
            s.eval::<String>(r#"return GetBindingAction("F")"#).unwrap(),
            ""
        );
        assert_eq!(
            s.eval::<String>(r#"return GetBindingAction("W")"#).unwrap(),
            "MOVEFORWARD"
        );
        assert_eq!(s.current_binding_set(), 2);
        // Cancel reloads the saved character set.
        s.run("LoadBindings(2)").unwrap();
        assert_eq!(
            s.eval::<String>(r#"return GetBindingAction("F")"#).unwrap(),
            "JUMP"
        );
        // Saving the account set drops the character set, the confirmed delete.
        s.run("SaveBindings(1)").unwrap();
        assert_eq!(s.current_binding_set(), 1);
        assert!(!s.character_bindings_exist());
        assert_eq!(s.binding_sets_dirty() & 0b110, 0b110, "both files are owed");
    }

    /// `LoadBindings` of a set past 2 is a usage error raised before the copy (`0x564087`,
    /// `0x564092`): the live table, the dirty bits and the event listeners never hear of it.
    #[test]
    fn load_bindings_past_set_two_is_a_usage_error() {
        let s = script();
        s.run(
            r#"HEARD = 0 local f = CreateFrame("Frame") f:RegisterEvent("UPDATE_BINDINGS")
               f:SetScript("OnEvent", function() HEARD = HEARD + 1 end)
               SetBinding("F", "JUMP")"#,
        )
        .unwrap();
        s.run("HEARD = 0").unwrap();
        let dirty = s.binding_sets_dirty();
        let err = s.run("LoadBindings(3)").unwrap_err().to_string();
        assert!(err.contains("Usage: LoadBindings(0||1||2)"), "{err}");
        assert_eq!(s.eval::<i64>("return HEARD").unwrap(), 0);
        assert_eq!(s.binding_sets_dirty(), dirty);
        assert_eq!(
            s.eval::<String>(r#"return GetBindingAction("F")"#).unwrap(),
            "JUMP"
        );
    }

    #[test]
    fn an_addons_bindings_xml_registers_as_ordinary_rows() {
        let mut s = script();
        let parsed = parse(
            r#"<Bindings>
                <Binding name="PROBEHOLD" runOnUp="true" header="PROBE">
                    PROBE_LAST = keystate
                </Binding>
                <Binding name="PROBEEDGE">PROBE_EDGE = 1</Binding>
                <Binding name="PROBEHIDDEN" hidden="true">Hidden();</Binding>
                <Binding name="MOVEFORWARD">HIJACKED = 1</Binding>
            </Bindings>"#,
        )
        .expect("well-formed");
        let g0 = s.keybinds_generation();
        s.register_addon_bindings("ProbeAddon", &parsed);
        assert!(
            s.keybinds_generation() > g0,
            "registration must move the generation — it is the app's re-derive-dispatch signal"
        );

        // Its header row, then two commands: the addon's `MOVEFORWARD` is skipped and
        // `PROBEHIDDEN` is not listed.
        assert_eq!(s.eval::<usize>("return GetNumBindings()").unwrap(), 8);
        assert_eq!(
            rows(&s)[5..],
            [
                row(&["HEADER_PROBE"]),
                row(&["PROBEHOLD"]),
                row(&["PROBEEDGE"])
            ]
        );
        assert!(s
            .eval::<bool>(
                r#"local k1, k2 = GetBindingKey("MOVEFORWARD"); return k1 == "W" and k2 == "UP""#
            )
            .unwrap());
        assert!(s.execute_binding("MOVEFORWARD", true).unwrap());
        assert!(
            s.eval::<bool>("return HIJACKED == nil").unwrap(),
            "the first definition keeps the name"
        );

        // The hidden row is not enumerated, but binds and is found by key.
        assert!(s
            .eval::<bool>(
                r#"for i = 1, GetNumBindings() do
                       if GetBinding(i) == "PROBEHIDDEN" then return false end
                   end
                   return true"#
            )
            .unwrap());
        assert!(s
            .eval::<bool>(r#"return SetBinding("H", "PROBEHIDDEN") == 1"#)
            .unwrap());
        assert_eq!(
            s.eval::<String>(r#"return GetBindingAction("H")"#).unwrap(),
            "PROBEHIDDEN"
        );

        // A duplicate's header is never read; a header already in the list is refused and the row
        // files under the open one; a hidden row's header is a row, since the header is written
        // before the hidden test.
        let parsed = parse(
            r#"<Bindings>
                <Binding name="JUMP" header="DUPLICATE">Dup();</Binding>
                <Binding name="PROBEAGAIN" header="PROBE">Again();</Binding>
                <Binding name="PROBEHIDDENHEAD" header="QUIET" hidden="true">Quiet();</Binding>
            </Bindings>"#,
        )
        .expect("well-formed");
        s.register_addon_bindings("ProbeMore", &parsed);
        assert_eq!(
            rows(&s)[8..],
            [row(&["PROBEAGAIN"]), row(&["HEADER_QUIET"])]
        );

        // A file with no header opens a row of the addon's name (the deviation on `register`).
        let parsed = parse(r#"<Bindings><Binding name="LIBKEY">Lib();</Binding></Bindings>"#)
            .expect("well-formed");
        s.register_addon_bindings("ProbeLib", &parsed);
        assert_eq!(
            rows(&s)[10..],
            [row(&["HEADER_ProbeLib"]), row(&["LIBKEY"])]
        );
    }

    /// The Mac build keeps the `platform="mac"` rows and their headers and drops the PC ones.
    #[test]
    fn the_mac_build_registers_the_mac_rows() {
        let s = UiScript::new_on(crate::script::ClientOs::Mac).unwrap();
        let parsed = parse(
            r#"<Bindings>
                <Binding name="PROBEHERE" platform="Windows">Here();</Binding>
                <Binding name="PROBEMAC" platform="mac" header="ITUNES_REMOTE">Mac();</Binding>
                <Binding name="PROBEANYWHERE">Anywhere();</Binding>
            </Bindings>"#,
        )
        .unwrap();
        s.register_bindings(&parsed);

        let names: Vec<String> = s.keybind_snapshot().into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["PROBEMAC", "PROBEANYWHERE"]);
        assert!(rows(&s).contains(&row(&["HEADER_ITUNES_REMOTE"])));
    }

    /// The PC build's filter (against `"windows"`), so the stock `platform="mac"` iTunes rows are
    /// never commands.
    #[test]
    fn a_binding_for_another_platform_does_not_register() {
        let mut s = UiScript::new_on(crate::script::ClientOs::Pc).unwrap();
        let parsed = parse(
            r#"<Bindings>
                <Binding name="PROBEHERE" platform="Windows">Here();</Binding>
                <Binding name="PROBEMAC" platform="mac" header="ITUNES_REMOTE">Mac();</Binding>
                <Binding name="PROBEANYWHERE">Anywhere();</Binding>
            </Bindings>"#,
        )
        .unwrap();
        s.register_addon_bindings("Probe", &parsed);

        let names: Vec<String> = s.keybind_snapshot().into_iter().map(|(n, _)| n).collect();
        assert!(names.iter().any(|n| n == "PROBEHERE"), "{names:?}");
        assert!(names.iter().any(|n| n == "PROBEANYWHERE"), "{names:?}");
        assert!(
            !names.iter().any(|n| n == "PROBEMAC"),
            "a foreign-platform row registered: {names:?}"
        );
        assert!(
            !rows(&s).contains(&row(&["HEADER_ITUNES_REMOTE"])),
            "the skipped node's header is never read"
        );
    }

    /// A stored set is the whole key table, as the reference's `bindings-cache.wtf` is: loading it
    /// replaces the live keys, and a key it lacks is unbound.
    #[test]
    fn host_seeding_feeds_load() {
        let mut s = script();
        s.seed_binding_set(1, Some(vec![("F".into(), "JUMP".into())]));
        s.load_binding_set(1);
        assert_eq!(
            s.eval::<String>(r#"return GetBindingAction("F")"#).unwrap(),
            "JUMP"
        );
        assert_eq!(
            s.eval::<String>(r#"return GetBindingAction("W")"#).unwrap(),
            ""
        );
        let snap = s.keybind_snapshot();
        assert_eq!(snap[1], ("JUMP".to_string(), vec!["F".to_string()]));
    }

    /// The `.wtf` reader: CR or LF ends a line, `bind ` opens one in any case, the key runs to the
    /// next space and the command is the rest; `SetBinding` then refuses a bad key and a later line
    /// steals an earlier one's key.
    #[test]
    fn a_bindings_wtf_reads_as_the_reference_reads_it() {
        let pairs = parse_bindings_wtf(
            "bind W MOVEFORWARD\r\nBIND UP MOVEFORWARD\n# a note\r\nbound X Y\r\n\
             bind SCROLLLOCK JUMP\r\nbind SPACE JUMP\r\nbind SPACE SITORSTAND\r\n",
        );
        assert_eq!(pairs.len(), 5, "{pairs:?}");
        let mut s = UiScript::new().unwrap();
        s.set_default_bindings(pairs);
        assert_eq!(
            s.default_bindings(),
            [
                ("W".to_string(), "MOVEFORWARD".to_string()),
                ("UP".to_string(), "MOVEFORWARD".to_string()),
                ("SPACE".to_string(), "SITORSTAND".to_string()),
            ]
        );
    }

    /// `RunBinding(command[, "up"])` runs the body through the command run in the call: `keystate`
    /// set for the run and nil after, a release only for a `runOnUp` command, an unknown name a
    /// no-op, no name an error.
    #[test]
    fn run_binding_runs_the_body_in_the_call() {
        let s = script();
        s.run(r#"RunBinding("JUMP") RunBinding("JUMP", "up") RunBinding("NOSUCHCOMMAND")"#)
            .unwrap();
        assert_eq!(s.eval::<i64>("return JUMPS").unwrap(), 1);
        s.run(r#"RunBinding("moveforward")"#).unwrap();
        assert_eq!(s.eval::<String>("return FWD_LAST").unwrap(), "down");
        s.run(r#"RunBinding("MOVEFORWARD", "UP")"#).unwrap();
        assert_eq!(s.eval::<String>("return FWD_LAST").unwrap(), "up");
        assert!(s.eval::<bool>("return keystate == nil").unwrap());
        let err = s.run("RunBinding()").unwrap_err().to_string();
        assert!(err.contains(r#"Usage: RunBinding("COMMAND")"#), "{err}");
        // Nested, the inner run's nil is what the outer body sees after it: nothing restores.
        s.register_bindings(
            &parse(
                r#"<Bindings><Binding name="OUTER">
                    RunBinding("JUMP") OUTER_AFTER = tostring(keystate)
                </Binding></Bindings>"#,
            )
            .unwrap(),
        );
        assert!(s.execute_binding("OUTER", true).unwrap());
        assert_eq!(s.eval::<String>("return OUTER_AFTER").unwrap(), "nil");
    }

    /// `execute_binding` is the binding execute's command run: the press runs, the release runs
    /// only a `runOnUp` body, and nothing ran answers false.
    #[test]
    fn execute_binding_answers_whether_a_body_ran() {
        let s = script();
        assert!(s.execute_binding("JUMP", true).unwrap());
        assert!(!s.execute_binding("JUMP", false).unwrap());
        assert!(s.execute_binding("MOVEFORWARD", false).unwrap());
        assert!(!s.execute_binding("TOGGLESTATS", true).unwrap());
        assert_eq!(s.eval::<i64>("return JUMPS").unwrap(), 1);
    }
}

#[cfg(test)]
mod addon_persistence_tests {
    use crate::bindings_xml::Binding;
    use crate::script::UiScript;

    fn binding(name: &str) -> Binding {
        Binding {
            name: name.into(),
            header: None,
            run_on_up: false,
            hidden: false,
            platform: None,
            body: "AddonBindingRan = true".into(),
        }
    }

    fn keys(s: &UiScript, name: &str) -> Vec<String> {
        s.keybind_snapshot()
            .into_iter()
            .find(|(n, _)| n == name)
            .map(|(_, k)| k)
            .unwrap_or_default()
    }

    /// The stored set is seeded at boot, before the addon's `Bindings.xml` registers at world
    /// entry; the keys are their own table, so the chord is there when the command arrives.
    #[test]
    fn an_addon_binding_restores_its_stored_chord_registered_after_the_seed() {
        let mut s = UiScript::new().unwrap();
        s.seed_binding_set(
            1,
            Some(vec![
                ("SPACE".into(), "JUMP".into()),
                ("CTRL-X".into(), "MYADDONTOGGLE".into()),
            ]),
        );
        s.load_binding_set(1);
        s.register_addon_bindings("MyAddon", &[binding("MYADDONTOGGLE")]);
        assert_eq!(keys(&s, "MYADDONTOGGLE"), ["CTRL-X"]);
        assert!(s.execute_binding("MYADDONTOGGLE", true).unwrap());
    }

    #[test]
    fn an_addon_binding_with_no_stored_chord_registers_unbound() {
        let mut s = UiScript::new().unwrap();
        s.seed_binding_set(1, Some(vec![("Q".into(), "SOMETHINGELSE".into())]));
        s.load_binding_set(1);
        s.register_addon_bindings("MyAddon", &[binding("MYADDONTOGGLE")]);
        assert!(keys(&s, "MYADDONTOGGLE").is_empty());
    }

    #[test]
    fn the_character_set_wins_for_an_addon_command() {
        let mut s = UiScript::new().unwrap();
        s.seed_binding_set(1, Some(vec![("CTRL-X".into(), "MYADDONTOGGLE".into())]));
        s.seed_binding_set(2, Some(vec![("ALT-Z".into(), "MYADDONTOGGLE".into())]));
        s.load_binding_set(2);
        s.register_addon_bindings("MyAddon", &[binding("MYADDONTOGGLE")]);
        assert_eq!(keys(&s, "MYADDONTOGGLE"), ["ALT-Z"]);
    }

    /// `0x5635e0` to `0x563940`: each setter binds its prefixed command on the live set, answers 1
    /// or nil as `SetBinding` does, and raises its usage without a key and a target.
    #[test]
    fn the_command_setters_bind_their_prefixed_commands() {
        let s = UiScript::new().unwrap();
        let answers: String = s
            .eval(
                "return table.concat({ tostring(SetBindingSpell('SHIFT-1', 'Fireball')), \
                 tostring(SetBindingItem('2', 'Hearthstone')), tostring(SetBindingMacro('3', 7)), \
                 tostring(SetBindingClick('4', 'MyButton')), \
                 tostring(SetBindingClick('5', 'MyButton', 'RightButton', 2)), \
                 tostring(SetBindingSpell('SHIFT-LEFTBRACKET', 'Fireball')) }, ' ')",
            )
            .unwrap();
        assert_eq!(
            answers, "1 1 1 1 1 nil",
            "a key the validator refuses answers nil"
        );
        for (key, command) in [
            ("SHIFT-1", "SPELL Fireball"),
            ("2", "ITEM Hearthstone"),
            ("3", "MACRO 7"),
            ("4", "CLICK MyButton:LeftButton"),
        ] {
            let got: String = s
                .eval(&format!("return GetBindingAction('{key}')"))
                .unwrap();
            assert_eq!(got, command, "{key}");
        }
        // Key `'5'` was bound into Lua mode 2 (internal mode 1, inactive until enabled).
        assert_eq!(
            s.eval::<String>("return GetBindingAction('5')").unwrap(),
            ""
        );
        assert_eq!(
            s.eval::<String>("return GetBindingAction('5', false, 2)")
                .unwrap(),
            "CLICK MyButton:RightButton"
        );
        for call in [
            "SetBindingSpell('1')",
            "SetBindingItem(nil, 'x')",
            "SetBindingMacro({}, 1)",
            "SetBindingClick('1')",
        ] {
            assert!(s.run(call).is_err(), "{call}");
        }
    }

    /// `0x562ed0`, `0x562b80`: tainted code in combat binds, loads and saves nothing, and the
    /// blocked event names it; secure code still binds, and out of combat the addon does too.
    #[test]
    fn a_tainted_bind_in_combat_is_refused() {
        let mut s = UiScript::new().unwrap();
        s.run(
            "Blocked = {} \
             local f = CreateFrame('Frame') f:RegisterEvent('ADDON_ACTION_BLOCKED') \
             f:SetScript('OnEvent', function(_, _, who, what) Blocked[#Blocked + 1] = who .. '|' .. what end)",
        )
        .unwrap();
        s.set_regen_enabled(false);
        s.with_addon_owner("TaintTest", || {
            s.run(
                "R1 = SetBinding('F', 'JUMP') R2 = SetBindingSpell('G', 'Fireball') \
                 LoadBindings(0) SaveBindings(2)",
            )
        })
        .unwrap();
        assert_eq!(s.eval::<Option<i64>>("return R1").unwrap(), None);
        assert_eq!(s.eval::<Option<i64>>("return R2").unwrap(), None);
        assert_eq!(
            s.eval::<String>("return GetBindingAction('F')").unwrap(),
            ""
        );
        assert_eq!(
            s.eval::<Vec<String>>("return Blocked").unwrap(),
            [
                "TaintTest|SetBinding()",
                "TaintTest|SetBindingSpell()",
                "TaintTest|LoadBindings()",
                "TaintTest|SaveBindings()",
            ]
        );
        assert_eq!(s.binding_sets_dirty(), 0, "no save was copied");
        assert_eq!(
            s.current_binding_set(),
            2,
            "the refused save still moved the set"
        );
        assert_eq!(s.eval::<i64>("return SetBinding('F', 'JUMP')").unwrap(), 1);
        s.set_regen_enabled(true);
        s.with_addon_owner("TaintTest", || s.run("SetBindingItem('H', 'Hearthstone')"))
            .unwrap();
        assert_eq!(
            s.eval::<String>("return GetBindingAction('H')").unwrap(),
            "ITEM Hearthstone"
        );
    }

    /// 12340 reads every mode argument with `lua_isnumber`, `lua_tonumber` and `_ftol2`, less one,
    /// at most 3 unsigned (`0x55e927`, `0x563558`, `0x563633`, `0x563993`, `0x55e9ee`,
    /// `0x562587`, `0x56262d`): a numeric string by Lua's own conversion, so `"0x2"` is mode 2,
    /// and anything past the i32 range or NaN the default.
    #[test]
    fn the_mode_arguments_take_12340s_read() {
        let s = crate::script::UiScript::new().unwrap();
        s.run(
            r#"
            SetBinding("F", "JUMP", "0x2")
            SetBinding("G", "JUMP", 4294967298)
            SetBinding("H", "JUMP", 0/0)
            SetBindingClick("J", "SomeButton", nil, "0x2")
            "#,
        )
        .unwrap();
        let action = |key: &str, mode: &str| {
            s.eval::<String>(&format!("return GetBindingAction('{key}', false, {mode})"))
                .unwrap()
        };
        assert_eq!(action("F", "2"), "JUMP");
        assert_eq!(action("F", "1"), "");
        assert_eq!(action("F", "'0x2'"), "JUMP");
        assert_eq!(
            action("G", "1"),
            "JUMP",
            "past the i32 range is mode 0's default"
        );
        assert_eq!(action("H", "1"), "JUMP", "NaN is mode 0's default");
        assert_eq!(action("J", "2"), "CLICK SomeButton:LeftButton");
        assert_eq!(
            s.eval::<String>("return GetBindingByKey('F', ' 0x2 ')")
                .unwrap(),
            "JUMP"
        );
        assert_eq!(
            s.eval::<Option<String>>("return (GetBindingKey('JUMP', '0x2'))")
                .unwrap()
                .as_deref(),
            Some("F")
        );
    }

    /// `#1695` (`0x55e470`, `0x55e550`): modes 1..=3 layer over mode 0 only while enabled,
    /// `SetBinding*`/`GetBinding*` take 1-based Lua modes `1..=4`, and toggling a mode fires
    /// `UPDATE_BINDINGS` on an edge only.
    #[test]
    fn binding_modes_layer_over_mode_zero_and_signal_on_edge() {
        let mut s = crate::script::UiScript::new().unwrap();
        s.run(
            r#"
            UPDATES = 0
            local f = CreateFrame("Frame")
            f:RegisterEvent("UPDATE_BINDINGS")
            f:SetScript("OnEvent", function() UPDATES = UPDATES + 1 end)
            SetBinding("F", "JUMP")
            SetBinding("F", "MOVEFORWARD", 2)
            "#,
        )
        .unwrap();
        s.run("UPDATES = 0").unwrap();

        // Mode 1 (Lua mode 2) is inactive until enabled: active lookup sees mode 0, explicit mode 2 sees mode 1.
        assert!(!s.binding_mode_enabled(1));
        assert_eq!(
            s.eval::<String>("return GetBindingAction('F')").unwrap(),
            "JUMP"
        );
        assert_eq!(
            s.eval::<String>("return GetBindingAction('F', false, 2)")
                .unwrap(),
            "MOVEFORWARD"
        );
        assert_eq!(
            s.eval::<String>("return GetBindingByKey('F')").unwrap(),
            "JUMP"
        );
        assert_eq!(
            s.eval::<String>("return GetBindingByKey('F', 2)").unwrap(),
            "MOVEFORWARD"
        );

        // Enabling mode 1 bumps generation, fires UPDATE_BINDINGS once, and shadows mode 0.
        let g0 = s.keybinds_generation();
        assert!(s.set_binding_mode(1, true));
        assert!(
            !s.set_binding_mode(1, true),
            "no-op repeat does not fire again"
        );
        assert!(s.binding_mode_enabled(1));
        assert!(s.keybinds_generation() > g0);
        assert_eq!(s.eval::<i64>("return UPDATES").unwrap(), 1);
        assert_eq!(
            s.eval::<String>("return GetBindingAction('F')").unwrap(),
            "MOVEFORWARD"
        );
        assert_eq!(
            s.eval::<String>("return GetBindingByKey('F')").unwrap(),
            "MOVEFORWARD"
        );
        assert_eq!(
            s.binding_keys()
                .into_iter()
                .rfind(|(k, _)| k == "F")
                .map(|(_, c)| c),
            Some("MOVEFORWARD".to_string())
        );

        // Disabling mode 1 restores mode 0 and fires UPDATE_BINDINGS once.
        assert!(s.set_binding_mode(1, false));
        assert!(!s.set_binding_mode(1, false));
        assert!(!s.binding_mode_enabled(1));
        assert_eq!(s.eval::<i64>("return UPDATES").unwrap(), 2);
        assert_eq!(
            s.eval::<String>("return GetBindingAction('F')").unwrap(),
            "JUMP"
        );
    }

    /// `GetBindingKey` (`0x55e9b0`) reads the active walk by default and every key, an explicit
    /// mode that mode's slot; `GetBinding` (`0x55e8d0`) reads mode 0 unless told otherwise.
    #[test]
    fn binding_key_lookups_follow_the_mode() {
        let mut s = crate::script::UiScript::new().unwrap();
        s.run(
            r#"
            SetBinding("Z", "PROBE_ONE")
            SetBinding("X", "PROBE_ONE")
            SetBinding("V", "PROBE_ONE")
            SetBinding("Z", "PROBE_TWO", 2)
            "#,
        )
        .unwrap();
        let keys = |s: &crate::script::UiScript, chunk: &str| -> Vec<String> {
            s.eval::<mlua::MultiValue>(chunk)
                .unwrap()
                .into_iter()
                .filter_map(|v| v.as_string().map(|s| s.to_string_lossy()))
                .collect()
        };
        // Mode 1 off: all three keys, past the old two-key cap.
        assert_eq!(
            keys(&s, "return GetBindingKey('PROBE_ONE')"),
            ["Z", "X", "V"]
        );
        assert!(keys(&s, "return GetBindingKey('PROBE_TWO')").is_empty());
        assert_eq!(keys(&s, "return GetBindingKey('PROBE_TWO', 2)"), ["Z"]);
        // Mode 1 on: Z answers its mode-1 command in the active walk, and PROBE_ONE's index 0
        // (Z's in mode 0) is empty there, so the walk stops before X and V (`0x55e9b0`).
        assert!(s.set_binding_mode(1, true));
        assert!(keys(&s, "return GetBindingKey('PROBE_ONE')").is_empty());
        assert_eq!(keys(&s, "return GetBindingKey('PROBE_TWO')"), ["Z"]);
        assert_eq!(
            keys(&s, "return GetBindingKey('PROBE_ONE', 1)"),
            ["Z", "X", "V"]
        );
    }

    /// An unbind in a higher mode binds `NONE` there (`0x562ed0`), which the active walk takes as
    /// a hit (`0x55e470`): the key stops reaching mode 0's command while the mode is on.
    #[test]
    fn an_unbind_in_a_higher_mode_shadows_the_lower_modes() {
        let mut s = crate::script::UiScript::new().unwrap();
        s.run(r#"SetBinding("Z", "PROBE_ONE") SetBinding("Z", nil, 2)"#)
            .unwrap();
        let action =
            |s: &crate::script::UiScript| s.eval::<String>("return GetBindingAction('Z')").unwrap();
        assert_eq!(action(&s), "PROBE_ONE");
        assert!(s.set_binding_mode(1, true));
        assert_eq!(action(&s), "NONE");
        assert_eq!(
            s.eval::<String>("return GetBindingAction('Z', false, 1)")
                .unwrap(),
            "PROBE_ONE"
        );
    }

    /// Binding a key to the command it holds leaves its key index (`0x562ed0` skips an equal
    /// command), so `GetBindingKey` keeps its order.
    #[test]
    fn a_rebind_to_the_same_command_keeps_the_keys_place() {
        let s = crate::script::UiScript::new().unwrap();
        s.run(
            r#"
            SetBinding("Z", "PROBE_ONE")
            SetBinding("X", "PROBE_ONE")
            SetBinding("Z", "PROBE_ONE")
            "#,
        )
        .unwrap();
        let keys: Vec<String> = s
            .eval::<mlua::MultiValue>("return GetBindingKey('PROBE_ONE')")
            .unwrap()
            .into_iter()
            .filter_map(|v| v.as_string().map(|s| s.to_string_lossy()))
            .collect();
        assert_eq!(keys, ["Z", "X"]);
    }
}
