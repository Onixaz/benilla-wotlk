//! The spellbook bindings, over a book the app pushes (tabs and a flat slot list, already resolved
//! to name, rank, icon and passive); `CastSpell` and `PickupSpell` queue intents the app drains.
//!
//! FrameXML passes every binding a 1-based book id (`SpellBook_GetSpellID`), and the reference's
//! marshaller subtracts 1, as [`slot_index`] does. `BOOKTYPE_PET` selects the pet's slot list, fed
//! from `SMSG_PET_SPELLS`, where `PickupSpell` and `CastSpell` produce a pet action word and a
//! `CMSG_PET_ACTION` instead.
//!
//! Deviation: `BOOKTYPE_SPELL`/`BOOKTYPE_PET` are engine globals here, where the reference defines
//! them in `SpellBookFrame.lua:5-6`, so this module's tests run without the stock file.

use mlua::{Lua, MultiValue, Value};

use super::binding_abi::{bool_or_default, flag};
use super::cursor::{clear_cursor, set_cursor, CursorPayload, CursorSpell};
use super::{CastAt, Model, ScriptCall};

pub(super) const BOOKTYPE_SPELL: &str = "spell";
pub(super) const BOOKTYPE_PET: &str = "pet";

/// `HasPetSpells`' second return when no token is resolved: the reference's literal, pushed when
/// the player object does not resolve. FrameXML concatenates it, so never nil.
const PET_TOKEN_FALLBACK: &str = "PET";

/// One skill-line tab as `GetSpellTabInfo` returns it; `offset` is the tab's 0-based start in
/// [`SpellBookState::slots`], computed by the app.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpellTabView {
    pub name: String,
    pub texture: Option<String>,
    pub offset: u32,
    pub num_spells: u32,
}

/// One spell in the flat book, every field resolved by the app.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpellSlotView {
    pub spell_id: u32,
    pub name: String,
    /// The rank line, `Spell.dbc`'s `NameSubtext`; `None` shows no second line.
    pub rank: Option<String>,
    pub texture: Option<String>,
    /// `SPELL_ATTR_PASSIVE`: grays the name and refuses `CastSpell` and `CastSpellByName`, never
    /// a pickup (the reference does not block one).
    pub passive: bool,
    /// `IsSelectedSpell`, the checked ring: the reference answers it only for a shapeshift into the
    /// player's current form or the open trade-skill window's spell, never an ordinary cast.
    pub current: bool,
    /// `(start_ms on the GetTime clock, duration_ms, enabled)`, the triple the action bar carries;
    /// `None` is cold. The start is absolute, so a running cooldown never churns the book diff.
    pub cooldown: Option<(i64, u32, bool)>,
    /// `GetSpellAutocast`'s `(allowed, enabled)`, pet book only, read off the pet's raw word (bits
    /// 31 and 30).
    pub autocast: Option<(bool, bool)>,
    /// The pet slot's packed word as the server sent it, which `PickupSpell(id, "pet")` puts on the
    /// cursor; 0 in the player book.
    pub packed: u32,
}

/// The pet's book, the reference's second flat array:
///
/// - no tabs, so `GetNumSpellTabs` and `GetSpellTabInfo` take no book type: `SpellBookFrame_Update`
///   hides the skill-line tabs for it (`SpellBookFrame.lua:124`) and `SpellBook_GetSpellID` adds
///   no tab offset (`SpellBookFrame.lua:460-462`);
/// - its own add gate: in `Spell.dbc` with `Attributes & 0x80` (DO_NOT_DISPLAY) clear, without the
///   player book's tradeskill and `castUI` tests;
/// - the player book's order: the reference sorts it by spell-line group, name, then rank.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PetBookState {
    /// `HasPetSpells`' second return, `ChrClasses.dbc` field 4 (`"PET"` or `"DEMON"`), a key
    /// FrameXML looks up as `PET_TYPE_<token>`; `None` only while there is no book.
    pub token: Option<String>,
    pub slots: Vec<SpellSlotView>,
    /// The pet bar's type 8-17 spell words, which `SMSG_PET_SPELLS` names (`0x5d6c6c`) for the
    /// name lookup; no book index reaches them.
    pub unlisted: Vec<SpellSlotView>,
}

/// The player's book: the skill-line tabs and the flat slot list they index into.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpellBookState {
    pub tabs: Vec<SpellTabView>,
    pub slots: Vec<SpellSlotView>,
    /// Known spells in the name cache but in no tab: companions, mounts and
    /// `AttributesEx4 & 0x8000` spells, which `0x542030` names (`0x542699`) before it exits.
    /// `CastSpellByName` and `CastSpellByID` find them; no book index reaches them.
    pub unlisted: Vec<SpellSlotView>,
}

impl SpellBookState {
    /// Every spell the name cache holds: the book's slots, then [`Self::unlisted`].
    pub fn named(&self) -> impl Iterator<Item = &SpellSlotView> {
        self.slots.iter().chain(&self.unlisted)
    }
}

/// The player's book as the last update built it (`0x53ca70`): slots, tabs, the rank fold (`0xbe5d88`), tracking spells (`0x53cab2`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayerBook {
    pub book: SpellBookState,
    pub(crate) highest_rank: HighestRankView,
    pub tracking: Vec<super::TrackingSpell>,
}

impl PlayerBook {
    pub fn new(book: SpellBookState, tracking: Vec<super::TrackingSpell>) -> Self {
        Self {
            highest_rank: HighestRankView::of(&book),
            book,
            tracking,
        }
    }
}

/// The player's cooldown history for `spell_id` at the call (`0x809000`), on the `GetTime` clock.
pub(super) fn live_spell_cooldown(lua: &Lua, spell_id: u32) -> Option<(i64, u32, bool)> {
    if spell_id == 0 {
        return None;
    }
    let (anchor, ui_now) = {
        let model = lua
            .app_data_ref::<crate::script::ModelCell>()
            .expect("model app_data");
        (model.clock_wall.get(), model.now)
    };
    match super::read_live(|l| l.spell_cooldown(spell_id, anchor, ui_now)) {
        Some(c) => c,
        None => stand_in_slot(spell_id).and_then(|s| s.cooldown),
    }
}

/// The player's book read at the call; with none lent, the stand-in a test or fixture set, else
/// empty.
pub(super) fn live_book() -> std::sync::Arc<PlayerBook> {
    static EMPTY: std::sync::LazyLock<std::sync::Arc<PlayerBook>> =
        std::sync::LazyLock::new(Default::default);
    super::read_live(|l| l.player_book())
        .flatten()
        .or_else(stand_in_book)
        .unwrap_or_else(|| EMPTY.clone())
}

#[cfg(any(test, feature = "fixtures"))]
thread_local! {
    /// The book and the player's class a test or fixture stands in with no live view answering.
    static STAND_IN: std::cell::RefCell<(Option<std::sync::Arc<PlayerBook>>, u8)> =
        const { std::cell::RefCell::new((None, 0)) };
}

/// The stand-in book, `None` in the player build.
fn stand_in_book() -> Option<std::sync::Arc<PlayerBook>> {
    #[cfg(any(test, feature = "fixtures"))]
    return STAND_IN.with(|s| s.borrow().0.clone());
    #[cfg(not(any(test, feature = "fixtures")))]
    None
}

/// The stand-in player's class, 0 for none and in the player build.
pub(super) fn stand_in_class() -> u8 {
    #[cfg(any(test, feature = "fixtures"))]
    return STAND_IN.with(|s| s.borrow().1);
    #[cfg(not(any(test, feature = "fixtures")))]
    0
}

/// The stand-in book's slot holding `spell_id`, which a verb reads with no live view answering.
pub(super) fn stand_in_slot(spell_id: u32) -> Option<SpellSlotView> {
    stand_in_book()?
        .book
        .named()
        .find(|s| spell_id != 0 && s.spell_id == spell_id)
        .cloned()
}

/// Stand `book` in for the player's book and `class_id` for the player's class on this thread.
#[cfg(any(test, feature = "fixtures"))]
pub(super) fn set_stand_in(book: Option<PlayerBook>, class_id: Option<u8>) {
    STAND_IN.with(|s| {
        let mut s = s.borrow_mut();
        if let Some(book) = book {
            s.0 = Some(std::sync::Arc::new(book));
        }
        if let Some(class_id) = class_id {
            s.1 = class_id;
        }
    });
}

/// The book with every lower rank folded away, which `SpellBookFrame.lua` pages through while
/// `ShowAllSpellRanks` is off: the reference's second id array (`0xbe5d88`, count `0xbe8d9c`) and
/// each tab's count beside it (`tab+0x8`), rebuilt on every re-sort (`0x53cb0f`-`0x53cd31`).
///
/// A slot stays unless the next slot of its tab has the same name (`0x76e760`, the CRT `strncmp`)
/// and a nonzero rank number (`0x53b540`, `rank_number`'s parse): the ranks sit in
/// ascending order, so each name keeps its highest, and an unranked follower folds nothing.
///
/// Deviation: the reference compares a tab's last slot with the slot after it even when that one
/// opens the next tab, so a same-named ranked spell there would hide it; the fold stops at the tab
/// edge here, because one tab never hides another's spell.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct HighestRankView {
    /// The kept spell ids in book order; `GetKnownSlotFromHighestRankSlot` maps one back to its
    /// full-book slot by id (`0x53b681`).
    pub(crate) spell_ids: Vec<u32>,
    /// Per tab, the kept count; a tab's offset is the sum of the counts before it (`0x53bfec`).
    pub(crate) tab_counts: Vec<u32>,
}

impl HighestRankView {
    pub(crate) fn of(book: &SpellBookState) -> Self {
        let mut view = Self::default();
        for tab in &book.tabs {
            let start = tab.offset as usize;
            let end = (start + tab.num_spells as usize).min(book.slots.len());
            let tab_slots = book.slots.get(start..end).unwrap_or_default();
            let before = view.spell_ids.len();
            for (i, slot) in tab_slots.iter().enumerate() {
                let folded = tab_slots.get(i + 1).is_some_and(|next| {
                    next.name == slot.name && rank_number(next.rank.as_deref()) != 0
                });
                if !folded {
                    view.spell_ids.push(slot.spell_id);
                }
            }
            view.tab_counts.push((view.spell_ids.len() - before) as u32);
        }
        view
    }

    /// The tab's `(highestRankOffset, highestRankNumSpells)`, `GetSpellTabInfo`'s fifth and sixth.
    fn tab(&self, index: usize) -> (u32, u32) {
        let offset = self.tab_counts.iter().take(index).sum();
        (offset, self.tab_counts.get(index).copied().unwrap_or(0))
    }
}

impl super::UiScript {
    /// Stand `state` in for the player's book on this thread while no live view answers, for a
    /// test or a fixture.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_spellbook(&mut self, state: SpellBookState) {
        let tracking = stand_in_book()
            .map(|b| b.tracking.clone())
            .unwrap_or_default();
        set_stand_in(Some(PlayerBook::new(state, tracking)), None);
    }

    /// Answer `known` as the player's known spells on this thread, for the VM's own tests.
    #[cfg(test)]
    pub(crate) fn set_known_spells(&mut self, known: impl IntoIterator<Item = u32>) {
        super::live::set_test_known(known);
    }

    /// Answer `next_rank` as the rank table on this thread, for the VM's own tests.
    #[cfg(test)]
    pub(crate) fn set_next_ranks(&mut self, next_rank: std::collections::HashMap<u32, u32>) {
        super::live::set_test_next_ranks(next_rank);
    }

    /// Answer `state` as the pet's book at every call while the guard lives, for the VM's own tests.
    #[cfg(test)]
    pub(crate) fn set_pet_book(&mut self, state: PetBookState) -> super::live::TestPetBook {
        super::live::set_test_pet_book(state)
    }

    /// Take the pet spell casts out of the call stream as `(spell id, target)`: each goes to the
    /// pet, not a player cast.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_pet_spell_casts(&mut self) -> Vec<(u32, CastAt)> {
        self.take_calls_where(|c| match c {
            ScriptCall::CastPetSpell { spell_id, at, .. } => Some((*spell_id, at.clone())),
            _ => None,
        })
    }

    /// Take the `CastSpell`, `CastSpellByName` and `CastSpellByID` calls out of the call stream
    /// as `(spell id, target)`.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_spell_casts(&mut self) -> Vec<(u32, CastAt)> {
        self.take_calls_where(|c| match c {
            ScriptCall::CastSpell { spell_id, at, .. } => Some((*spell_id, at.clone())),
            _ => None,
        })
    }

    /// Take the `SpellStopTargeting()` calls, the ESC chain's rung (`UIParent.lua:1490`), out of
    /// the call stream: whether there was one. The app clears its targeting mode.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_stop_targeting(&mut self) -> bool {
        !self
            .take_calls_where(|c| matches!(c, ScriptCall::SpellStopTargeting).then_some(()))
            .is_empty()
    }
}

/// Whether `bookType` names the pet book: a case-insensitive compare with `"pet"` alone, so any
/// other string, `"spell"` included, is the player's book.
pub(super) fn is_pet_book(book_type: &str) -> bool {
    book_type.eq_ignore_ascii_case(BOOKTYPE_PET)
}

/// The 12340 shared spell-slot reader (`0x540670`) in its three forms:
///
/// 1. arg 1 a number and arg 2 a string (or number): `ftol(arg1 - 1)` in `[0, 0x400)` selects the
///    pet or player book; out of range raises `<Verb>(): Invalid spell slot` (`0x5407c5`).
/// 2. With `allow_name` set (`false` for `CastSpell` alone at `0x541250`), arg 1 a string (or
///    number), and arg 2 a string that does not name a unit (`0x540749`): looks up name and rank
///    over the player then pet books (`0x540772` -> `0x5401d0`).
/// 3. Otherwise with `allow_name` set and arg 1 a string: looks up the spell by name (with optional
///    `(subtext)` and leading `!`) over the player then pet books (`0x540797` -> `0x540200`,
///    `0x53b4e0`).
///
/// Returns `Ok(Some((slot_1based, book_type)))` on hit, `Ok(None)` on a name miss (`0x5407ba` ->
/// `0x5407e6`, where callers return no values with no error), and `Err` on invalid arguments.
pub(super) fn spell_slot_args(
    lua: &Lua,
    first: Value,
    second: Value,
    verb: &str,
    allow_name: bool,
) -> mlua::Result<Option<(u32, &'static str)>> {
    let invalid = || mlua::Error::runtime(format!("{verb}(): Invalid spell slot"));
    let is_string =
        |v: &Value| matches!(v, Value::String(_) | Value::Integer(_) | Value::Number(_));
    // Form 1 (`0x540679`-`0x5406f4`): arg 1 a number and arg 2 a string (or number).
    if let (Some(n), true) = (lua.coerce_number(first.clone())?, is_string(&second)) {
        let index = super::binding_abi::ftol(n - 1.0);
        if !(0..1024).contains(&index) {
            return Err(invalid());
        }
        let book = lua
            .coerce_string(second)?
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        let book = if is_pet_book(&book) {
            BOOKTYPE_PET
        } else {
            BOOKTYPE_SPELL
        };
        return Ok(Some((index as u32 + 1, book)));
    }
    // `0x540709`-`0x540720`: name path disabled or arg 1 not a string.
    if !allow_name || !is_string(&first) {
        return Err(invalid());
    }
    let first_str = lua
        .coerce_string(first)?
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    // Form 2 (`0x540726`-`0x540789`): arg 2 a string that is not a unit token -> name + rank.
    if is_string(&second) {
        let second_str = lua
            .coerce_string(second)?
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        if model.token_unknown(&second_str) {
            let rank = (!second_str.is_empty()).then_some(second_str.as_str());
            return Ok(find_book_slot_by_name_rank(&model, &first_str, rank));
        }
    }
    // Form 3 (`0x54078b`-`0x5407b7`): arg 2 absent, non-string, or a unit token -> name query.
    Ok(find_book_slot_by_query(&model, &first_str))
}

/// Match `name` (and optional non-empty `rank`) across `slots`, including passive spells: returns
/// the 1-based slot of the highest-ranked match (`0x53f5e0` -> `0x53b4e0`).
fn match_book_slot(slots: &[SpellSlotView], name: &str, rank: Option<&str>) -> Option<u32> {
    if name.is_empty() {
        return None;
    }
    slots
        .iter()
        .enumerate()
        .filter(|(_, s)| s.name.eq_ignore_ascii_case(name))
        .filter(|(_, s)| match rank {
            Some(want) if !want.is_empty() => s
                .rank
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case(want)),
            _ => true,
        })
        .max_by_key(|(i, s)| (rank_number(s.rank.as_deref()), *i))
        .map(|(i, _)| i as u32 + 1)
}

/// Name-and-rank lookup over the player's book then the pet's book (`0x5401d0` -> `0x53f5e0` ->
/// `0x53b4e0`).
fn find_book_slot_by_name_rank(
    model: &Model,
    name: &str,
    rank: Option<&str>,
) -> Option<(u32, &'static str)> {
    if let Some(slot) = match_book_slot(&live_book().book.slots, name, rank) {
        return Some((slot, BOOKTYPE_SPELL));
    }
    match_book_slot(&live_pet_book(model).slots, name, rank).map(|slot| (slot, BOOKTYPE_PET))
}

/// Name-only or `Name(Subtext)` lookup (`0x540200` -> `0x53f5e0` -> `0x53b4e0`): strips one leading
/// `!` (`0x54021e`), tries the full string first (`0x540259`), then splits at the last `(` and
/// cuts subtext at the first `)` (`0x540272`-`0x5402dc`). Nothing is trimmed: `"Fireball (Rank 1)"`
/// looks up the name `"Fireball "`, which no spell has.
fn find_book_slot_by_query(model: &Model, query: &str) -> Option<(u32, &'static str)> {
    let query = query.strip_prefix('!').unwrap_or(query);
    if query.is_empty() {
        return None;
    }
    if let Some(hit) = find_book_slot_by_name_rank(model, query, None) {
        return Some(hit);
    }
    let open = query.rfind('(')?;
    let name = &query[..open];
    let rest = &query[open + 1..];
    let rank = rest.split(')').next().unwrap_or(rest);
    let rank = (!rank.is_empty()).then_some(rank);
    find_book_slot_by_name_rank(model, name, rank)
}

/// The 1-based book id as a 0-based slot index.
fn slot_index(id: u32) -> Option<usize> {
    usize::try_from(id.checked_sub(1)?).ok()
}

/// The pet's book read at the call, empty with none lent.
pub(super) fn live_pet_book(model: &Model) -> PetBookState {
    let (anchor, ui_now) = (model.clock_wall.get(), model.now);
    super::read_live(|l| l.pet_book(anchor, ui_now))
        .flatten()
        .unwrap_or_default()
}

/// The slot a `bookType` binding reads. The reference forks on `isPet` between the pet's array and
/// the player's in each binding and in `GameTooltip:SetSpell`, which shares this.
pub(super) fn book_slot<'a>(
    model: &'a Model,
    id: u32,
    book_type: &str,
) -> Option<std::borrow::Cow<'a, SpellSlotView>> {
    let index = slot_index(id)?;
    if is_pet_book(book_type) {
        live_pet_book(model)
            .slots
            .into_iter()
            .nth(index)
            .map(std::borrow::Cow::Owned)
    } else {
        live_book()
            .book
            .slots
            .get(index)
            .cloned()
            .map(std::borrow::Cow::Owned)
    }
}

/// Resolve a spell by name against the player's book, for `CastSpellByName` and so `/cast`, whose
/// grammar the client's help text gives as `/cast <name> (<subtext>)` (`MACRO_HELP_TEXT_LINE4`):
///
/// - `Fireball`: the highest known rank, by the subtext's leading number (unranked is 0, and a tie
///   goes to the later slot, the order the book lists ranks in);
/// - `Fireball(Rank 1)` or `Fireball (Rank 1)`: that subtext, case-insensitively.
///
/// Names match whole and case-insensitively; passives never match. An unknown spell casts nothing
/// and prints no error, as in the reference (`SlashCmdList["CAST"]` discards the result). The
/// reference cuts the name at `(` untrimmed, so its spaced form keeps a trailing space and misses,
/// and it matches name and rank alone, across the pet's book too.
pub fn resolve_spell_by_name<'a>(
    book: &'a SpellBookState,
    query: &str,
) -> Option<&'a SpellSlotView> {
    // One leading `!` is the no-toggle mark, not the name's (`0x54021e`).
    let query = query.strip_prefix('!').unwrap_or(query);
    let (name, subtext) = split_subtext(query);
    if name.is_empty() {
        return None;
    }
    book.named()
        .filter(|s| !s.passive && s.name.eq_ignore_ascii_case(name))
        .filter(|s| match subtext {
            Some(want) => s
                .rank
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case(want)),
            None => true,
        })
        .enumerate()
        .max_by_key(|(i, s)| (rank_number(s.rank.as_deref()), *i))
        .map(|(_, s)| s)
}

/// Resolve `query` against the player's spellbook first, then the pet's (`0x540200` -> `0x53f5e0`).
/// Returns `(spell_id, pet_book)`: `false` for the player's book (`0`), `true` for the pet's
/// (`1`, `[rec+0x56c]`).
pub fn resolve_spell_by_name_with_pet(
    book: &SpellBookState,
    pet: Option<&PetBookState>,
    query: &str,
) -> Option<(u32, bool)> {
    if let Some(slot) = resolve_spell_by_name(book, query) {
        return Some((slot.spell_id, false));
    }
    let pet = pet?;
    let query = query.strip_prefix('!').unwrap_or(query);
    let (name, subtext) = split_subtext(query);
    if name.is_empty() {
        return None;
    }
    pet.slots
        .iter()
        .chain(&pet.unlisted)
        .filter(|s| !s.passive && s.name.eq_ignore_ascii_case(name))
        .filter(|s| match subtext {
            Some(want) => s
                .rank
                .as_deref()
                .is_some_and(|r| r.eq_ignore_ascii_case(want)),
            None => true,
        })
        .enumerate()
        .max_by_key(|(i, s)| (rank_number(s.rank.as_deref()), *i))
        .map(|(_, s)| (s.spell_id, true))
}

/// `Name(Subtext)` or `Name (Subtext)` to `("Name", Some("Subtext"))`; without a closing
/// parenthesis after the opening one, the whole string is the name.
fn split_subtext(query: &str) -> (&str, Option<&str>) {
    let q = query.trim();
    let Some(open) = q.find('(') else {
        return (q, None);
    };
    let Some(close) = q.rfind(')') else {
        return (q, None);
    };
    if close < open {
        return (q, None);
    }
    (q[..open].trim(), Some(q[open + 1..close].trim()))
}

/// The rank in a `NameSubtext` (`"Rank 8"` is 8) by the reference's parse, the first digit run;
/// a subtext without digits, or none, reads 0.
fn rank_number(subtext: Option<&str>) -> u32 {
    subtext
        .unwrap_or("")
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .fold(0u32, |acc, c| acc * 10 + c.to_digit(10).unwrap_or(0))
}

/// `PickupSpell(id, bookType)`, the spell button's drag and shift-click
/// (`SpellBookFrame.lua:266-290`; `0x53baf0`). The cursor clears whatever it held (`0x53bb4c`): the same spell held just drops, another spell held goes with nothing picked (`0x53bb76`), else the slot's spell goes up through its setter.
fn pickup_spell(model: &mut crate::script::ModelGuard<'_>, id: u32, book_type: &str) -> bool {
    let slot = book_slot(model, id, book_type).map(std::borrow::Cow::into_owned);
    let held = match &model.cursor {
        Some(CursorPayload::Spell(held)) => held.spell_id,
        _ => 0,
    };
    clear_cursor(model);
    let Some(slot) = slot.filter(|_| held == 0) else {
        return false;
    };
    // The pickup's pet arm puts the pet's raw word on the cursor (cursor mode 4), the player arm a
    // spell id (mode 3); only the pet word drops on the pet bar.
    let payload = if is_pet_book(book_type) {
        // The pet cursor setter refuses type 0 and types 8 and up.
        let packed = slot.packed;
        if !(1..=7).contains(&((packed >> 24) & 0x3F)) {
            return false;
        }
        CursorPayload::PetAction(super::cursor::CursorPetAction {
            // No source slot: the word comes from the book, not the bar.
            src_slot: 0,
            packed,
            passive: slot.passive,
            texture: slot.texture.clone(),
        })
    } else {
        CursorPayload::Spell(CursorSpell {
            book_slot: id,
            book_type: book_type.to_string(),
            spell_id: slot.spell_id,
            texture: slot.texture.clone(),
            passive: slot.passive,
        })
    };
    set_cursor(model, payload);
    true
}

/// Register the spellbook globals.
/// The targeting cursor as the lent view reads it at the call: up while a targeting cast is held
/// (`0xd3f4e4`, `0x7fdcd3`), wanting an item while its word carries an item bit (`0xd3f4e0 &
/// 0x4010`, `0x7fdd1c`), and
/// how many times it has armed, each arm writing the Cast base mode (`0x80d7f7`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpellTargetingLive {
    pub active: bool,
    pub wants_item: bool,
    pub arms: u32,
}

/// What an item click does with the targeting cursor (`0x7fd620`, `0x7fd760`): a cursor that
/// takes no item is stopped (`0x809a60`), a cursor that takes one takes the item (`0x5210d0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemCursorLeg {
    /// No cursor is up: the click runs on.
    None,
    /// Stop the cursor that takes no item (`0x809a60`), then re-test the cursor.
    Stop,
    /// Hand the item to the cursor (`0x5210d0`) and end the click.
    Take,
}

impl SpellTargetingLive {
    /// The item-click cursor test (`0x7fd620`, `0x7fd760`) every item-click verb shares.
    pub fn item_leg(self) -> ItemCursorLeg {
        if !self.active {
            ItemCursorLeg::None
        } else if self.wants_item {
            ItemCursorLeg::Take
        } else {
            ItemCursorLeg::Stop
        }
    }
}

/// The targeting cursor through the lent view; idle with none lent.
pub(crate) fn targeting() -> SpellTargetingLive {
    super::live::read_live(|l| l.spell_targeting()).unwrap_or_default()
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    g.set("BOOKTYPE_SPELL", BOOKTYPE_SPELL)?;
    g.set("BOOKTYPE_PET", BOOKTYPE_PET)?;

    // `UpdateSpells()` only signals `SPELLS_CHANGED` (event 260): no arguments read, no returns, no
    // state change, and no re-sort, which the other `SPELLS_CHANGED` sites do. The repaint is
    // FrameXML's, through the event. The event signal is synchronous, so this fires now, not on the
    // next tick.
    g.set(
        "UpdateSpells",
        lua.create_function(|lua, ()| {
            super::tick::fire_event_into(lua, "SPELLS_CHANGED", Vec::new());
            Ok(())
        })?,
    )?;

    // `PlayerHasSpells()` is a constant 1 in the reference (it pushes 1.0 with no branch);
    // `MainMenuBarMicroButtons.xml:80` picks the spellbook micro button's tooltip by it.
    g.set("PlayerHasSpells", lua.create_function(|_, ()| Ok(1_i64))?)?;

    g.set(
        "GetNumSpellTabs",
        lua.create_function(|_, ()| Ok(live_book().book.tabs.len() as i64))?,
    )?;

    // GetSpellTabInfo(i) -> name, texture, offset, numSpells, highestRankOffset,
    // highestRankNumSpells, six values on every path (`0x53be70`, `mov eax,6` at `0x53c04c` and
    // `0x53c09b`); the last two index [`HighestRankView`], which `SpellBook_GetTabInfo` reads
    // while `ShowAllSpellRanks` is off. Out of range, 0 and negatives included (`0x53bece`), is
    // `nil, nil, 0, 0, 0, 0` (`0x53c056`): `SpellBookFrame.lua` compares `displayID > (offset +
    // numSpells)` unguarded, so the zeros hide every button where a nil would raise. In range, the
    // reference answers a nil name and texture for a skill line with no DBC row (`0x53bf69`) and a
    // nil texture for one with no icon; here the name is always a string. The index is truncated
    // before the decrement (`0x53bea7`), so 0.5 is out of range.
    g.set(
        "GetSpellTabInfo",
        lua.create_function(|lua, i: Value| {
            let i = super::binding_abi::chop_arg(lua, i, "Usage: GetSpellTabInfo(index)")?;
            let book = live_book();
            // Zero or a negative fails `usize::try_from`, as the unsigned compare fails it.
            let tab = usize::try_from(i64::from(i) - 1)
                .ok()
                .and_then(|n| book.book.tabs.get(n));
            let Some(tab) = tab else {
                return Ok(MultiValue::from_vec(vec![
                    Value::Nil,
                    Value::Nil,
                    Value::Integer(0),
                    Value::Integer(0),
                    Value::Integer(0),
                    Value::Integer(0),
                ]));
            };
            let (hr_offset, hr_num) = book.highest_rank.tab(i as usize - 1);
            let texture = match &tab.texture {
                Some(t) => Value::String(lua.create_string(t)?),
                None => Value::Nil,
            };
            Ok(MultiValue::from_vec(vec![
                // The tab with no skill line has no name of its own (`0x53bee9`-`0x53bf02`); one
                // whose line is not in the table has no icon either, and both are nil (`0x53bf69`).
                match (tab.name.as_str(), &tab.texture) {
                    ("", None) => Value::Nil,
                    ("", Some(_)) => {
                        let general = super::get_text::global_text(lua, "GENERAL_SPELLS");
                        Value::String(lua.create_string(&general)?)
                    }
                    (name, _) => Value::String(lua.create_string(name)?),
                },
                texture,
                Value::Integer(i64::from(tab.offset)),
                Value::Integer(i64::from(tab.num_spells)),
                Value::Integer(i64::from(hr_offset)),
                Value::Integer(i64::from(hr_num)),
            ]))
        })?,
    )?;

    // GetKnownSlotFromHighestRankSlot(slot) -> the 1-based full-book slot holding the spell at
    // `slot` of [`HighestRankView`], 0 when `slot` is past it or the spell left the book
    // (`0x53b650`: `0x53b691` then `inc`). One number on every path. The argument is a bare
    // `lua_tointeger` (`0x84e070`, called at `0x53b65b`) with no usage check, so a non-number
    // reads as 0 and answers 0, and so do NaN and anything past the i32 range.
    g.set(
        "GetKnownSlotFromHighestRankSlot",
        lua.create_function(|lua, slot: Option<Value>| {
            let slot = i64::from(super::binding_abi::tointeger(
                super::binding_abi::coerced_number(lua, slot),
            ));
            let book = live_book();
            let known = usize::try_from(slot - 1)
                .ok()
                .and_then(|i| book.highest_rank.spell_ids.get(i))
                .and_then(|&id| book.book.slots.iter().position(|s| s.spell_id == id))
                .map_or(0, |i| i as i64 + 1);
            Ok(known)
        })?,
    )?;

    // GetSpellName(id, bookType | name[, rank]) (`0x540e00`) -> name, rank; a name miss answers
    // no values (`0x5407e6`), an empty slot in range two nils. A rankless spell's rank is "",
    // never nil: the reference pushes `NameSubtext` through a string push that tests only pointer
    // nullity, and the spell record's reader makes every string offset a pointer. 14,403 of the
    // 22,357 `Spell.dbc` rows have an empty one, `Attack` (spell 6603) among them.
    g.set(
        "GetSpellName",
        lua.create_function(|lua, (id, book_type): (Value, Value)| {
            let Some((id, book_type)) = spell_slot_args(lua, id, book_type, "GetSpellName", true)?
            else {
                return Ok(MultiValue::new());
            };
            // Out of `[0, 0x400)` already raised in `spell_slot_args`; the binding's own bound
            // check is never taken.
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let Some(slot) = book_slot(&model, id, book_type) else {
                // An empty slot inside the range answers two nils.
                return Ok(MultiValue::from_vec(vec![Value::Nil, Value::Nil]));
            };
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&slot.name)?),
                Value::String(lua.create_string(slot.rank.as_deref().unwrap_or(""))?),
            ]))
        })?,
    )?;

    // GetSpellTexture(id, bookType | name[, rank]) (`0x540d70` -> `0x53dc20`): the player book's
    // slot through the texture read at the call, which swaps in the weapon faces (`0x53dc8c`,
    // `0x53dcb7`). A name miss returns no values (`0x540d99`).
    g.set(
        "GetSpellTexture",
        lua.create_function(|lua, (id, book_type): (Value, Value)| {
            let Some((id, book_type)) =
                spell_slot_args(lua, id, book_type, "GetSpellTexture", true)?
            else {
                return Ok(MultiValue::new());
            };
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let slot = book_slot(&model, id, book_type).map(std::borrow::Cow::into_owned);
            drop(model);
            let tex = match slot {
                Some(s) if !is_pet_book(book_type) => {
                    super::read_live(|l| l.book_spell_texture(s.spell_id)).unwrap_or(s.texture)
                }
                s => s.and_then(|s| s.texture.clone()),
            };
            let v = match tex {
                Some(t) => Value::String(lua.create_string(&t)?),
                None => Value::Nil,
            };
            Ok(MultiValue::from_vec(vec![v]))
        })?,
    )?;

    // IsSelectedSpell(id, bookType | name[, rank]) (`0x5412c0` -> `0x53d350`): the slot's spell,
    // from the pet's table (`0x53d380`) or the player's (`0x53d395`), through the one selected
    // test at the call. A name miss returns no values.
    g.set(
        "IsSelectedSpell",
        lua.create_function(|lua, (id, book_type): (Value, Value)| {
            let Some((id, book_type)) =
                spell_slot_args(lua, id, book_type, "IsSelectedSpell", true)?
            else {
                return Ok(MultiValue::new());
            };
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let slot = book_slot(&model, id, book_type).map(std::borrow::Cow::into_owned);
            drop(model);
            let current = slot.is_some_and(|s| {
                super::read_live(|l| l.spell_selected(s.spell_id)).unwrap_or(s.current)
            });
            // 1 or nil, never false, as the reference's bindings answer.
            Ok(MultiValue::from_vec(vec![flag(current)]))
        })?,
    )?;

    // IsCurrentSpell(id | slot, bookType | name) (`0x541500`): 1 or nil by `0x806030`, by id.
    g.set(
        "IsCurrentSpell",
        lua.create_function(|lua, args: MultiValue| {
            let lone_number = args.len() == 1
                && matches!(
                    args.front(),
                    Some(Value::Integer(_) | Value::Number(_) | Value::String(_))
                )
                && lua.coerce_number(args[0].clone())?.is_some();
            let spell_id = if lone_number {
                let n = lua.coerce_number(args[0].clone())?.unwrap_or(0.0);
                super::binding_abi::tointeger(n) as u32
            } else {
                match super::spell_info::spell_of(lua, &args, "IsCurrentSpell")? {
                    Some((id, _)) => id,
                    None => return Ok(MultiValue::new()),
                }
            };
            let current =
                super::spell_info::with_spell_source(lua, |s| s.is_current_spell(spell_id))
                    == Some(true);
            Ok(MultiValue::from_vec(vec![if current {
                Value::Integer(1)
            } else {
                Value::Nil
            }]))
        })?,
    )?;

    // GetSummonFriendCooldown() (`0x511d30`): the Summon Friend spell's cooldown through the
    // same query as `GetSpellCooldown` (`0x809000`), start and duration in seconds. benilla tracks
    // no Recruit-a-Friend cooldown, so it is the no-cooldown `(0, 0, 1)`.
    g.set(
        "GetSummonFriendCooldown",
        lua.create_function(|_, ()| Ok((0.0, 0.0, 1i64)))?,
    )?;

    // GetSpellCooldown (`0x540e80`) -> start, duration, enable in `GetTime` seconds, as
    // `GetActionCooldown`: a lone number is a spell id, read from the pet's list when only the
    // pet's book holds it; else a book slot or a name (`0x540670`), and a name the
    // book lacks returns nothing. Enable is 0 for an on-hold cooldown; an expired or empty one
    // answers the no-cooldown `(0, 0, 1)`, so a re-feed cannot replay the finish flash. The VM
    // holds cooldowns per book slot, so a spell id in neither book reads cold, where the reference
    // asks its history.
    g.set(
        "GetSpellCooldown",
        lua.create_function(|lua, args: MultiValue| {
            let by_id = args.len() == 1
                && matches!(
                    args.front(),
                    Some(Value::Integer(_) | Value::Number(_) | Value::String(_))
                )
                && lua.coerce_number(args[0].clone())?.is_some();
            let spell = if by_id {
                let n = lua.coerce_number(args[0].clone())?.unwrap_or(0.0);
                let id = super::binding_abi::ftol(n) as u32;
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let in_book = |slots: &[SpellSlotView]| slots.iter().any(|s| s.spell_id == id);
                let pet =
                    !in_book(&live_book().book.slots) && in_book(&live_pet_book(&model).slots);
                Some((id, pet))
            } else {
                // A slot past the book's spells reads spell 0, cold; only a name misses.
                super::spell_info::spell_or_zero(lua, &args, "GetSpellCooldown")?
            };
            let Some((spell_id, pet)) = spell else {
                return Ok(MultiValue::new());
            };
            let now = crate::script::clock::now(lua);
            // The pet's history through its book's slot; the player's history for any id, in the
            // book or not (`0x540f98` -> `0x809000`).
            let cooldown = if pet {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                live_pet_book(&model)
                    .slots
                    .iter()
                    .find(|s| spell_id != 0 && s.spell_id == spell_id)
                    .and_then(|s| s.cooldown)
            } else {
                live_spell_cooldown(lua, spell_id)
            };
            let (start, duration, enable) = match cooldown {
                Some(read) => {
                    let (start, duration, enabled) = super::clock::ms_triple(read);
                    if start + duration > now || !enabled {
                        (start, duration, i64::from(enabled))
                    } else {
                        (0.0, 0.0, 1)
                    }
                }
                None => (0.0, 0.0, 1),
            };
            Ok(MultiValue::from_vec(vec![
                Value::Number(start),
                Value::Number(duration),
                Value::Integer(enable),
            ]))
        })?,
    )?;

    // IsPassiveSpell(id, bookType | name[, rank]) (`0x541340`): 1 or nil; a name miss returns no
    // values (`0x54136c`).
    g.set(
        "IsPassiveSpell",
        lua.create_function(|lua, (id, book_type): (Value, Value)| {
            let Some((id, book_type)) =
                spell_slot_args(lua, id, book_type, "IsPassiveSpell", true)?
            else {
                return Ok(MultiValue::new());
            };
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(MultiValue::from_vec(vec![flag(
                book_slot(&model, id, book_type).is_some_and(|s| s.passive),
            )]))
        })?,
    )?;

    // CastSpell(index, bookType [, onSelf]) (`0x541250`), the plain click, queues the slot's spell
    // unless it is passive. Keeps `0x540670`'s name path off (`0x54125f`). The target is the
    // selection (`[0xbd07b0]`, `0x541279`), and a true third argument, read as a boolean
    // defaulting to false (`0x54128a`), swaps it for the active player's (`0x541296`) before the
    // book's dispatcher `0x53bc40`. The pet book sends `CMSG_PET_ACTION` (0x175) there, so it
    // casts a spell not on the bar; the app sends both at the drain.
    g.set(
        "CastSpell",
        lua.create_function(
            |lua, (id, book_type, on_self): (Value, Value, Option<Value>)| {
                let Some((id, book_type)) =
                    spell_slot_args(lua, id, book_type, "CastSpell", false)?
                else {
                    return Ok(());
                };
                let on_self = bool_or_default(on_self.as_ref(), false);
                let model = crate::script::model_mut_of(lua);
                let mut call = None;
                if let Some(slot) = book_slot(&model, id, book_type) {
                    if !slot.passive {
                        let spell_id = slot.spell_id;
                        let at = if on_self {
                            CastAt::Player
                        } else {
                            CastAt::Selection
                        };
                        call = Some(if is_pet_book(book_type) {
                            ScriptCall::CastPetSpell {
                                spell_id,
                                at,
                                via_book: true,
                            }
                        } else {
                            ScriptCall::CastSpell {
                                spell_id,
                                at,
                                via_book: true,
                            }
                        });
                    }
                }
                drop(model);
                if let Some(call) = call {
                    super::calls::make(lua, call);
                }
                Ok(())
            },
        )?,
    )?;

    // HasPetSpells() -> numPetSpells, petToken: always two returns, `(nil, nil)` with no pet
    // spells. The count is a number: `SpellBook_GetCurrentPage` divides by it.
    g.set(
        "HasPetSpells",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let book = live_pet_book(&model);
            let n = book.slots.len();
            if n == 0 {
                return Ok(MultiValue::from_vec(vec![Value::Nil, Value::Nil]));
            }
            let token = match &book.token {
                Some(t) => Value::String(lua.create_string(t)?),
                None => Value::String(lua.create_string(PET_TOKEN_FALLBACK)?),
            };
            Ok(MultiValue::from_vec(vec![Value::Integer(n as i64), token]))
        })?,
    )?;

    // GetSpellAutocast(id, bookType | name[, rank]) (`0x541020`) -> autoCastAllowed,
    // autoCastEnabled, 1 or nil each: a name miss returns no values, else `(nil, nil)` for the
    // player book and for an empty slot.
    g.set(
        "GetSpellAutocast",
        lua.create_function(move |lua, (id, book_type): (Value, Value)| {
            let Some((id, book_type)) =
                spell_slot_args(lua, id, book_type, "GetSpellAutocast", true)?
            else {
                return Ok(MultiValue::new());
            };
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let (allowed, enabled) = book_slot(&model, id, book_type)
                .filter(|_| is_pet_book(book_type))
                .and_then(|s| s.autocast)
                .unwrap_or((false, false));
            Ok(MultiValue::from_vec(vec![flag(allowed), flag(enabled)]))
        })?,
    )?;

    // The pet book's autocast verbs (`0x5410e0`, `0x541140`, `0x5411a0`) set in the call.
    for (verb, state) in [
        ("ToggleSpellAutocast", None),
        ("EnableSpellAutocast", Some(true)),
        ("DisableSpellAutocast", Some(false)),
    ] {
        g.set(
            verb,
            lua.create_function(move |lua, (id, book_type): (Value, Value)| {
                let Some((id, book_type)) = spell_slot_args(lua, id, book_type, verb, true)? else {
                    return Ok(());
                };
                let spell_id = {
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    book_slot(&model, id, book_type)
                        .filter(|_| is_pet_book(book_type))
                        .map(|s| s.spell_id)
                        .filter(|&s| s != 0)
                };
                let Some(spell_id) = spell_id else {
                    return Ok(());
                };
                if crate::script::live::write_live(|l| l.pet_set_spell_autocast(spell_id, state))
                    == Some(true)
                {
                    crate::script::tick::fire_event_into(lua, "PET_BAR_UPDATE", Vec::new());
                }
                Ok(())
            })?,
        )?;
    }

    // CastSpellByName(name [, target]) (`0x540310`), what `SlashCmdList["CAST"]` and the secure
    // `spell` action call: the name is a string or `Usage:` (`0x54032c`), the target a unit token
    // ([`super::calls::cast_at_arg`], `0x54037b`). A name found in the player's book, then the
    // pet's (`0x540200`), casts through that book's dispatcher, as `CastSpell` does; `!name` casts
    // past it (`0x5403b0`), so a re-press never toggles the spell off.
    g.set(
        "CastSpellByName",
        lua.create_function(|lua, (name, rest): (Value, MultiValue)| {
            let name = match name {
                Value::String(_) | Value::Integer(_) | Value::Number(_) => lua
                    .coerce_string(name)?
                    .map(|s| s.to_string_lossy())
                    .unwrap_or_default(),
                _ => {
                    return Err(mlua::Error::runtime(
                        "Usage: CastSpellByName(name[, target])",
                    ))
                }
            };
            let Some(at) = super::calls::cast_at_arg(lua, rest.front()) else {
                return Ok(());
            };
            let found = {
                let pet = live_pet_book(&crate::script::model_mut_of(lua));
                resolve_spell_by_name_with_pet(&live_book().book, Some(&pet), &name)
            };
            if let Some((spell_id, pet_book)) = found {
                let via_book = !name.starts_with('!');
                super::calls::make(
                    lua,
                    if pet_book {
                        ScriptCall::CastPetSpell {
                            spell_id,
                            at,
                            via_book,
                        }
                    } else {
                        ScriptCall::CastSpell {
                            spell_id,
                            at,
                            via_book,
                        }
                    },
                );
            }
            Ok(())
        })?,
    )?;

    // CastSpellByID(spellID [, target]) (`0x53e060`): the id is a number or `Usage:`
    // (`0x53e07c`), the target a unit token (`0x53e0cb`). A spell the player knows (`0xbe6d88`)
    // casts through `0x80da40` past the book's cancel forks (`0x53e177`); an unknown id casts
    // nothing.
    //
    // Deviation: a pet's spell (`0xbe7d98`, sent as `CMSG_PET_ACTION` at `0x53e260`) casts nothing.
    g.set(
        "CastSpellByID",
        lua.create_function(|lua, (id, rest): (Value, MultiValue)| {
            let id = super::binding_abi::tointeger_arg(
                lua,
                id,
                "Usage: CastSpellByID(spellID[, target])",
            )?;
            let Some(at) = super::calls::cast_at_arg(lua, rest.front()) else {
                return Ok(());
            };
            let Ok(spell_id) = u32::try_from(id) else {
                return Ok(());
            };
            let known = super::read_live(|l| l.spell_known(spell_id))
                .unwrap_or_else(|| stand_in_slot(spell_id).is_some());
            if spell_id != 0 && known {
                super::calls::make(
                    lua,
                    ScriptCall::CastSpell {
                        spell_id,
                        at,
                        via_book: false,
                    },
                );
            }
            Ok(())
        })?,
    )?;

    g.set(
        "PickupSpell",
        lua.create_function(|lua, (id, book_type): (Value, Value)| {
            let Some((id, book_type)) = spell_slot_args(lua, id, book_type, "PickupSpell", true)?
            else {
                return Ok(MultiValue::new());
            };
            let mut model = crate::script::model_mut_of(lua);
            Ok(MultiValue::from_vec(vec![Value::Boolean(pickup_spell(
                &mut model, id, book_type,
            ))]))
        })?,
    )?;

    // SpellStopCasting() (`0x809ea0`) stops one thing and answers 1: the auto-ranged combat mode,
    // else an in-flight cast (`CMSG_CANCEL_CAST`), else a running auto-repeat
    // (`CMSG_CANCEL_AUTO_REPEAT_SPELL`). Nil with none, and on a charmed player. A channel answers
    // nil: the channel canceler is never reached, and the in-flight id is 0 mid-channel. The nil
    // matters: the ESC chain (`UIParent.lua:1489`) reaches the game menu only through it.
    g.set(
        "SpellStopCasting",
        lua.create_function(|lua, ()| {
            if let Some(step) = super::live::read_live(|l| l.stop_casting_step()).flatten() {
                super::calls::make(lua, ScriptCall::SpellStopCasting(step));
                Ok(Value::Integer(1))
            } else {
                Ok(Value::Nil)
            }
        })?,
    )?;

    // SpellCanTargetItem() (`0x7fdd10`): 1 while the targeting cursor's word carries an item bit
    // (`& 0x4010`), else nil; `SecureActionButton_OnClick` asks it after every press.
    g.set(
        "SpellCanTargetItem",
        lua.create_function(|_, ()| {
            let t = targeting();
            Ok(flag(t.active && t.wants_item))
        })?,
    )?;

    // SpellIsTargeting(): 1 while the targeting cursor is up, else nil.
    g.set(
        "SpellIsTargeting",
        lua.create_function(|_, ()| Ok(flag(targeting().active)))?,
    )?;

    // SpellCanTargetUnit("unit"): the argument is a string or a number (else `Usage:`), resolved
    // through the unit-token resolver, which raises for a token it does not know; a token naming
    // nobody answers nil, and a guid asks the target check's unit leg whether the standing word
    // clears against it, answering 1 or nil.
    g.set(
        "SpellCanTargetUnit",
        lua.create_function(|lua, unit: Value| {
            let token = crate::script::binding_abi::string_arg(
                lua,
                unit,
                r#"Usage: SpellCanTargetUnit("unit")"#,
            )?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let guid = model.token_guid(&token);
            drop(model);
            let can = guid.is_some_and(|guid| {
                super::live::read_live(|l| l.spell_can_target_unit(guid)).unwrap_or(false)
            });
            Ok(flag(can))
        })?,
    )?;

    // SpellStopTargeting(): while targeting, the targeting clear wipes the word with no packet and
    // the binding answers 1, else nil, so the ESC chain (`UIParent.lua:1490`) falls through to the
    // game menu.
    g.set(
        "SpellStopTargeting",
        lua.create_function(|lua, ()| {
            if targeting().active {
                super::calls::make(lua, ScriptCall::SpellStopTargeting);
                Ok(Value::Integer(1))
            } else {
                Ok(Value::Nil)
            }
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{HighestRankView, PetBookState, SpellBookState, SpellSlotView, SpellTabView};
    use crate::script::cursor::{CursorAction, CursorPayload};
    use crate::script::live::TestTargeting;
    use crate::script::UiScript;
    use crate::script::{CastAt, ScriptCall};

    #[test]
    fn spell_is_targeting_answers_one_or_nil() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            assert!(s.eval::<bool>("return SpellIsTargeting() == nil").unwrap());
            s.set_spell_targeting(true);
            assert!(s.eval::<bool>("return SpellIsTargeting() == 1").unwrap());
            s.set_spell_targeting(false);
            assert!(s.eval::<bool>("return SpellIsTargeting() == nil").unwrap());
        });
    }

    /// `SpellCanTargetItem` (`0x7fdd10`): an armed word with an item bit, else nil.
    #[test]
    fn spell_can_target_item_needs_an_item_word() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            let can = |s: &UiScript| {
                s.eval::<Option<i64>>("return SpellCanTargetItem()")
                    .unwrap()
            };
            assert_eq!(can(&s), None);
            s.set_spell_targeting(true);
            assert_eq!(can(&s), None, "a unit word");
            s.set_item_pick_armed(true);
            assert_eq!(can(&s), Some(1));
            s.set_spell_targeting(false);
            assert_eq!(can(&s), None);
        });
    }

    /// Two tabs: Fire (Fireball, and Fire Blast marked passive) and Frost (Frost Armor).
    fn book() -> SpellBookState {
        SpellBookState {
            tabs: vec![
                SpellTabView {
                    name: "Fire".into(),
                    texture: Some("Interface\\Icons\\Spell_Fire_FlameBolt".into()),
                    offset: 0,
                    num_spells: 2,
                },
                SpellTabView {
                    name: "Frost".into(),
                    texture: Some("Interface\\Icons\\Spell_Frost_FrostBolt02".into()),
                    offset: 2,
                    num_spells: 1,
                },
            ],
            slots: vec![
                SpellSlotView {
                    spell_id: 133,
                    name: "Fireball".into(),
                    rank: Some("Rank 1".into()),
                    texture: Some("Interface\\Icons\\Spell_Fire_FlameBolt".into()),
                    passive: false,
                    current: false,
                    cooldown: None,
                    ..Default::default()
                },
                SpellSlotView {
                    spell_id: 2136,
                    name: "Fire Blast".into(),
                    rank: Some("Rank 1".into()),
                    texture: Some("Interface\\Icons\\Spell_Fire_FireBolt02".into()),
                    passive: true, // not really passive: exercises the refusal
                    current: false,
                    cooldown: None,
                    ..Default::default()
                },
                SpellSlotView {
                    spell_id: 168,
                    name: "Frost Armor".into(),
                    rank: Some("Rank 1".into()),
                    texture: Some("Interface\\Icons\\Spell_Frost_FrostArmor02".into()),
                    passive: false,
                    current: false,
                    cooldown: None,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn is_current_cast_reads_the_slot_verdict() {
        let mut s = UiScript::new().unwrap();
        assert!(s
            .eval::<bool>("return IsSelectedSpell(1, BOOKTYPE_SPELL) == nil")
            .unwrap());
        let mut b = book();
        b.slots[0].current = true;
        s.set_spellbook(b);
        assert_eq!(
            s.eval::<i64>("return IsSelectedSpell(1, BOOKTYPE_SPELL)")
                .unwrap(),
            1
        );
        assert!(s
            .eval::<bool>("return IsSelectedSpell(2, BOOKTYPE_SPELL) == nil")
            .unwrap());
        assert!(s
            .eval::<bool>("return IsSelectedSpell(1, BOOKTYPE_PET) == nil")
            .unwrap());
        assert!(s
            .eval::<bool>("return IsSelectedSpell(99, BOOKTYPE_SPELL) == nil")
            .unwrap());
    }

    /// A pet book slot's spell (`0x53d380`) goes through the same selected test as the player's (`0x53d3c4`-`0x53d480`): the slot's own aura on the pet answers nothing.
    #[test]
    fn is_selected_spell_asks_the_one_test_of_a_pet_slot() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            let mut b = book();
            b.slots[0].current = true;
            s.set_spellbook(b);
            let slot = |spell_id, current| SpellSlotView {
                spell_id,
                current,
                ..Default::default()
            };
            let _book = s.set_pet_book(PetBookState {
                unlisted: Vec::new(),
                token: Some("PET".into()),
                slots: vec![slot(133, false), slot(17253, true)],
            });
            assert_eq!(
                s.eval::<i64>("return IsSelectedSpell(1, BOOKTYPE_PET)")
                    .unwrap(),
                1,
                "the selected test's answer for the slot's spell"
            );
            assert!(
                s.eval::<bool>("return IsSelectedSpell(2, BOOKTYPE_PET) == nil")
                    .unwrap(),
                "the test says no: the slot's own flag is not read"
            );
        });
    }

    #[test]
    fn get_spell_cooldown_reads_the_slot_triple() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(book());
        s.tick(20.0); // GetTime = 20

        // Cold slot: the reference's no-cooldown shape.
        assert_eq!(
            s.eval::<(f64, f64, i64)>("return GetSpellCooldown(1, BOOKTYPE_SPELL)")
                .unwrap(),
            (0.0, 0.0, 1)
        );

        let mut b = book();
        b.slots[0].cooldown = Some((14_000, 10_000, true)); // running: 4 s elapsed of 10
        b.slots[1].cooldown = Some((2_000, 8_000, false)); // on hold: parked since t=2
        b.slots[2].cooldown = Some((5_000, 10_000, true)); // elapsed at t=15: cold
        s.set_spellbook(b);
        assert_eq!(
            s.eval::<(f64, f64, i64)>("return GetSpellCooldown(1, BOOKTYPE_SPELL)")
                .unwrap(),
            (14.0, 10.0, 1)
        );
        // On hold survives the expiry guard.
        assert_eq!(
            s.eval::<(f64, f64, i64)>("return GetSpellCooldown(2, BOOKTYPE_SPELL)")
                .unwrap(),
            (2.0, 8.0, 0)
        );
        // Elapsed goes cold.
        assert_eq!(
            s.eval::<(f64, f64, i64)>("return GetSpellCooldown(3, BOOKTYPE_SPELL)")
                .unwrap(),
            (0.0, 0.0, 1)
        );
        // No pet book, and past the book, answer cold too.
        assert_eq!(
            s.eval::<(f64, f64, i64)>("return GetSpellCooldown(1, BOOKTYPE_PET)")
                .unwrap(),
            (0.0, 0.0, 1)
        );
        assert_eq!(
            s.eval::<(f64, f64, i64)>("return GetSpellCooldown(99, BOOKTYPE_SPELL)")
                .unwrap(),
            (0.0, 0.0, 1)
        );
    }

    /// `0x540e80`: a lone number is a spell id, a string a book name; a name the book lacks
    /// returns nothing.
    #[test]
    fn get_spell_cooldown_takes_a_spell_id_or_a_name() {
        let mut s = UiScript::new().unwrap();
        let mut b = book();
        b.slots[0].cooldown = Some((14_000, 10_000, true));
        s.set_spellbook(b);
        s.tick(20.0);
        assert_eq!(
            s.eval::<(f64, f64, i64)>("return GetSpellCooldown(133)")
                .unwrap(),
            (14.0, 10.0, 1),
            "Fireball's id, not slot 133"
        );
        assert_eq!(
            s.eval::<(f64, f64, i64)>("return GetSpellCooldown('Fireball')")
                .unwrap(),
            (14.0, 10.0, 1)
        );
        assert_eq!(
            s.eval::<(f64, f64, i64)>("return GetSpellCooldown(9999)")
                .unwrap(),
            (0.0, 0.0, 1),
            "an id in no book reads cold"
        );
        assert_eq!(
            s.eval::<i64>("return select('#', GetSpellCooldown('Nonesuch'))")
                .unwrap(),
            0
        );
    }

    #[test]
    fn tab_info_shapes_and_book_id_offsets() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.eval::<i64>("return GetNumSpellTabs()").unwrap(), 0);
        // Lua compares only the first value; `out_of_range_answers_six_values` checks the arity.
        assert!(s
            .eval::<bool>("return (GetSpellTabInfo(1)) == nil")
            .unwrap());

        s.set_spellbook(book());
        assert_eq!(s.eval::<i64>("return GetNumSpellTabs()").unwrap(), 2);

        let (name, texture, offset, num, hr_offset, hr_num) = s
            .eval::<(String, String, i64, i64, i64, i64)>("return GetSpellTabInfo(1)")
            .unwrap();
        assert_eq!(
            (
                name.as_str(),
                texture.as_str(),
                offset,
                num,
                hr_offset,
                hr_num
            ),
            ("Fire", "Interface\\Icons\\Spell_Fire_FlameBolt", 0, 2, 0, 2)
        );
        let (name2, _tex2, offset2, num2, hr_offset2, hr_num2) = s
            .eval::<(String, String, i64, i64, i64, i64)>("return GetSpellTabInfo(2)")
            .unwrap();
        assert_eq!(
            (name2.as_str(), offset2, num2, hr_offset2, hr_num2),
            ("Frost", 2, 1, 2, 1)
        );

        // Out of range: nil first.
        assert!(s.eval::<bool>("return GetSpellTabInfo(3) == nil").unwrap());
    }

    /// The 12340 shared slot reader (`0x540670`): slot + book, name + rank, name alone or with a
    /// unit token; a miss answers no values with no error, and only `CastSpell` keeps the name
    /// path off (`0x54125f`).
    #[test]
    fn the_slot_marshaller_gates_the_index_and_names_the_book() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(book());
        let _book = s.set_pet_book(pet_book());
        let mut view = crate::script::live::TestView::default();
        s.with_live(&mut view, |s| {
            for bad in ["0", "-11", "1025", "nil", "{}"] {
                let err = s
                    .eval::<mlua::Value>(&format!("return GetSpellTexture({bad}, BOOKTYPE_SPELL)"))
                    .expect_err(bad)
                    .to_string();
                assert!(
                    err.contains("GetSpellTexture(): Invalid spell slot"),
                    "{bad}: {err}"
                );
            }
            // A slot number with nil book type falls to the name path ("1"), finds no spell, and
            // returns no values with no error (`0x540709` -> `0x5407e6`).
            assert_eq!(
                s.eval::<i64>("return select('#', GetSpellTexture(1))")
                    .unwrap(),
                0,
                "missing book type falls to the name path and misses silently"
            );
            assert_eq!(
                s.eval::<i64>("return select('#', GetSpellTexture(1, nil))")
                    .unwrap(),
                0,
                "nil book type misses silently"
            );
            assert_eq!(
                s.eval::<i64>(r#"return select('#', GetSpellTexture("x", BOOKTYPE_SPELL))"#)
                    .unwrap(),
                0,
                "unknown spell name with non-unit second arg misses silently"
            );
            // `CastSpell` alone keeps the name path off (`0x541250`).
            for bad in [r#""Fireball""#, r#""Fireball", "Rank 1""#, "1"] {
                let err = s
                    .eval::<mlua::Value>(&format!("return CastSpell({bad})"))
                    .expect_err(bad)
                    .to_string();
                assert!(
                    err.contains("CastSpell(): Invalid spell slot"),
                    "{bad}: {err}"
                );
            }
            // Inside the range but past the book: nil, not an error.
            assert!(s
                .eval::<bool>("return GetSpellTexture(1024, BOOKTYPE_SPELL) == nil")
                .unwrap());
            // Truncation toward zero: 1.9 is slot 1, and so is 0.99 (`trunc(-0.01)` is 0). A numeric
            // string is a number (`lua_isnumber`).
            for one in ["1.9", "0.99", "\"1\""] {
                assert_eq!(
                    s.eval::<String>(&format!("return GetSpellName({one}, BOOKTYPE_SPELL)"))
                        .unwrap(),
                    "Fireball",
                    "{one}"
                );
            }
            let (name, _) = s
                .eval::<(String, String)>("return GetSpellName(1, \"PET\")")
                .unwrap();
            assert_eq!(
                name,
                pet_book().slots[0].name,
                "the pet list, case-insensitively"
            );
            let (name, _) = s
                .eval::<(String, String)>("return GetSpellName(1, 7)")
                .unwrap();
            assert_eq!(
                name, "Fireball",
                "a number is an accepted, player-book type"
            );
            // Form 2: name + rank text (non-unit arg 2) across player and pet books, including
            // passive spells (`0x540772`).
            assert_eq!(
                s.eval::<(String, String)>(r#"return GetSpellName("Fireball", "Rank 1")"#)
                    .unwrap(),
                ("Fireball".into(), "Rank 1".into())
            );
            assert_eq!(
                s.eval::<i64>(r#"return select('#', GetSpellName("Fireball", "Rank 99"))"#)
                    .unwrap(),
                0
            );
            // Form 3: name alone, with `(subtext)`, or with a unit token (`0x54078b`-`0x5407a0`).
            assert_eq!(
                s.eval::<String>(r#"return GetSpellTexture("Fireball")"#)
                    .unwrap(),
                "Interface\\Icons\\Spell_Fire_FlameBolt"
            );
            assert_eq!(
                s.eval::<String>(r#"return GetSpellTexture("Fireball(Rank 1)")"#)
                    .unwrap(),
                "Interface\\Icons\\Spell_Fire_FlameBolt"
            );
            assert_eq!(
                s.eval::<String>(r#"return GetSpellTexture("Fireball", "player")"#)
                    .unwrap(),
                "Interface\\Icons\\Spell_Fire_FlameBolt",
                "a unit token arg 2 takes form 3, not a rank string"
            );
            // Nothing is trimmed (`0x540272`): the name before the `(` keeps its space, and the
            // subtext its padding, so neither matches.
            for miss in [r#""Fireball (Rank 1)""#, r#""Fireball( Rank 1 )""#] {
                assert_eq!(
                    s.eval::<i64>(&format!("return select('#', GetSpellTexture({miss}))"))
                        .unwrap(),
                    0,
                    "{miss}"
                );
            }
            // Passive spells and pet spells resolve by name too.
            assert_eq!(
                s.eval::<Option<i64>>(r#"return IsPassiveSpell("Fire Blast")"#)
                    .unwrap(),
                Some(1)
            );
            assert_eq!(
                s.eval::<i64>(r#"return select('#', IsPassiveSpell("No Such Spell"))"#)
                    .unwrap(),
                0
            );
            assert_eq!(
                s.eval::<(Option<i64>, Option<i64>)>(r#"return GetSpellAutocast("Growl")"#)
                    .unwrap(),
                (Some(1), Some(1)),
                "pet book spell found by name"
            );
            assert_eq!(
                s.eval::<i64>(r#"return select('#', GetSpellAutocast("No Such Spell"))"#)
                    .unwrap(),
                0
            );
            assert!(s.eval::<bool>(r#"return PickupSpell("Fireball")"#).unwrap());
            assert_eq!(
                s.eval::<i64>(r#"return select('#', PickupSpell("No Such Spell"))"#)
                    .unwrap(),
                0
            );
        });
    }

    #[test]
    fn name_and_rank_read_through_the_book_id_seam() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(book());

        // Book id 1 (tab 1 offset 0 + button 1) -> slot 0 -> Fireball.
        let (name, rank) = s
            .eval::<(String, String)>(r#"return GetSpellName(1, BOOKTYPE_SPELL)"#)
            .unwrap();
        assert_eq!((name.as_str(), rank.as_str()), ("Fireball", "Rank 1"));
        assert_eq!(
            s.eval::<String>(r#"return GetSpellTexture(1, BOOKTYPE_SPELL)"#)
                .unwrap(),
            "Interface\\Icons\\Spell_Fire_FlameBolt"
        );

        // Book id 3 (tab 2 offset 2 + button 1) -> slot 2 -> Frost Armor.
        let (name3, _rank3) = s
            .eval::<(String, String)>(r#"return GetSpellName(3, BOOKTYPE_SPELL)"#)
            .unwrap();
        assert_eq!(name3, "Frost Armor");

        // Past the book, and an absent pet book, answer nil.
        assert!(s
            .eval::<bool>(r#"return GetSpellName(99, BOOKTYPE_SPELL) == nil"#)
            .unwrap());
        assert!(s
            .eval::<bool>(r#"return GetSpellName(1, BOOKTYPE_PET) == nil"#)
            .unwrap());
    }

    #[test]
    fn pickup_spell_payload_and_cursor_update() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(book());

        s.run(r#"picked = PickupSpell(1, BOOKTYPE_SPELL)"#).unwrap();
        assert!(s.eval::<bool>("return picked").unwrap());
        assert!(s.cursor_payload().is_some());
        assert!(
            matches!(
                s.cursor_payload(),
                Some(crate::script::CursorPayload::Spell(c))
                    if c.book_slot == 1 && c.book_type == "spell" && c.spell_id == 133
            ),
            "{:?}",
            s.cursor_payload()
        );

        s.run(
            r#"
            cursorUpdates = 0
            local f = CreateFrame("Frame", "CursorListener")
            f:RegisterEvent("CURSOR_UPDATE")
            f:SetScript("OnEvent", function() cursorUpdates = cursorUpdates + 1 end)
            "#,
        )
        .unwrap();
        // Another spell held: the clear runs and nothing is picked (`0x53bb4c`, `0x53bb76`).
        s.run(r#"PickupSpell(3, BOOKTYPE_SPELL)"#).unwrap();
        assert_eq!(
            s.eval::<i64>("return cursorUpdates").unwrap(),
            1,
            "the clear's CURSOR_UPDATE, inside the call"
        );
        assert!(s.cursor_payload().is_none(), "{:?}", s.cursor_payload());
    }

    /// The pickup clears the cursor (`0x53bb4c`) and the spell setter clears it again (`0x520a0a`), each signalling `CURSOR_UPDATE` from its tail (`0x519476`) before the spell is written (`0x520a20`); the setter signals no more, and shows the grid with the spell held (`0x520a38`).
    #[test]
    fn a_spell_pickup_signals_from_the_clear_then_shows_the_grid() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(book());
        s.run(
            r#"Log = {}
            local f = CreateFrame("Frame")
            f:RegisterEvent("CURSOR_UPDATE")
            f:RegisterEvent("ACTIONBAR_SHOWGRID")
            f:SetScript("OnEvent", function(_, event)
                Log[#Log + 1] = event .. (CursorHasSpell() and " held" or " empty")
            end)
            PickupSpell(1, BOOKTYPE_SPELL)
            Log[#Log + 1] = "after""#,
        )
        .unwrap();
        assert_eq!(
            s.eval::<Vec<String>>("return Log").unwrap(),
            [
                "CURSOR_UPDATE empty",
                "CURSOR_UPDATE empty",
                "ACTIONBAR_SHOWGRID held",
                "after"
            ]
        );
    }

    /// A held payload that is no spell goes with the clear, and the slot's spell is picked up (`0x53bb4c`, `0x53bb91`).
    #[test]
    fn pickup_spell_clears_another_payload_and_takes_the_spell() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(book());
        s.set_cursor_for_test(CursorPayload::Action(CursorAction {
            src_slot: 1,
            kind: 0,
            action: 111,
            texture: None,
        }));

        assert!(s
            .eval::<bool>(r#"return PickupSpell(1, BOOKTYPE_SPELL)"#)
            .unwrap());
        assert!(
            matches!(
                s.cursor_payload(),
                Some(crate::script::CursorPayload::Spell(c)) if c.spell_id == 133
            ),
            "{:?}",
            s.cursor_payload()
        );
    }

    #[test]
    fn passive_refuses_the_cast_but_active_queues_it() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(book());

        s.run(r#"CastSpell(1, BOOKTYPE_SPELL)"#).unwrap(); // Fireball: active
        assert_eq!(s.take_spell_casts(), vec![(133, CastAt::Selection)]);

        s.run(r#"CastSpell(2, BOOKTYPE_SPELL)"#).unwrap(); // Fire Blast: passive, refused
        assert!(s.take_spell_casts().is_empty());

        assert!(s
            .eval::<bool>(r#"return IsPassiveSpell(2, BOOKTYPE_SPELL)"#)
            .unwrap());
        assert!(!s
            .eval::<bool>(r#"return IsPassiveSpell(1, BOOKTYPE_SPELL)"#)
            .unwrap());
    }

    /// `CastSpellByName`'s second argument is a unit token (`0x54037b`), not 1.12.1's `onSelf`:
    /// nil or `""` is the selection, a token its unit, and a token the resolver does not know
    /// (a number among them) casts nothing.
    #[test]
    fn cast_spell_by_name_reads_its_second_argument_as_a_unit() {
        const ME: u64 = 0x10;
        const MOB: u64 = 0xF130_0000_0000_0001;
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(book());
        s.set_unit_guids(&crate::script::UnitGuids {
            player: ME,
            target: MOB,
            ..Default::default()
        });
        for (arg, at) in [
            ("", Some(CastAt::Selection)),
            (", nil", Some(CastAt::Selection)),
            (r#", """#, Some(CastAt::Selection)),
            (", true", Some(CastAt::Selection)),
            (r#", "player""#, Some(CastAt::Unit("player".into()))),
            (r#", "PLAYER""#, Some(CastAt::Unit("PLAYER".into()))),
            (r#", "target""#, Some(CastAt::Unit("target".into()))),
            (r#", "party1""#, Some(CastAt::Unit("party1".into()))),
            (", 1", None),
            (r#", "yes""#, None),
        ] {
            s.run(&format!(r#"CastSpellByName("Fireball"{arg})"#))
                .unwrap();
            assert_eq!(
                s.take_spell_casts(),
                at.map(|at| (133, at)).into_iter().collect::<Vec<_>>(),
                "CastSpellByName(\"Fireball\"{arg})"
            );
        }
        let err = s.run("CastSpellByName()").unwrap_err().to_string();
        assert!(
            err.contains("Usage: CastSpellByName(name[, target])"),
            "{err}"
        );
    }

    /// A leading `!` names the same spell and skips the book's cancel forks (`0x5403b0`).
    #[test]
    fn a_bang_name_casts_past_the_toggle() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(book());
        s.run(r#"CastSpellByName("!Fireball") CastSpellByName("Fireball")"#)
            .unwrap();
        let calls = s.take_script_calls();
        assert_eq!(
            calls,
            vec![
                ScriptCall::CastSpell {
                    spell_id: 133,
                    at: CastAt::Selection,
                    via_book: false
                },
                ScriptCall::CastSpell {
                    spell_id: 133,
                    at: CastAt::Selection,
                    via_book: true
                },
            ]
        );
    }

    /// `CastSpellByID` casts a known spell only, past the book's forks, at its unit argument.
    #[test]
    fn cast_spell_by_id_casts_a_known_spell() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(book());
        s.set_known_spells([133]);
        s.run("CastSpellByID(133) CastSpellByID(9999) CastSpellByID(0) CastSpellByID('133', '')")
            .unwrap();
        assert_eq!(
            s.take_script_calls(),
            vec![
                ScriptCall::CastSpell {
                    spell_id: 133,
                    at: CastAt::Selection,
                    via_book: false
                };
                2
            ]
        );
        let err = s.run("CastSpellByID('x')").unwrap_err().to_string();
        assert!(
            err.contains("Usage: CastSpellByID(spellID[, target])"),
            "{err}"
        );
    }

    /// `CastSpell`'s third argument is read as a boolean defaulting to false (`0x54128a`), on the
    /// pet book as well, and a passive is refused whatever it says.
    #[test]
    fn cast_spell_reads_on_self_from_its_third_argument() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            s.set_spellbook(book());
            let _book = s.set_pet_book(pet_book());
            for (arg, on_self) in [
                ("", false),
                (", 0.5", false),
                (r#", "false""#, false),
                (", 1", true),
                (", 1, 0", true),
                (r#", "yes""#, true),
                (r#", "on""#, true),
            ] {
                s.run(&format!("CastSpell(1, BOOKTYPE_SPELL{arg})"))
                    .unwrap();
                assert_eq!(
                    s.take_spell_casts(),
                    vec![(
                        133,
                        if on_self {
                            CastAt::Player
                        } else {
                            CastAt::Selection
                        }
                    )],
                    "CastSpell(1, BOOKTYPE_SPELL{arg})"
                );
                s.run(&format!("CastSpell(1, BOOKTYPE_PET{arg})")).unwrap();
                assert_eq!(
                    s.take_pet_spell_casts(),
                    vec![(
                        2649,
                        if on_self {
                            CastAt::Player
                        } else {
                            CastAt::Selection
                        }
                    )],
                    "CastSpell(1, BOOKTYPE_PET{arg})"
                );
            }
            s.run("CastSpell(2, BOOKTYPE_SPELL, 1) CastSpell(3, BOOKTYPE_PET, 1)")
                .unwrap();
            assert!(s.take_spell_casts().is_empty(), "a passive is refused");
            assert!(s.take_pet_spell_casts().is_empty(), "a passive is refused");
        });
    }

    /// With no pet book, as when the reference's count is 0, every pet arm answers nothing.
    #[test]
    fn an_absent_pet_book_answers_empty_everywhere() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(book());

        assert!(s
            .eval::<bool>(r#"return GetSpellName(1, BOOKTYPE_PET) == nil"#)
            .unwrap());
        assert!(s
            .eval::<bool>(r#"return GetSpellTexture(1, BOOKTYPE_PET) == nil"#)
            .unwrap());
        assert!(!s
            .eval::<bool>(r#"return IsPassiveSpell(1, BOOKTYPE_PET)"#)
            .unwrap());
        assert!(s
            .eval::<bool>(r#"local n, t = HasPetSpells() return n == nil and t == nil"#)
            .unwrap());

        s.run(r#"CastSpell(1, BOOKTYPE_PET)"#).unwrap();
        assert!(s.take_spell_casts().is_empty(), "pet cast is a no-op");
        assert!(s.take_pet_spell_casts().is_empty());

        assert!(!s
            .eval::<bool>(r#"return PickupSpell(1, BOOKTYPE_PET)"#)
            .unwrap());
        assert!(s.cursor_payload().is_none(), "pet pickup is a no-op");
    }

    /// A hunter's pet book: Growl (autocastable, on, cooling down), Claw (autocastable, off) and
    /// Avoidance (a passive, no autocast, `ACT_PASSIVE` 0x01).
    fn pet_book() -> PetBookState {
        PetBookState {
            unlisted: Vec::new(),
            token: Some("PET".into()),
            slots: vec![
                SpellSlotView {
                    spell_id: 2649,
                    name: "Growl".into(),
                    rank: Some("Rank 1".into()),
                    texture: Some("Interface\\Icons\\Ability_Physical_Taunt".into()),
                    cooldown: Some((9400, 5000, true)),
                    autocast: Some((true, true)),
                    packed: 0xC100_0000 | 2649,
                    ..Default::default()
                },
                SpellSlotView {
                    spell_id: 16827,
                    name: "Claw".into(),
                    rank: Some("Rank 1".into()),
                    texture: Some("Interface\\Icons\\Ability_Druid_Rake".into()),
                    autocast: Some((true, false)),
                    packed: 0x8100_0000 | 16827,
                    ..Default::default()
                },
                SpellSlotView {
                    spell_id: 3025,
                    name: "Avoidance".into(),
                    texture: Some("Interface\\Icons\\Spell_Nature_SpiritArmor".into()),
                    passive: true,
                    autocast: Some((false, false)),
                    packed: 0x0100_0000 | 3025,
                    ..Default::default()
                },
            ],
        }
    }

    /// `CastSpellByName` and the `SPELL ` command search the player's book, then the pet's
    /// (`0x540200`); a name in the pet bar alone has no book index for the command (`0x540650`).
    #[test]
    fn a_name_finds_the_pets_spell_after_the_players() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            s.set_spellbook(book());
            let named = |id, name: &str| SpellSlotView {
                spell_id: id,
                name: name.into(),
                ..Default::default()
            };
            let mut pet = pet_book();
            // The player's book has Fireball too.
            pet.slots.push(named(9001, "Fireball"));
            pet.unlisted.push(named(9002, "Hurl"));
            let _book = s.set_pet_book(pet);
            let casts = |s: &mut UiScript, lua: &str| {
                s.run(lua).unwrap();
                (s.take_spell_casts(), s.take_pet_spell_casts())
            };
            let pet_at = |id, at| (Vec::new(), vec![(id, at)]);
            let none = (Vec::new(), Vec::new());

            assert_eq!(
                casts(&mut s, r#"CastSpellByName("growl")"#),
                pet_at(2649, CastAt::Selection)
            );
            assert_eq!(
                casts(&mut s, r#"CastSpellByName("!Growl(Rank 1)", "player")"#),
                pet_at(2649, CastAt::Unit("player".into()))
            );
            assert_eq!(casts(&mut s, r#"CastSpellByName("Growl(Rank 2)")"#), none);
            assert_eq!(casts(&mut s, r#"CastSpellByName("Avoidance")"#), none);
            assert_eq!(
                casts(&mut s, r#"CastSpellByName("Hurl")"#),
                pet_at(9002, CastAt::Selection)
            );
            assert_eq!(
                casts(&mut s, r#"CastSpellByName("Fireball")"#).1,
                Vec::new(),
                "a name in both books stays the player's"
            );

            s.execute_binding("SPELL Growl", false).unwrap();
            assert_eq!(
                (s.take_spell_casts(), s.take_pet_spell_casts()),
                pet_at(2649, CastAt::Selection)
            );
            s.execute_binding("SPELL Hurl", false).unwrap();
            assert_eq!((s.take_spell_casts(), s.take_pet_spell_casts()), none);

            // No pet.
            let _book = s.set_pet_book(PetBookState::default());
            assert_eq!(casts(&mut s, r#"CastSpellByName("Growl")"#), none);
            s.execute_binding("SPELL Growl", false).unwrap();
            assert_eq!((s.take_spell_casts(), s.take_pet_spell_casts()), none);
        });
    }

    #[test]
    fn has_pet_spells_answers_a_count_and_a_class_token() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            let _book = s.set_pet_book(pet_book());
            assert!(s
                .eval::<bool>(r#"local n, t = HasPetSpells() return n == 3 and t == "PET""#)
                .unwrap());

            // A warlock's token, which FrameXML reads as `PET_TYPE_DEMON`.
            let mut demon = pet_book();
            demon.token = Some("DEMON".into());
            let _book = s.set_pet_book(demon);
            assert_eq!(
                s.eval::<String>("local _, t = HasPetSpells() return t")
                    .unwrap(),
                "DEMON"
            );

            // No token resolved (no `ChrClasses.dbc`) still answers a string.
            let mut untokened = pet_book();
            untokened.token = None;
            let _book = s.set_pet_book(untokened);
            assert_eq!(
                s.eval::<String>("local _, t = HasPetSpells() return t")
                    .unwrap(),
                "PET"
            );
        });
    }

    #[test]
    fn one_id_reads_two_different_books() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            s.set_spellbook(book());
            let _book = s.set_pet_book(pet_book());

            assert_eq!(
                s.eval::<String>(r#"return GetSpellName(1, BOOKTYPE_SPELL)"#)
                    .unwrap(),
                "Fireball"
            );
            assert_eq!(
                s.eval::<String>(r#"return GetSpellName(1, BOOKTYPE_PET)"#)
                    .unwrap(),
                "Growl"
            );
            // `"pet"` alone, without case; any other string, a typo too, is the player's.
            assert_eq!(
                s.eval::<String>(r#"return GetSpellName(1, "PeT")"#)
                    .unwrap(),
                "Growl"
            );
            assert_eq!(
                s.eval::<String>(r#"return GetSpellName(1, "spel")"#)
                    .unwrap(),
                "Fireball"
            );
            // Past the pet book's end: nil.
            assert!(s
                .eval::<bool>(r#"return GetSpellName(4, BOOKTYPE_PET) == nil"#)
                .unwrap());
        });
    }

    #[test]
    fn autocast_is_a_pet_only_pair() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            s.set_spellbook(book());
            let _book = s.set_pet_book(pet_book());

            assert!(s
                .eval::<bool>(
                    r#"local a, e = GetSpellAutocast(1, BOOKTYPE_PET) return a == 1 and e == 1"#
                )
                .unwrap());
            assert!(s
                .eval::<bool>(
                    r#"local a, e = GetSpellAutocast(2, BOOKTYPE_PET) return a == 1 and e == nil"#
                )
                .unwrap());
            assert!(
                s.eval::<bool>(
                    r#"local a, e = GetSpellAutocast(3, BOOKTYPE_PET) return a == nil and e == nil"#
                )
                .unwrap(),
                "a passive is not autocastable"
            );
            assert!(
            s.eval::<bool>(
                r#"local a, e = GetSpellAutocast(1, BOOKTYPE_SPELL) return a == nil and e == nil"#
            )
            .unwrap(),
            "the PLAYER book never answers a pair"
        );
            assert!(
                s.eval::<bool>(
                    r#"local a, e = GetSpellAutocast(9, BOOKTYPE_PET) return a == nil and e == nil"#
                )
                .unwrap(),
                "still two returns out of range"
            );
        });
    }

    /// The book's set runs inside the call (`0x5d5e10`): only an autocast-allowed pet word flips, the bar's signal comes after it (`0x5d5fe8`).
    #[test]
    fn only_an_autocastable_pet_slot_sets_its_autocast() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            s.set_spellbook(book());
            let _book = s.set_pet_book(pet_book());

            s.run(
                r#"ToggleSpellAutocast(1, BOOKTYPE_PET)
               ToggleSpellAutocast(3, BOOKTYPE_PET)
               ToggleSpellAutocast(9, BOOKTYPE_PET)
               ToggleSpellAutocast(1, BOOKTYPE_SPELL)"#,
            )
            .unwrap();
            assert_eq!(
                crate::script::live::take_test_spell_autocasts(),
                vec![(2649, false)]
            );
            assert!(
                s.eval::<bool>(
                    "local a, e = GetSpellAutocast(1, BOOKTYPE_PET) return a == 1 and e == nil"
                )
                .unwrap(),
                "the next verb reads it off"
            );
            s.run("EnableSpellAutocast(1, BOOKTYPE_PET) EnableSpellAutocast(1, BOOKTYPE_PET)")
                .unwrap();
            assert_eq!(
                crate::script::live::take_test_spell_autocasts(),
                vec![(2649, true), (2649, true)]
            );
            assert!(s.take_spell_casts().is_empty());
        });
    }

    #[test]
    fn a_pet_cast_queues_apart_from_a_player_cast() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            s.set_spellbook(book());
            let _book = s.set_pet_book(pet_book());

            s.run(
                r#"CastSpell(1, BOOKTYPE_PET)
               CastSpell(3, BOOKTYPE_PET)
               CastSpell(1, BOOKTYPE_SPELL)"#,
            )
            .unwrap();
            assert_eq!(
                s.take_pet_spell_casts(),
                vec![(2649, CastAt::Selection)],
                "the passive refused"
            );
            assert_eq!(s.take_spell_casts(), vec![(133, CastAt::Selection)]);
            assert!(s.take_pet_spell_casts().is_empty(), "drain empties");
        });
    }

    #[test]
    fn a_pet_book_pickup_carries_the_packed_word() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            s.set_spellbook(book());
            let _book = s.set_pet_book(pet_book());

            assert!(s
                .eval::<bool>(r#"return PickupSpell(1, BOOKTYPE_PET)"#)
                .unwrap());
            let Some(CursorPayload::PetAction(p)) = s.cursor_payload() else {
                panic!(
                    "expected a pet action payload, got {:?}",
                    s.cursor_payload()
                );
            };
            assert_eq!(p.packed, 0xC100_0000 | 2649);
            assert_eq!(p.src_slot, 0, "it came out of the book, not off the bar");

            // The player book still produces a spell payload.
            s.run("ClearCursor()").unwrap();
            assert!(s
                .eval::<bool>(r#"return PickupSpell(1, BOOKTYPE_SPELL)"#)
                .unwrap());
            assert!(matches!(s.cursor_payload(), Some(CursorPayload::Spell(_))));
        });
    }

    /// The reference reads a pet book cooldown through the shared cooldown read (`edx = isPet`), as
    /// `GetPetActionCooldown` does, so the book and the bar agree.
    #[test]
    fn the_pet_books_cooldown_is_the_pets_own() {
        crate::script::live::lending(&mut crate::script::live::TestView::default(), || {
            let mut s = UiScript::new().unwrap();
            s.tick(10.0); // GetTime == 10
            s.set_spellbook(book());
            let _book = s.set_pet_book(pet_book());

            let (start, duration, enable) = s
                .eval::<(f64, f64, i32)>(r#"return GetSpellCooldown(1, BOOKTYPE_PET)"#)
                .unwrap();
            assert!((start - 9.4).abs() < 1e-9, "start {start}");
            assert!((duration - 5.0).abs() < 1e-9);
            assert_eq!(enable, 1);
            // The player book's slot 1 has none.
            assert_eq!(
                s.eval::<(f64, f64, i32)>(r#"return GetSpellCooldown(1, BOOKTYPE_SPELL)"#)
                    .unwrap(),
                (0.0, 0.0, 1)
            );

            s.tick(5.0); // now == 15 > 9.4 + 5.0
            assert_eq!(
                s.eval::<(f64, f64, i32)>(r#"return GetSpellCooldown(1, BOOKTYPE_PET)"#)
                    .unwrap(),
                (0.0, 0.0, 1)
            );
        });
    }

    #[test]
    fn a_rankless_spell_answers_an_empty_rank_and_still_two_values() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(SpellBookState {
            tabs: Vec::new(),
            slots: vec![
                SpellSlotView {
                    spell_id: 6603,
                    name: "Attack".into(),
                    rank: None,
                    ..Default::default()
                },
                SpellSlotView {
                    spell_id: 78,
                    name: "Heroic Strike".into(),
                    rank: Some("Rank 1".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });

        assert_eq!(s.arity(r#"GetSpellName(1, "spell")"#).unwrap(), 2);
        let (name, rank) = s
            .eval::<(String, String)>(r#"return GetSpellName(1, "spell")"#)
            .unwrap();
        assert_eq!((name.as_str(), rank.as_str()), ("Attack", ""));
        assert!(
            s.eval::<bool>(r#"local _, r = GetSpellName(1, "spell") return r ~= nil"#)
                .unwrap(),
            "the rankless rank must be a STRING, not nil"
        );
        // Two addon idioms that a nil rank breaks: a table key and a `string.find` argument.
        s.run(r#"local _, r = GetSpellName(1, "spell") local t = {} t[r] = 1"#)
            .expect("a rankless rank must be a legal table key");
        s.run(r#"local _, r = GetSpellName(1, "spell") string.find(r, "(%d+)")"#)
            .expect("a rankless rank must be a legal string.find argument");
        // A ranked spell is unchanged.
        assert_eq!(
            s.eval::<(String, String)>(r#"return GetSpellName(2, "spell")"#)
                .unwrap(),
            ("Heroic Strike".to_string(), "Rank 1".to_string())
        );

        // An empty slot inside the range is two nils.
        assert_eq!(s.arity(r#"GetSpellName(9, "spell")"#).unwrap(), 2);
        assert!(s
            .eval::<bool>(r#"local a, b = GetSpellName(9, "spell") return a == nil and b == nil"#)
            .unwrap());

        // Id 1025 is index 1024, past the `[0, 0x400)` gate: it raises.
        let err = s
            .run(r#"GetSpellName(1025, "spell")"#)
            .expect_err("an out-of-range slot must raise");
        assert!(
            format!("{err}").contains("GetSpellName(): Invalid spell slot"),
            "got {err}"
        );
        // Id 1023 is inside it and answers.
        assert_eq!(s.arity(r#"GetSpellName(1023, "spell")"#).unwrap(), 2);
    }

    /// The assertion is that a handler ran, not that a frame repainted: the repaint is FrameXML's.
    #[test]
    fn update_spells_fires_spells_changed_and_touches_nothing() {
        let s = UiScript::new().unwrap();
        s.run(
            r#"
            fired = 0
            local f = CreateFrame("Frame", "SpellsWatcher")
            f:RegisterEvent("SPELLS_CHANGED")
            f:SetScript("OnEvent", function() fired = fired + 1 end)
            "#,
        )
        .unwrap();
        assert_eq!(s.eval::<i64>("return fired").unwrap(), 0);
        s.run("UpdateSpells()").unwrap();
        assert_eq!(
            s.eval::<i64>("return fired").unwrap(),
            1,
            "UpdateSpells must fire SPELLS_CHANGED synchronously, as the event signal does"
        );
        // Zero returns, `reference/3.3.5a-shapes.tsv`'s `arity = 0 (exact)`.
        assert_eq!(s.arity("UpdateSpells()").unwrap(), 0);
        assert!(s.errors().is_empty(), "errors: {:?}", s.errors());
    }

    /// On an empty book, where a "has any spells" reading would answer 0.
    #[test]
    fn player_has_spells_is_one_even_with_an_empty_book() {
        let s = UiScript::new().unwrap();
        assert_eq!(s.eval::<i64>("return GetNumSpellTabs()").unwrap(), 0);
        assert_eq!(s.eval::<i64>("return PlayerHasSpells()").unwrap(), 1);
        assert_eq!(s.arity("PlayerHasSpells()").unwrap(), 1);
    }

    /// The count is the assertion: `(GetSpellTabInfo(0)) == nil` holds for a single nil too.
    #[test]
    fn out_of_range_answers_six_values() {
        let s = UiScript::new().unwrap();
        for idx in ["0", "1", "99", "-1", "0.5"] {
            assert_eq!(
                s.arity(&format!("GetSpellTabInfo({idx})")).unwrap(),
                6,
                "GetSpellTabInfo({idx}) must answer six values"
            );
            assert_eq!(
                s.eval::<i64>(&format!(
                    "local _,_,o,n,ho,hn = GetSpellTabInfo({idx}) return o + n + ho + hn"
                ))
                .unwrap(),
                0,
                "GetSpellTabInfo({idx}) slots 3-6 must be NUMBERS summing to 0"
            );
            assert!(s
                .eval::<bool>(&format!("return (GetSpellTabInfo({idx})) == nil"))
                .unwrap());
        }
    }

    #[test]
    fn tab_index_raises_when_absent_and_coerces_a_numeric_string() {
        let mut s = UiScript::new().unwrap();
        for bad in [
            "GetSpellTabInfo()",
            "GetSpellTabInfo(nil)",
            "GetSpellTabInfo({})",
            "GetSpellTabInfo('abc')",
        ] {
            let err = s.run(bad).expect_err(bad);
            assert!(
                format!("{err}").contains("Usage: GetSpellTabInfo(index)"),
                "{bad}: got {err}"
            );
        }
        s.set_spellbook(book());
        // "1" coerces as 1 does.
        assert_eq!(
            s.eval::<String>("return (GetSpellTabInfo('1'))").unwrap(),
            s.eval::<String>("return (GetSpellTabInfo(1))").unwrap()
        );
    }

    fn ranked(spell_id: u32, name: &str, rank: &str) -> SpellSlotView {
        SpellSlotView {
            spell_id,
            name: name.into(),
            rank: Some(rank.into()),
            ..Default::default()
        }
    }

    /// Two tabs: Fireball ranks 1-3 and an unranked same-name follower in one, Frostbolt 1-2 in
    /// the other, each ascending as the re-sort leaves them.
    fn ranked_book() -> SpellBookState {
        SpellBookState {
            tabs: vec![
                SpellTabView {
                    name: "Fire".into(),
                    offset: 0,
                    num_spells: 5,
                    ..Default::default()
                },
                SpellTabView {
                    name: "Frost".into(),
                    offset: 5,
                    num_spells: 2,
                    ..Default::default()
                },
            ],
            slots: vec![
                ranked(133, "Fireball", "Rank 1"),
                ranked(143, "Fireball", "Rank 2"),
                ranked(145, "Fireball", "Rank 3"),
                ranked(2136, "Fire Blast", "Rank 1"),
                ranked(2137, "Fire Blast", ""),
                ranked(116, "Frostbolt", "Rank 1"),
                ranked(205, "Frostbolt", "Rank 2"),
            ],
            ..Default::default()
        }
    }

    /// `0x53cb0f`-`0x53cd31`: a slot folds under a same-named follower with a rank number, so
    /// Fireball keeps rank 3 alone and Fire Blast keeps both (its follower parses to 0).
    #[test]
    fn the_highest_rank_view_folds_lower_ranks_per_tab() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(ranked_book());
        let tab = |i: i64| {
            s.eval::<(i64, i64, i64, i64)>(&format!(
                "local _,_,o,n,ho,hn = GetSpellTabInfo({i}) return o, n, ho, hn"
            ))
            .unwrap()
        };
        assert_eq!(tab(1), (0, 5, 0, 3));
        assert_eq!(tab(2), (5, 2, 3, 1));
        // Highest-rank slot -> full-book slot: Fireball 3, Fire Blast 1, Fire Blast, Frostbolt 2.
        let known: Vec<i64> = (1..=4)
            .map(|i| {
                s.eval::<i64>(&format!("return GetKnownSlotFromHighestRankSlot({i})"))
                    .unwrap()
            })
            .collect();
        assert_eq!(known, vec![3, 4, 5, 7]);
    }

    /// `0x53b650`: past the view, at or below 0, or not a number, the answer is 0, one value.
    #[test]
    fn known_slot_answers_zero_off_the_view() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(ranked_book());
        for arg in ["5", "0", "-1", "nil", "'x'", "{}"] {
            let call = format!("GetKnownSlotFromHighestRankSlot({arg})");
            assert_eq!(s.arity(&call).unwrap(), 1, "{call}");
            assert_eq!(
                s.eval::<i64>(&format!("return {call}")).unwrap(),
                0,
                "{call}"
            );
        }
        // A numeric string coerces.
        assert_eq!(
            s.eval::<i64>("return GetKnownSlotFromHighestRankSlot('1')")
                .unwrap(),
            3
        );
    }

    /// The slot is `lua_tointeger` less one (`0x53b65b`), checked unsigned against the view:
    /// half rounds to even, and NaN and every number past the i32 range answer 0, -2^63 and below
    /// as well, where a 64-bit conversion less one overflowed.
    #[test]
    fn the_known_slot_takes_12340s_tointeger() {
        let mut s = UiScript::new().unwrap();
        s.set_spellbook(ranked_book());
        for (arg, want) in [
            ("1.5", 4),
            ("2.5", 4),
            ("-1 / 0", 0),
            ("-2 ^ 63", 0),
            ("-1e19", 0),
            ("1 / 0", 0),
            ("0 / 0", 0),
            ("2 ^ 32 + 1", 0),
        ] {
            let call = format!("return GetKnownSlotFromHighestRankSlot({arg})");
            assert_eq!(s.eval::<i64>(&call).unwrap(), want, "{call}");
        }
    }

    /// The fold stops at the tab edge (the deviation on [`HighestRankView`]): a tab's last spell
    /// stays even when the next tab opens with a ranked spell of its name.
    #[test]
    fn the_fold_never_crosses_into_the_next_tab() {
        let book = SpellBookState {
            tabs: vec![
                SpellTabView {
                    offset: 0,
                    num_spells: 1,
                    ..Default::default()
                },
                SpellTabView {
                    offset: 1,
                    num_spells: 1,
                    ..Default::default()
                },
            ],
            slots: vec![ranked(1, "Shared", "Rank 1"), ranked(2, "Shared", "Rank 2")],
            ..Default::default()
        };
        let view = HighestRankView::of(&book);
        assert_eq!(view.spell_ids, vec![1, 2]);
        assert_eq!(view.tab_counts, vec![1, 1]);
    }
}
