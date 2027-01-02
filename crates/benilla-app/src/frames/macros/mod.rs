//! The app half of `benilla_ui::script::macros`: the icon chooser's catalog, the two
//! `macros-cache.txt` files (account-data slots 4 and 5, [`crate::runtime::account_data`]), the
//! runner, and the spell or item each macro is bound to, which the action bar reads. Each file
//! loads at the UI init or when the server frees its slot (`0x567fd0`), and both are written at the
//! UI shutdown when a macro was created, edited or deleted (`0x566a30`).

use benilla_ui::frames::macros::run::BoundSpell;
use bevy::prelude::*;

use benilla_ui::script::UiScript;

use benilla_assets::{LockRecover, WorldAssets};

mod bind;
pub(crate) mod run;
#[cfg(test)]
mod tests;

/// Macro index to what it is bound to, which an action-bar macro slot's state reads through, and
/// the parses behind it. A missing entry names no macro, which the bar greys, unlike a macro that
/// binds nothing.
#[derive(Resource, Default)]
pub(crate) struct MacroBoundSpells(
    pub(crate) std::collections::HashMap<u32, BoundSpell>,
    pub(crate) MacroParses,
);

pub(crate) use bind::{
    apply_change, book_rebind, drop_spell_names, dynamic_on_bar, find_one, find_unresolved_on_bar,
    parse_all, resolve_lua, update_dynamic, Held, MacroParses,
};

/// The icon chooser's list (12340's `[0xbeaf94]` count, `[0xbeaf98]` paths), built on the first ask
/// and kept for the process.
///
/// Deviation: 12340 builds both choosers' lists in each UI init (`0x52adf1` -> `0x566140` ->
/// `0x565840`) and frees them at the UI shutdown (`0x528f00` -> `0x566530`); here the listing walks
/// every archive's listfile, ~0.6 s, so it waits for the first `GetNumMacroIcons` and lives on.
/// The lists are the install's and cannot change between sessions, so no verb tells them apart.
#[derive(Resource, Default)]
struct MacroIconList(std::sync::Arc<std::sync::OnceLock<Vec<String>>>);

/// The guild bank tab chooser's `INV_` list (`[0xbeafa4]` count, `[0xbeafa8]` paths), built beside
/// it by the macro icon build (`0x565840`), under the same deviation.
#[derive(Resource, Default)]
struct MacroItemIconList(std::sync::Arc<std::sync::OnceLock<Vec<String>>>);

pub(crate) struct UiMacroPlugin;

impl Plugin for UiMacroPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MacroBoundSpells>()
            .init_resource::<MacroIconList>()
            .init_resource::<MacroItemIconList>()
            // The UI idle's dynamic macros (`0x52b22e` -> `0x566660`), after its power regen and
            // watch timers (`0x52b21a`, `0x52b229`) and ahead of its unique signals (`0x52b247`).
            .add_systems(
                crate::game_loop::IdleWork(crate::game_loop::IdleHandler::Ui),
                update_dynamic
                    .in_set(crate::game_loop::UiIdleStep::Rest)
                    .after(crate::frames::rune::tick_runes)
                    .after(crate::frames::chat::input::drain_queued_lines)
                    .before(crate::ui_host::script::live::flush_unique_signals)
                    .run_if(crate::ui_host::script::ingame_ui_up)
                    .run_if(dynamic_on_bar),
            );
    }
}

/// Give a new VM the icon chooser's builder at its birth: the `Spell_` and `Ability_` files under
/// `Interface\Icons\` ([`benilla_formats::load_macro_icons`]), listed on the first
/// `GetNumMacroIcons` into [`MacroIconList`]. The listing walks every archive's listfile, ~0.6 s,
/// so no VM builds it unasked. A failed load leaves it empty, and `MacroPopupOkayButton_Update`
/// then keeps OKAY disabled.
pub(crate) fn seat_icon_sources(world: &World, script: &mut UiScript) {
    let (Some(assets), Some(list), Some(item_list)) = (
        world.get_resource::<WorldAssets>(),
        world.get_resource::<MacroIconList>(),
        world.get_resource::<MacroItemIconList>(),
    ) else {
        return;
    };
    let chain = assets.chain.clone();
    let built = std::sync::Arc::clone(&list.0);
    let item_chain = chain.clone();
    script.set_macro_icon_source(Box::new(move || {
        built
            .get_or_init(|| list_icons(&mut chain.lock_recover()))
            .clone()
    }));
    let item_built = std::sync::Arc::clone(&item_list.0);
    script.set_macro_item_icon_source(Box::new(move || {
        item_built
            .get_or_init(|| list_item_icons(&mut item_chain.lock_recover()))
            .clone()
    }));
}

fn list_item_icons(chain: &mut benilla_formats::Chain) -> Vec<String> {
    match benilla_formats::load_macro_item_icons(chain) {
        Ok(icons) => {
            info!("ui_macro: {} item icons in the tab chooser", icons.len());
            icons
        }
        Err(e) => {
            error!("ui_macro: no Interface\\Icons\\ listing — the tab chooser is empty: {e:#}");
            Vec::new()
        }
    }
}

fn list_icons(chain: &mut benilla_formats::Chain) -> Vec<String> {
    match benilla_formats::load_macro_icons(chain) {
        Ok(icons) => {
            info!("ui_macro: {} macro icons in the chooser", icons.len());
            icons
        }
        Err(e) => {
            error!("ui_macro: no Interface\\Icons\\ listing — the chooser is empty: {e:#}");
            Vec::new()
        }
    }
}

/// `(realm, character)` off the roster's login pick, keying the per-character files.
pub(crate) fn identity(roster: &benilla_session::char_select::Roster) -> Option<(String, String)> {
    let guid = roster.pending_pick?;
    let name = roster.chars.iter().find(|c| c.guid == guid)?.name.clone();
    let realm = roster
        .realm
        .as_ref()
        .map(|r| r.name.clone())
        .unwrap_or_else(|| "Realm".into());
    Some((realm, name))
}

/// The macros' load in the UI init (`0x567fd0`, at `0x52adf6`): slot 4 then slot 5, each now or
/// when the server frees it ([`slot_loaded`]).
pub(crate) fn load_macros(world: &mut World, script: &mut UiScript) {
    use crate::runtime::account_data::store::{MACROS_ACCOUNT, MACROS_CHARACTER};
    // The item names go with the item objects, at the world's end.
    if let Some(mut bound) = world.get_resource_mut::<MacroBoundSpells>() {
        bound.1.forget_items();
    }
    for slot in [MACROS_ACCOUNT, MACROS_CHARACTER] {
        let Some(bytes) = world
            .get_resource_mut::<crate::runtime::account_data::AccountData>()
            .and_then(|mut data| data.load(slot))
        else {
            continue;
        };
        slot_loaded(world, script, slot, &bytes);
    }
}

/// One macro file in (`0x567c10`): its set replaced, each macro bound as its body's parse
/// looks it up (`0x567f2e` -> `0x5663a0` -> `0x5650c0`), then the sort's `UPDATE_MACROS`
/// (`0x567f88`), and in the world the whole bar signalled, `ACTIONBAR_SLOT_CHANGED` 0
/// (`0x567f97`-`0x567fac`, the entered-world byte `0xbd0792`). The retry of the unresolved after
/// the sort (`0x567f8d`) finds nothing more: the book has not moved since the bind.
pub(crate) fn slot_loaded(world: &mut World, script: &mut UiScript, slot: usize, bytes: &[u8]) {
    use crate::runtime::account_data::store::MACROS_CHARACTER;
    let per_character = slot == MACROS_CHARACTER;
    let base = if per_character {
        benilla_ui::frames::macros::store::CHARACTER_BASE
    } else {
        0
    };
    let list = benilla_ui::frames::macros::store::parse(&String::from_utf8_lossy(bytes), base);
    info!(
        "ui_macro: {} {} macros",
        list.len(),
        if per_character {
            "character"
        } else {
            "account"
        }
    );
    script.load_macro_set(per_character, list);
    let state = script.macros();
    parse_all(world, script, &state);
    let in_world = world
        .get_resource::<crate::frames::lifecycle::LeavingWorldArmed>()
        .is_some_and(crate::frames::lifecycle::LeavingWorldArmed::is_armed);
    crate::ui_host::script::live::lend_world(world, script, |script| {
        script.fire_event("UPDATE_MACROS", vec![]);
        if in_world {
            script.fire_event(
                "ACTIONBAR_SLOT_CHANGED",
                vec![benilla_ui::script::ScriptValue::Int(0)],
            );
        }
    });
}

/// The macro save (`0x566a30`) at the UI shutdown: both files, if anything moved.
pub(crate) fn save_to_account_data(world: &mut World) {
    use crate::runtime::account_data::store::{MACROS_ACCOUNT, MACROS_CHARACTER};
    let dirty = world
        .get_non_send_resource_mut::<UiScript>()
        .is_some_and(|mut s| s.take_macros_dirty());
    if !dirty {
        return;
    }
    let Some(state) = world
        .get_non_send_resource::<UiScript>()
        .map(UiScript::macros)
    else {
        return;
    };
    let account = benilla_ui::frames::macros::store::write(&state.account, 0);
    let character = benilla_ui::frames::macros::store::write(
        &state.character,
        benilla_ui::frames::macros::store::CHARACTER_BASE,
    );
    crate::runtime::account_data::save_slots(
        world,
        &[
            (MACROS_ACCOUNT, account.into_bytes()),
            (MACROS_CHARACTER, character.into_bytes()),
        ],
    );
}

/// The VM's copy of `bound`, which `GetActionAutocast` reads (`[rec+0x568]`, `[rec+0x56c]`).
pub(crate) fn vm_bindings(
    bound: &std::collections::HashMap<u32, BoundSpell>,
) -> std::collections::HashMap<u32, benilla_ui::script::MacroBinding> {
    bound
        .iter()
        .map(|(&index, b)| {
            let (spell, pet_book) = match *b {
                BoundSpell::None | BoundSpell::Item(_) => (0, false),
                BoundSpell::Unresolved => (-1, false),
                BoundSpell::Spell(id) => (id as i32, false),
                BoundSpell::PetSpell(id) => (id as i32, true),
            };
            (index, benilla_ui::script::MacroBinding { spell, pet_book })
        })
        .collect()
}

/// The rank replace's macro leg (`0x5aafd0`): a bar macro on a `replaces` spell re-points at `new`, no slot signal (`0x5ab0e2`-`0x5ab0f3`).
pub(crate) fn replace_rank(
    bound: &mut std::collections::HashMap<u32, BoundSpell>,
    bar: &crate::frames::action::ActionSlots,
    new: u32,
    replaces: impl Fn(u32) -> bool,
) -> bool {
    let mut moved = false;
    for b in bar
        .buttons
        .values()
        .filter(|b| b.kind == benilla_protocol::messages::ACTION_KIND_MACRO)
    {
        if let Some(spell) = bound.get_mut(&b.action) {
            if let BoundSpell::Spell(old) = *spell {
                if old != 0 && replaces(old) {
                    *spell = BoundSpell::Spell(new);
                    moved = true;
                }
            }
        }
    }
    moved
}

/// The VM's copy of [`MacroBoundSpells`] written from it, in turn with the handler's events.
pub(crate) fn sync_vm_bindings(world: &mut World) {
    let Some(bound) = world.get_resource::<MacroBoundSpells>() else {
        return;
    };
    let vm = vm_bindings(&bound.0);
    if let Some(mut script) = world.get_non_send_resource_mut::<UiScript>() {
        script.set_macro_bindings(vm);
    }
}

/// The event each macro line is fired as: id `0x188`, whose registry slot is written once, with
/// this name.
/// Run a macro by its 1-based index; returns whether it held a line. The reference's runner fires
/// `EXECUTE_CHAT_LINE` per line and nothing else: the stock `ChatFrame1` sends each through its edit
/// box (`ChatFrame.lua:1343`), and an addon registered for the event sees every macro line.
pub(crate) fn run_macro(script: &mut UiScript, index: u32) -> bool {
    let Some(body) = script.macros().get(index as usize).map(|m| m.body.clone()) else {
        return false;
    };
    if benilla_ui::frames::macros::run::macro_lines(&body)
        .next()
        .is_none()
    {
        return false;
    }
    debug!("ui_macro: running macro {index}");
    script.run_macro_index(index as usize, &body);
    true
}
