//! The macro records' bindings kept up to date: the parse at each body set (`0x5663a0`) and the
//! resolve (`0x5650c0`) at each of its callers, the parse itself, the book's pass (`0x566160`), the
//! item update's (`0x5aa5c0`) and the dynamic macros' each frame (`0x566660`).

use std::collections::{BTreeSet, HashMap, HashSet};

use bevy::prelude::*;

use benilla_protocol::messages::ACTION_KIND_MACRO;
use benilla_protocol::ObjectFields;
use benilla_ui::script::{
    resolve_spell_by_name_with_pet, MacroChange, MacroPick, MacroResolve, MacroState, MacroTooltip,
    PetBookState, SpellBookState, UiScript, MAX_ACCOUNT_MACROS, MAX_MACRO_INDEX,
};

use crate::items::{Items, RandomProperties};
use crate::windows::action::ActionSlots;
use crate::windows::chat::commands::SlashCommands;
use benilla_session::net::NetCommands;
use benilla_ui::frames::chat::commands::MacroCommandKind;
use benilla_ui::frames::items::ObjectLookup;

use super::MacroBoundSpells;
use benilla_ui::frames::macros::run::{
    self, BoundSpell, ItemAt, MacroLookups, PickedLine, Program,
};

/// The backpack's first slot in the player's own run.
const BACKPACK_FIRST: u8 = 23;

/// `ITEM_FIELD_FLAGS` wrapped, whose name takes no random suffix (`0x70aa40`).
const ITEM_FIELD_FLAG_WRAPPED: u32 = 0x8;

/// What the resolves keep beside the bindings.
#[derive(Default)]
pub(crate) struct MacroParses {
    /// Each macro's parsed commands, by 1-based index.
    programs: HashMap<u32, Program>,
    /// Target guid set by `SetMacroItem`/`SetMacroSpell` (`[rec+0x578..+0x57c]`), by 1-based index.
    targets: HashMap<u32, u64>,
    /// The item-by-name table (`0x709de0`), which the macro resolve and the item verbs share.
    item_names: ItemByName,
}

impl MacroParses {
    pub(crate) fn forget_items(&mut self) {
        self.item_names.clear();
    }

    /// The item-by-name table.
    pub(crate) fn item_names(&self) -> &ItemByName {
        &self.item_names
    }
}

/// The item-by-name table (`0x709de0`): each item object's full name, random suffix included,
/// noted once its record is in, as its post-init does (`0x70aa40`), and kept after the item goes
/// until the world ends; a name a book spell takes is dropped (`0x541df0` -> `0x709e20`). The
/// first item to take a name keeps it, and names compare without case (`0x76ea40`). An item is
/// noted at the next read after it appears, behind a lock, so a `&self` reader can note.
#[derive(Default)]
pub(crate) struct ItemByName(std::sync::Mutex<NameTable>);

#[derive(Default)]
struct NameTable {
    names: HashMap<String, u32>,
    /// The item objects already noted, each once.
    noted: HashSet<u64>,
}

impl ItemByName {
    fn table(&self) -> std::sync::MutexGuard<'_, NameTable> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Note `held`'s items not yet noted, then read `name`: its entry, 0 for none.
    pub(crate) fn find(&self, name: &str, held: Option<&Held>) -> u32 {
        let mut table = self.table();
        if let Some(held) = held {
            held.note_names(&mut table);
        }
        table.names.get(&name.to_lowercase()).copied().unwrap_or(0)
    }

    /// The book's name add drops each item name a spell takes (`0x541df0` -> `0x709e20`).
    pub(crate) fn drop_names<'a>(&self, names: impl IntoIterator<Item = &'a str>) {
        let mut table = self.table();
        for name in names {
            table.names.remove(&name.to_lowercase());
        }
    }

    pub(crate) fn clear(&self) {
        *self.table() = NameTable::default();
    }
}

/// The book's name adds over `world` (`0x541df0`): our items already in are noted first, as
/// their post-init ran before, then each spell name drops the item name it shares (`0x709e20`).
pub(crate) fn drop_spell_names(world: &World, names: &[String]) {
    let Some(bound) = world.get_resource::<MacroBoundSpells>() else {
        return;
    };
    let objects = crate::windows::items::WorldObjects(world);
    let me = world
        .get_resource::<benilla_session::net::SelfGuid>()
        .and_then(|s| s.0)
        .and_then(|guid| objects.object(guid));
    if let (Some(me), Some(items), Some(commands)) = (
        me,
        world.get_resource::<Items>(),
        world.get_resource::<NetCommands>(),
    ) {
        let held = Held {
            me,
            objects: &objects,
            items,
            commands,
            props: world.get_resource::<RandomProperties>(),
        };
        held.note_names(&mut bound.1.item_names.table());
    }
    bound
        .1
        .item_names
        .drop_names(names.iter().map(String::as_str));
}

/// The player's items as a resolve reads them.
pub(crate) struct Held<'a> {
    pub(crate) me: &'a ObjectFields,
    pub(crate) objects: &'a dyn ObjectLookup,
    pub(crate) items: &'a Items,
    pub(crate) commands: &'a NetCommands,
    pub(crate) props: Option<&'a RandomProperties>,
}

impl Held<'_> {
    /// Add each held item not yet noted to the table, once its record is in (`0x70aa40`); an item
    /// whose record is not in is asked for and noted at a later read.
    fn note_names(&self, table: &mut NameTable) {
        for guid in benilla_ui::frames::items::held_guids(self.me, self.objects) {
            if table.noted.contains(&guid) {
                continue;
            }
            let Some(fields) = self.objects.object(guid) else {
                continue;
            };
            let Some(entry) = fields.object_entry() else {
                continue;
            };
            let Some(template) = self.items.template(entry, guid, self.commands) else {
                continue;
            };
            let roll = if fields.item_flags().unwrap_or(0) & ITEM_FIELD_FLAG_WRAPPED == 0 {
                fields.item_random_properties_id() as i32
            } else {
                0
            };
            let name = crate::items::item_display_name(&template.name, roll, self.props);
            table.noted.insert(guid);
            table.names.entry(name.to_lowercase()).or_insert(entry);
        }
    }

    fn entry_at(&self, at: ItemAt) -> Option<u32> {
        let guid = match at {
            ItemAt::Player(slot) if slot < BACKPACK_FIRST => self.me.player_inv_slot(slot),
            ItemAt::Player(slot) => self.me.player_pack_slot(slot - BACKPACK_FIRST),
            ItemAt::Bag { bag, slot } => {
                let bag = self.me.player_inv_slot(bag).filter(|&g| g != 0)?;
                let bag = self.objects.object(bag)?;
                let slot = u8::try_from(slot).ok()?;
                if u32::from(slot) >= bag.container_num_slots().unwrap_or(0) {
                    return None;
                }
                bag.container_slot(slot)
            }
        };
        self.objects
            .object(guid.filter(|&g| g != 0)?)?
            .object_entry()
    }
}

struct Lookups<'a> {
    names: &'a ItemByName,
    book: &'a SpellBookState,
    pet: Option<&'a PetBookState>,
    held: Option<&'a Held<'a>>,
}

impl MacroLookups for Lookups<'_> {
    fn item_by_name(&mut self, name: &str) -> u32 {
        if let Some(at) = name.find("item:") {
            let id = name[at + 5..]
                .bytes()
                .take_while(u8::is_ascii_digit)
                .fold(0u32, |n, d| {
                    n.saturating_mul(10).saturating_add(u32::from(d - b'0'))
                });
            return id;
        }
        self.names.find(name, self.held)
    }

    fn spell_by_name(&mut self, name: &str) -> Option<(u32, bool)> {
        resolve_spell_by_name_with_pet(self.book, self.pet, name)
    }

    fn item_at(&mut self, at: ItemAt) -> Option<u32> {
        self.held?.entry_at(at)
    }
}

/// Store the record's fields (`[rec+0x564]`, `[rec+0x568]`, `[rec+0x578]`): whether it moved (`0x5653c6`-`0x5653ea`).
fn store_binding(
    bindings: &mut HashMap<u32, BoundSpell>,
    targets: &mut HashMap<u32, u64>,
    index: u32,
    next: BoundSpell,
    target: u64,
) -> bool {
    let prev = bindings.get(&index).copied();
    let prev_target = targets.get(&index).copied().unwrap_or(0);
    let moved = prev != Some(next) || prev_target != target;
    if moved {
        bindings.insert(index, next);
        targets.insert(index, target);
    }
    moved
}

/// The line for the VM's scan `pick`: its index among the leading `[...]` lines; no pick reads the first line without `[`.
fn picked_from<'a>(program: &'a Program, pick: &'a MacroPick) -> Option<PickedLine<'a>> {
    match pick.line {
        Some(line) => program.commands.get(line as usize).map(|c| PickedLine {
            kind: c.kind,
            text: pick.text.as_str(),
        }),
        None => program
            .commands
            .iter()
            .find(|c| !c.text.starts_with('['))
            .map(|c| PickedLine {
                kind: c.kind,
                text: c.text.as_str(),
            }),
    }
}

/// The Lua-side resolve (`0x5650c0`) from the VM's pick and answer: the sequence text to query (`0x56522c`), or whether it moved.
pub(crate) fn resolve_lua(
    bound: &mut MacroBoundSpells,
    index: u32,
    pick: &MacroPick,
    answer: Option<&str>,
    book: &SpellBookState,
    pet: Option<&PetBookState>,
    held: Option<&Held>,
) -> MacroResolve {
    let MacroBoundSpells(
        bindings,
        MacroParses {
            programs,
            targets,
            item_names,
        },
    ) = bound;
    let Some(program) = programs.get(&index) else {
        return MacroResolve::Unchanged;
    };
    let picked = picked_from(program, pick);
    if let Some(line) = picked {
        if line.kind == MacroCommandKind::Sequence && answer.is_none() {
            return MacroResolve::Sequence(line.text.to_string());
        }
    }
    let mut lookups = Lookups {
        names: item_names,
        book,
        pet,
        held,
    };
    let next = run::resolve_line(picked, answer, &mut lookups);
    if store_binding(bindings, targets, index, next, pick.target) {
        MacroResolve::Moved(super::vm_bindings(bindings))
    } else {
        MacroResolve::Unchanged
    }
}

thread_local! {
    /// The lines copied out of a record so the record stays in the `World` while Lua scans (`0x5f0df0`); reused so a settled pass allocates nothing.
    static SCAN_LINES: std::cell::RefCell<Vec<(MacroCommandKind, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Fill `scratch` with `program`'s lines, keeping each string's buffer.
fn copy_lines(scratch: &mut Vec<(MacroCommandKind, String)>, program: &Program) {
    for (at, command) in program.commands.iter().enumerate() {
        match scratch.get_mut(at) {
            Some((kind, text)) => {
                *kind = command.kind;
                text.clear();
                text.push_str(&command.text);
            }
            None => scratch.push((command.kind, command.text.clone())),
        }
    }
    scratch.truncate(program.commands.len());
}

/// Run a Lua call with the records in the `World`, as 12340 keeps them on the macro nodes through `0x5f0df0` and `0x564900`; hooks read and write them, so take them back after.
fn with_records_live<R>(bound: &mut MacroBoundSpells, call: impl FnOnce() -> R) -> R {
    let lent = crate::ui_host::script::safe_world::with_world(|world| {
        world.insert_resource(std::mem::take(bound));
    });
    if lent.is_none() {
        return call();
    }
    let out = call();
    crate::ui_host::script::safe_world::with_world(|world| {
        if let Some(records) = world.remove_resource::<MacroBoundSpells>() {
            *bound = records;
        }
    });
    out
}

/// Resolve `index` with the World lent: options and sequence through `script` (`0x565100`-`0x56522c`), then lookups and record (`0x56519e`-`0x5653c6`).
fn resolve_staged(script: &mut UiScript, bound: &mut MacroBoundSpells, index: u32) -> bool {
    let mut scratch = SCAN_LINES.with(|lines| std::mem::take(&mut *lines.borrow_mut()));
    let moved = resolve_staged_with(script, bound, index, &mut scratch);
    SCAN_LINES.with(|lines| *lines.borrow_mut() = scratch);
    moved
}

/// `resolve_staged` over `scratch`, which holds the record's lines copied out so the record can stay in the `World` during Lua.
fn resolve_staged_with(
    script: &mut UiScript,
    bound: &mut MacroBoundSpells,
    index: u32,
    scratch: &mut Vec<(MacroCommandKind, String)>,
) -> bool {
    let Some(program) = bound.1.programs.get(&index) else {
        return false;
    };
    copy_lines(scratch, program);
    let pick = run::pick_line(
        scratch.iter().map(|(kind, text)| (*kind, text.as_str())),
        |options| with_records_live(bound, || script.evaluate_macro_options(options)),
    );
    let answer = run::sequence_text(pick.line)
        .map(|text| with_records_live(bound, || script.query_cast_sequence(text)));
    // A failed query leaves the sequence text as it stands (`0x5649d5`).
    let answer_text = match answer {
        Some(Some(step)) => Some(step),
        Some(None) => pick.line.map(|line| line.text.to_string()),
        None => None,
    };
    let resolved = crate::ui_host::script::safe_world::with_world(|world| {
        let book = world.get_resource::<crate::windows::spellbook::SpellBook>()?;
        let pet = world
            .get_resource::<crate::windows::pet::PetBar>()
            .zip(world.get_resource::<crate::windows::action::Spells>())
            .map(|(bar, spells)| crate::windows::pet_book::named_slots(bar, spells));
        let objects = crate::windows::items::WorldObjects(world);
        let me = world
            .get_resource::<benilla_session::net::SelfGuid>()
            .and_then(|s| s.0)
            .and_then(|guid| objects.object(guid));
        let held = match (
            me,
            world.get_resource::<Items>(),
            world.get_resource::<NetCommands>(),
        ) {
            (Some(me), Some(items), Some(commands)) => Some(Held {
                me,
                objects: &objects,
                items,
                commands,
                props: world.get_resource::<RandomProperties>(),
            }),
            _ => None,
        };
        let mut lookups = Lookups {
            names: &bound.1.item_names,
            book: &book.live.book,
            pet: pet.as_ref(),
            held: held.as_ref(),
        };
        Some(run::resolve_line(
            pick.line,
            answer_text.as_deref(),
            &mut lookups,
        ))
    });
    let Some(next) = resolved.flatten() else {
        return false;
    };
    store_binding(&mut bound.0, &mut bound.1.targets, index, next, pick.target)
}

impl MacroBoundSpells {
    /// The leading `[...]` lines of macro `index`'s parse (`0x565114`), in order.
    pub(crate) fn option_lines(&self, index: u32) -> Option<Vec<String>> {
        Some(
            self.1
                .programs
                .get(&index)?
                .leading_option_lines()
                .map(str::to_string)
                .collect(),
        )
    }

    /// Macro `index`'s target guid (`[rec+0x578]`), 0 for none.
    pub(crate) fn target(&self, index: u32) -> u64 {
        self.1.targets.get(&index).copied().unwrap_or(0)
    }

    /// Whether macro `index` is dynamic (`[rec+0x574]`).
    pub(crate) fn is_dynamic(&self, index: u32) -> bool {
        self.1.programs.get(&index).is_some_and(|p| p.dynamic)
    }

    /// What macro `index`'s action tooltip shows (`0x630d20`): the record's item and spell.
    pub(crate) fn tooltip(&self, index: u32) -> MacroTooltip {
        let Some(program) = self.1.programs.get(&index) else {
            return MacroTooltip::default();
        };
        let (item, spell) = match self.0.get(&index).copied().unwrap_or_default() {
            BoundSpell::None => (0, 0),
            BoundSpell::Unresolved => (0, -1),
            BoundSpell::Spell(id) | BoundSpell::PetSpell(id) => (0, id as i32),
            BoundSpell::Item(id) => (id, 0),
        };
        MacroTooltip {
            show_tooltip: program.show_tooltip,
            dynamic: program.dynamic,
            item,
            spell,
        }
    }

    /// `SetMacroItem(macro, item[, target])` (`0x5670d0`): resolves `item` via `0x709de0`, sets
    /// the macro's bound item (`BoundSpell::Item(id)` if `id > 0` else `BoundSpell::Unresolved`)
    /// and target guid, clears dynamic (`[rec+0x574] = 0`), and returns `(changed, resolved)`.
    pub(crate) fn set_item(
        &mut self,
        index: u32,
        item: &str,
        target: u64,
        held: Option<&Held>,
    ) -> (bool, bool) {
        let item_id = self.1.item_names.find(item, held);
        let next = if item_id > 0 {
            BoundSpell::Item(item_id)
        } else {
            BoundSpell::Unresolved
        };
        let prev = self.0.get(&index).copied().unwrap_or_default();
        let prev_target = self.1.targets.get(&index).copied().unwrap_or(0);
        let changed = prev != next || prev_target != target;
        if changed {
            self.0.insert(index, next);
            self.1.targets.insert(index, target);
        }
        if let Some(program) = self.1.programs.get_mut(&index) {
            program.dynamic = false;
        }
        (changed, item_id > 0)
    }

    /// `SetMacroSpell(macro, spell[, target])` (`0x567320`): resolves `spell` via `0x540200`, sets
    /// the macro's bound spell (`BoundSpell::Spell(id)` if `id > 0` else `BoundSpell::Unresolved`)
    /// and target guid, clears dynamic (`[rec+0x574] = 0`), and returns `(changed, resolved)`.
    pub(crate) fn set_spell(
        &mut self,
        index: u32,
        spell: &str,
        target: u64,
        book: &SpellBookState,
        pet: Option<&PetBookState>,
    ) -> (bool, bool) {
        let resolved = resolve_spell_by_name_with_pet(book, pet, spell);
        let next = match resolved {
            Some((id, true)) if id > 0 => BoundSpell::PetSpell(id),
            Some((id, false)) if id > 0 => BoundSpell::Spell(id),
            _ => BoundSpell::Unresolved,
        };
        let prev = self.0.get(&index).copied().unwrap_or_default();
        let prev_target = self.1.targets.get(&index).copied().unwrap_or(0);
        let changed = prev != next || prev_target != target;
        if changed {
            self.0.insert(index, next);
            self.1.targets.insert(index, target);
        }
        if let Some(program) = self.1.programs.get_mut(&index) {
            program.dynamic = false;
        }
        (changed, !matches!(next, BoundSpell::Unresolved))
    }

    /// Parse macro `index`'s body into its record (`0x565c40`), unresolved.
    fn parse(&mut self, table: &SlashCommands, index: u32, body: &str) {
        self.1
            .programs
            .insert(index, super::run::parse(table, body));
    }

    fn remove(&mut self, index: u32) -> (Option<BoundSpell>, Option<Program>, Option<u64>) {
        (
            self.0.remove(&index),
            self.1.programs.remove(&index),
            self.1.targets.remove(&index),
        )
    }
}

/// A macro verb's change: a body set parses (`0x565c40`), its resolve following (`0x5660c7`); a delete shifts later records (`0x566d50`).
pub(crate) fn apply_change(
    table: &SlashCommands,
    macros: &MacroState,
    bound: &mut MacroBoundSpells,
    change: MacroChange,
) {
    match change {
        MacroChange::Parsed(index) => match macros.get(index as usize) {
            Some(m) => {
                bound.parse(table, index, &m.body);
            }
            None => {
                bound.remove(index);
            }
        },
        MacroChange::Deleted(index) => {
            let last = if index as usize <= MAX_ACCOUNT_MACROS {
                MAX_ACCOUNT_MACROS
            } else {
                MAX_MACRO_INDEX
            } as u32;
            bound.remove(index);
            for later in index + 1..=last {
                let (binding, program, target) = bound.remove(later);
                if let Some(b) = binding {
                    bound.0.insert(later - 1, b);
                }
                if let Some(p) = program {
                    bound.1.programs.insert(later - 1, p);
                }
                if let Some(t) = target {
                    bound.1.targets.insert(later - 1, t);
                }
            }
        }
    }
}

/// The resolve from a handler or a frame with the World lent: options and sequence through `script`, then the lookups; whether moved.
fn find(world: &mut World, script: &mut UiScript, index: u32) -> bool {
    let Some(mut bound) = world.remove_resource::<MacroBoundSpells>() else {
        return false;
    };
    let moved = crate::ui_host::script::live::lend_world(world, script, |script| {
        resolve_staged(script, &mut bound, index)
    });
    world.insert_resource(bound);
    moved
}

/// Re-resolve one macro record in place (`0x5650c0`), syncing the VM copy if its binding moved
/// (`0x5aabdc` in `0x5aab90`).
pub(crate) fn find_one(world: &mut World, index: u32) {
    let Some(mut script) = vm(world) else {
        return;
    };
    if find(world, &mut script, index) {
        super::sync_vm_bindings(world);
    }
}

/// The loaded table parsed and resolved, each record as its body is set (`0x567f2e`), and the VM's
/// copy written.
pub(crate) fn parse_all(world: &mut World, script: &mut UiScript, macros: &MacroState) {
    let Some(mut bound) = world.remove_resource::<MacroBoundSpells>() else {
        return;
    };
    let mut indices = Vec::new();
    if let Some(table) = world.get_resource::<SlashCommands>() {
        bound.0.clear();
        bound.1.programs.clear();
        bound.1.targets.clear();
        for index in 1..=MAX_MACRO_INDEX as u32 {
            if let Some(m) = macros.get(index as usize) {
                bound.parse(table, index, &m.body);
                bound.0.insert(index, BoundSpell::None);
                indices.push(index);
            }
        }
    }
    world.insert_resource(bound);
    for index in indices {
        find(world, script, index);
    }
    if let Some(bound) = world.get_resource::<MacroBoundSpells>() {
        script.set_macro_bindings(super::vm_bindings(&bound.0));
    }
}

/// The 0-based bar slots holding macro `index`, in slot order.
fn slots_of(world: &World, index: u32) -> Vec<u8> {
    let mut slots: Vec<u8> = world
        .get_resource::<ActionSlots>()
        .map(|bar| {
            bar.buttons
                .values()
                .filter(|b| b.kind == ACTION_KIND_MACRO && b.action == index)
                .map(|b| b.slot)
                .collect()
        })
        .unwrap_or_default();
    slots.sort_unstable();
    slots
}

/// The bar's macro update (`0x5aa920`) after a binding moved: the VM's copy, then each of the
/// macro's slots, its signal fired inside the call with the `World` lent.
fn macro_moved(world: &mut World, index: u32) {
    super::sync_vm_bindings(world);
    for slot in slots_of(world, index) {
        crate::windows::action::slots::slot_changed(world, slot);
        crate::ui_host::script::live::fire_handler_events(world);
    }
}

/// A handle on the VM the world holds.
fn vm(world: &mut World) -> Option<UiScript> {
    Some(world.get_non_send_resource::<UiScript>()?.share())
}

/// The book's macro pass (`0x53cea3` -> `0x566160`): in one call, each unresolved macro by index
/// looked up (`0x56617b`), and one that resolves signals its slots (`0x566193`) before the next
/// lookup (`0x5661a1`) (#691).
pub(crate) fn book_rebind(world: &mut World) {
    let Some(mut script) = vm(world) else {
        return;
    };
    let mut next = 1;
    loop {
        let Some(bound) = world.get_resource::<MacroBoundSpells>() else {
            return;
        };
        let Some(index) = bound
            .0
            .iter()
            .filter(|&(&index, b)| index >= next && *b == BoundSpell::Unresolved)
            .map(|(&index, _)| index)
            .min()
        else {
            return;
        };
        next = index + 1;
        if find(world, &mut script, index) {
            debug!("ui_macro: the book update resolved macro {index}");
            macro_moved(world, index);
        }
    }
}

/// The macros on the bar, by index.
fn on_bar(bar: &ActionSlots) -> BTreeSet<u32> {
    bar.buttons
        .values()
        .filter(|b| b.kind == ACTION_KIND_MACRO)
        .map(|b| b.action)
        .collect()
}

/// The item update's look at the bar's macros (`0x5aa5c0`): each unresolved one resolved again,
/// with no signal of its own.
pub(crate) fn find_unresolved_on_bar(world: &mut World) {
    let (Some(bar), Some(bound)) = (
        world.get_resource::<ActionSlots>(),
        world.get_resource::<MacroBoundSpells>(),
    ) else {
        return;
    };
    let unresolved: Vec<u32> = on_bar(bar)
        .into_iter()
        .filter(|i| bound.0.get(i) == Some(&BoundSpell::Unresolved))
        .collect();
    if unresolved.is_empty() {
        return;
    }
    let Some(mut script) = vm(world) else {
        return;
    };
    let mut moved = false;
    for index in unresolved {
        moved |= find(world, &mut script, index);
    }
    if moved {
        super::sync_vm_bindings(world);
    }
}

/// Whether the bar holds a dynamic macro.
pub(crate) fn dynamic_on_bar(
    bar: Option<Res<ActionSlots>>,
    bound: Option<Res<MacroBoundSpells>>,
) -> bool {
    let (Some(bar), Some(bound)) = (bar, bound) else {
        return false;
    };
    bar.buttons
        .values()
        .any(|b| b.kind == ACTION_KIND_MACRO && bound.is_dynamic(b.action))
}

/// The dynamic macros' pass (`0x52b22e` -> `0x566660`): the World lent once, each condition read live, a moved macro updating its slots.
pub(crate) fn update_dynamic(world: &mut World) {
    let (Some(bar), Some(bound)) = (
        world.get_resource::<ActionSlots>(),
        world.get_resource::<MacroBoundSpells>(),
    ) else {
        return;
    };
    let dynamic: Vec<u32> = on_bar(bar)
        .into_iter()
        .filter(|&i| bound.is_dynamic(i))
        .collect();
    if dynamic.is_empty() {
        return;
    }
    let Some(mut script) = vm(world) else {
        return;
    };
    let Some(mut bound) = world.remove_resource::<MacroBoundSpells>() else {
        return;
    };
    let any = crate::ui_host::script::live::lend_world(world, &mut script, |script| {
        let mut any = false;
        for index in dynamic {
            // A handler the earlier macro's signal ran may have unlinked this one (`0x5673fd`-`0x567407`); 12340 walks the live list (`0x566692`-`0x566698`).
            if !bound.is_dynamic(index) {
                continue;
            }
            if resolve_staged(script, &mut bound, index) {
                // The signal's handlers read the records, so the World holds them again.
                crate::ui_host::script::safe_world::with_world(|world| {
                    world.insert_resource(std::mem::take(&mut bound));
                    macro_moved(world, index);
                    bound = world
                        .remove_resource::<MacroBoundSpells>()
                        .unwrap_or_default();
                });
                any = true;
            }
        }
        any
    });
    world.insert_resource(bound);
    if any {
        crate::ui_host::script::live::fire_handler_events(world);
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;

    fn noted(names: &ItemByName, guid: u64, name: &str, entry: u32) {
        let mut table = names.table();
        table.noted.insert(guid);
        table.names.entry(name.to_lowercase()).or_insert(entry);
    }

    /// A noted name answers without case, the first item keeps it, and it stays after the item
    /// goes until the world ends (`0x709de0`).
    #[test]
    fn a_noted_name_answers_without_case_and_outlives_its_item() {
        let names = ItemByName::default();
        noted(&names, 1, "Probe Stone", 6948);
        noted(&names, 2, "probe stone", 25);
        assert_eq!(names.find("PROBE STONE", None), 6948);
        assert_eq!(names.find("Probe Charm", None), 0);
        names.clear();
        assert_eq!(names.find("Probe Stone", None), 0);
    }

    /// A book spell's name drops the item name it shares (`0x541df0` -> `0x709e20`).
    #[test]
    fn a_spell_name_drops_the_item_name() {
        let names = ItemByName::default();
        noted(&names, 1, "Hearthstone", 6948);
        noted(&names, 2, "Probe Stone", 25);
        names.drop_names(["hearthstone"]);
        assert_eq!(names.find("Hearthstone", None), 0);
        assert_eq!(names.find("Probe Stone", None), 25);
    }
}
