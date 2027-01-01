//! The quest-log verbs the stock `QuestLogFrame.lua` calls, over the row table the app's rebuild writes ([`QuestLogRow`]) and each row's answers read through the live view at the call; the selection, abandon mark and share hold quest ids, and a header fold re-sorts the rows in the verb (`0x5e0c00`).

use crate::script::binding_abi::NumArg;
use mlua::{Lua, MultiValue, Value};

use super::binding_abi::{chop, flag, ftol_arg, number_value};
use super::quest::QuestItemView;
use super::Model;

/// One quest-log row; its 1-based position in [`QuestLogState::entries`] is the index every verb
/// takes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuestLogEntryView {
    /// The slot's quest id, never returned to Lua; watches, marks and shares key on it, as
    /// indexes shift.
    pub quest_id: u32,
    pub title: String,
    /// `GetQuestLogTitle`'s return 2, which colors the stock row.
    pub level: u32,
    /// The bare tag word (`Elite`, `Dungeon`, `Raid`, …) from the template's `Type` through
    /// `QuestInfo.dbc`; the stock row adds the parentheses (`QuestLogFrame.lua:195`). `None`,
    /// never `Some("")`, for no tag: the row branches on its presence (`QuestLogFrame.lua:194`).
    pub tag: Option<String>,
    /// A zone header row, which the app builds from each quest's `ZoneOrSort`.
    pub is_header: bool,
    /// `GetQuestLogPushable`: the template's `QUEST_FLAGS_SHARABLE` (`0x8`), false until the
    /// template arrives, as the reference reads the same cache.
    pub pushable: bool,
    /// A collapsed header (`isCollapsed`): its group's bit is clear in the collapse filter.
    pub collapsed: bool,
    /// A quest under a collapsed header: still a row every index verb reaches, sorted past the
    /// shown ones (`0x5e08f0`), and not counted by `GetNumQuestLogEntries`' first return.
    pub hidden: bool,
    /// The row's header group: its place among the sorted sort types, which names its bit in
    /// `questLogCollapseFilter` (`0x5e0c00`).
    pub sort_index: u32,
    /// `isComplete`: `-1` failed (the slot's fail bit or the client's expiry mark), `1` when the
    /// completion test passes (`0x5e0ea0`), else `0` (nil).
    pub complete: i32,
    /// The objective-less test (`0x5e10b0`): no kill, item (bar a lone starting item), player,
    /// reputation, money or exploration requirement, and not failed.
    pub no_objectives: bool,
    /// `GetAbandonQuestItems` for this quest (`0x5e3d60`): the quest-bound items carried that no
    /// other logged quest needs, joined by `", "`; `None` for none.
    pub abandon_items: Option<String>,
    /// The slot's deadline in unix seconds, 0 when untimed: a stamp the timer verbs count down to against the server clock at the call (`0x5e4320`).
    pub timer: u32,
    /// `GetQuestLogTitle`'s `suggestedGroup`, the template's suggested players (`+0x18`,
    /// `0x5ded30`); 0 on a header.
    pub suggested_group: u32,
    /// `isDaily`: the template's `0x1000` flag (`0x5decc0`).
    pub is_daily: bool,
    /// This row's leaderboard in the walk's order (`0x5e1460`): the end text, the kill and
    /// GameObject rows, the required items, the intermediate drops while incomplete, then one
    /// `player`, `reputation` or `log` line, which answers every index past the others. The
    /// leaderboard verbs serve any row, selected or not.
    pub objectives: Vec<QuestLogObjectiveView>,
    /// The template names a faction (`+0x1c`), a counted line even with no row (`0x5e1300`).
    pub rep_objective: bool,
    /// This row's detail pane, `None` on a header. Per row, not per selection: the reference's
    /// detail verbs read the selection that `SelectQuestLogEntry` wrote and look the quest up in
    /// the same call, so a select-then-read answers about the row just selected.
    pub detail: Option<QuestLogDetail>,
    /// `GetQuestLogCompletionText` (`0x5e06d0`): the template's end text, or its objectives text
    /// when the end text is empty or flag `0x40000` is set, through the quest text parser.
    pub completion_text: String,
    /// The map blob's objective mask (`0x5e2950`): bit `i` an open kill or GameObject objective,
    /// `4 + i` an item short, `10 + i` a drop not carried, `0x10000` an unmet event; all ones once
    /// complete, 0 when failed.
    pub poi_objectives: u32,
}

/// One objective line (`GetQuestLogLeaderBoard`), `text` formatted by the app, as
/// "Kobold Vermin slain: 3/10".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuestLogObjectiveView {
    pub text: String,
    /// The type string: `"event"`, `"monster"`, `"object"`, `"item"`, `"player"`,
    /// `"reputation"` or `"log"`.
    pub kind: String,
    /// Done: the stock log greys the line and appends `(Complete)` (`QuestLogFrame.lua:389`).
    pub finished: bool,
    /// An intermediate drop's line (`QUEST_INTERMEDIATE_ITEMS_NEEDED`), which
    /// `GetNumQuestLeaderBoards` never counts (`0x5e1300`).
    pub intermediate: bool,
    /// The line's `%d/%d`, `cur` clamped to `req`, not returned to Lua. The app's progress
    /// announce compares these, as a turn-in destroys the items a frame or two before the slot
    /// clears and the line dips to `0/req`, which text alone cannot tell from progress.
    pub cur: u32,
    /// See [`Self::cur`].
    pub req: u32,
}

/// A quest's detail pane, from the app's template and name caches.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuestLogDetail {
    /// `GetQuestLogQuestText`'s return 1.
    pub description: String,
    /// `GetQuestLogQuestText`'s return 2, the objectives paragraph, not the leaderboard lines.
    pub objectives_text: String,
    /// `GetQuestLogRequiredMoney`, in copper.
    pub required_money: u32,
    /// `GetQuestLogRewardMoney`, in copper.
    pub reward_money: u32,
    /// `GetNumQuestLogChoices`/`GetQuestLogChoiceInfo`.
    pub choices: Vec<QuestItemView>,
    /// `GetNumQuestLogRewards`/`GetQuestLogRewardInfo`.
    pub rewards: Vec<QuestLogQuestItem>,
    /// The template's `rewSpell`, as `GetQuestLogRewardSpell` answers it.
    pub reward_spell: Option<super::quest::QuestRewardSpell>,
    /// The XP, honor, talent, arena, title and reputation rewards the app resolves.
    pub extras: super::quest::QuestRewardExtras,
}

/// A quest-log reward row is the same shape as a questgiver panel row.
pub type QuestLogQuestItem = QuestItemView;

/// A log seeded into a VM no app lends rows to (the VM's own tests, the addon harness): the rows in log order and each quest's answers. The app writes only the row table, [`QuestLogRow`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuestLogState {
    /// Every row in log order, the quests folded under a collapsed header last.
    pub entries: Vec<QuestLogEntryView>,
    /// `GetDailyQuestsCompleted`'s answer.
    pub daily_completed: u32,
}

/// One row of the log's row table (`0x5e6ad6`): a quest's id and log slot, or a header's sort type.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuestLogRow {
    pub quest_id: u32,
    /// The quest's `PLAYER_QUEST_LOG` slot (`0x5e6adc`).
    pub slot: u8,
    /// A header row (`0x5e6b6e`).
    pub is_header: bool,
    /// A header's name, from its sort type.
    pub title: String,
    /// The row's header group: its place among the sorted sort types (`0x5e6b47`).
    pub sort_index: u32,
    /// A header whose group's bit is clear in the collapse filter.
    pub collapsed: bool,
    /// A quest under a collapsed header, sorted past the shown rows (`0x5e08f0`).
    pub hidden: bool,
}

/// The rows' counts: shown and quests, folded ones included (`0x5df010`).
pub(crate) fn counts(rows: &[QuestLogRow]) -> (usize, usize) {
    let shown = rows.iter().filter(|r| !r.hidden).count();
    (shown, rows.iter().filter(|r| !r.is_header).count())
}

/// A seeded log's answers, consulted where no view lends quest rows.
#[derive(Default)]
struct Seed {
    rows: std::collections::HashMap<u32, QuestLogEntryView>,
    daily: u32,
}

thread_local! {
    static SEEDED: std::cell::RefCell<Seed> = std::cell::RefCell::default();
}

/// The VM's `GlobalStrings.lua` lookup the leaderboard formats through ([`crate::strings::global`]).
fn global_strings(lua: &Lua) -> impl Fn(&str) -> Option<String> + '_ {
    move |key| crate::strings::global(lua, key)
}

/// A quest's answers computed at the call from its slot and the caches (`0x5e0000`, `0x5e0070`, `0x5e0d20`, `0x5e0ea0`, `0x5e1460`); a seeded log's where no view lends them.
fn quest_answers(
    quest_id: u32,
    slot: u8,
    get: &dyn Fn(&str) -> Option<String>,
) -> Option<QuestLogEntryView> {
    match super::write_live(|l| l.quest_log_row(quest_id, slot, get)).flatten() {
        Some(answer) => answer,
        None => SEEDED.with(|s| s.borrow().rows.get(&quest_id).cloned()),
    }
}

/// A row with its answers: a header's from the row, a quest's computed at the call.
pub(crate) fn resolve(lua: &Lua, row: &QuestLogRow) -> QuestLogEntryView {
    resolve_with(row, &global_strings(lua))
}

/// [`resolve`] with the line formats `get` gives.
fn resolve_with(row: &QuestLogRow, get: &dyn Fn(&str) -> Option<String>) -> QuestLogEntryView {
    if row.is_header {
        return QuestLogEntryView {
            title: row.title.clone(),
            is_header: true,
            collapsed: row.collapsed,
            sort_index: row.sort_index,
            ..Default::default()
        };
    }
    let mut e = quest_answers(row.quest_id, row.slot, get).unwrap_or_default();
    e.quest_id = row.quest_id;
    e.is_header = false;
    e.collapsed = false;
    e.sort_index = row.sort_index;
    e.hidden = row.hidden;
    e
}

/// The row at a 0-based index with its answers.
pub(crate) fn entry_at(lua: &Lua, model: &Model, index: usize) -> Option<QuestLogEntryView> {
    model.quest_log.get(index).map(|r| resolve(lua, r))
}

/// Every row with its answers, in log order.
pub(crate) fn entries(lua: &Lua, model: &Model) -> Vec<QuestLogEntryView> {
    model.quest_log.iter().map(|r| resolve(lua, r)).collect()
}

/// The quest's row, folded or not (`0x5deeb0`).
pub(crate) fn quest_row_of(model: &Model, quest_id: u32) -> Option<&QuestLogRow> {
    model
        .quest_log
        .iter()
        .find(|r| !r.is_header && r.quest_id == quest_id)
}

/// A logged quest's answers where only the numbers are read, no line formatted.
pub(crate) fn quest_numbers(model: &Model, quest_id: u32) -> Option<QuestLogEntryView> {
    quest_row_of(model, quest_id).map(|r| resolve_with(r, &|_| None))
}

/// The quest's row with its answers, folded or not.
pub(crate) fn quest_entry(lua: &Lua, model: &Model, quest_id: u32) -> Option<QuestLogEntryView> {
    quest_row_of(model, quest_id).map(|r| resolve(lua, r))
}

/// A quest's detail pane computed at the call; a seeded log's where no view lends it.
pub(crate) fn quest_detail(row: &QuestLogRow) -> Option<QuestLogDetail> {
    if row.is_header {
        return None;
    }
    match super::write_live(|l| l.quest_log_detail(row.quest_id, row.slot)).flatten() {
        Some(detail) => detail,
        None => SEEDED.with(|s| s.borrow().rows.get(&row.quest_id)?.detail.clone()),
    }
}

/// `GetDailyQuestsCompleted`'s count at the call (`0x58db30`); a seeded log's where no view lends it.
fn daily_completed() -> u32 {
    super::read_live(|l| l.daily_quests_completed())
        .flatten()
        .unwrap_or_else(|| SEEDED.with(|s| s.borrow().daily))
}

/// Mark a seeded quest failed, as the expiry mark reads in a lent view's answers.
fn fail_seeded(quest_id: u32) {
    SEEDED.with(|s| {
        if let Some(e) = s.borrow_mut().rows.get_mut(&quest_id) {
            e.complete = -1;
        }
    });
}

/// Whether a row reads settled: complete (`0x5e0ea0`) or objective-less (`0x5e10b0`).
pub(crate) fn settled(e: &QuestLogEntryView) -> bool {
    e.complete == 1 || e.no_objectives
}

/// The quest-complete test (`0x58bcb0`), which the greeting and gossip active rows read: the
/// quest's log row, folded or not, passes the completion test or the objective-less one. A quest
/// off the log answers false, as its index lookup misses.
pub(crate) fn quest_complete_at(lua: &Lua, model: &Model, quest_id: u32) -> bool {
    quest_entry(lua, model, quest_id).is_some_and(|e| settled(&e))
}

/// Re-sorts the rows on a collapse filter, as the rebuild and every fold do (`0x5e0b80`): a header
/// whose bit is clear reads collapsed, and its quests sort past every shown row, each group in its
/// order. `rows` must already be grouped as the log is, each header before its quests.
pub fn fold_quest_log(rows: &mut [QuestLogRow], filter: i32) {
    let open = |sort: u32| sort >= 25 || (1i64 << sort) & i64::from(filter) != 0;
    for e in rows.iter_mut() {
        if e.is_header {
            e.collapsed = !open(e.sort_index);
        } else {
            e.hidden = !open(e.sort_index);
        }
    }
    // The comparator (`0x5e08f0`): shown before folded, then by sort index, a header first.
    rows.sort_by_key(|e| (e.hidden, e.sort_index, !e.is_header));
}

/// A quest verb's step, applied by the app inside the call ([`super::ScriptCall::Quest`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestRequest {
    /// `AbandonQuest()`: the marked quest's log slot in `CMSG_QUESTLOG_REMOVE_QUEST` (`0x5e0d19` -> `0x6d4f80`).
    Abandon { quest: u32, slot: u8 },
    /// `QuestLogPushQuest()`: the quest in `CMSG_PUSHQUESTTOPARTY` (`0x5e4f97` -> `0x6d4f00`).
    Push { quest: u32 },
    /// `ConfirmAcceptQuest()`: the held confirm's quest in `CMSG_QUEST_CONFIRM_ACCEPT` (`0x58c955`).
    ConfirmAccept,
    /// `QueryQuestsCompleted()`: the empty `CMSG_QUERY_QUESTS_COMPLETED` (`0x5b1be7`).
    QueryCompleted,
    /// `SelectQuestLogEntry()`'s minimap point (`0x5dffa0`): `clear` takes the shown one down, then `quest`'s is shown, 0 for none.
    SelectionPoint { clear: bool, quest: u32 },
    /// The tracking load's flip of the low-level quest type: every visible object's marker is refreshed inside the load (`0x57e0d4`, `0x57e0e0`).
    TrivialTracking(bool),
}

/// A rebuild's rows before the fold, and the sort types it carries the collapse filter between (`0x5e6940`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuestLogPlan {
    pub rows: Vec<QuestLogRow>,
    pub old_sort_types: Vec<i32>,
    pub new_sort_types: Vec<i32>,
    /// The re-ask was due and is disarmed, so the tail sends `CMSG_QUERY_TIME` after the POI query (`0x5e6d79`).
    pub query_time: bool,
}

/// The rebuild's carry of the collapse filter to its new sort types (`0x5e69a7`-`0x5e6bfc`): a sort type kept keeps its bit, a new one opens, and bits past the sort types keep their value. Deviation: the reference keys its old list by signed id, negated when open, so the id-0 header reads folded after every rebuild; here the old bit is read by position.
pub fn carry_collapse_filter(filter: i32, old: &[i32], new: &[i32]) -> i32 {
    let mut out = filter;
    for (i, st) in new.iter().enumerate().take(25) {
        let open = old
            .iter()
            .position(|o| o == st)
            .is_none_or(|j| filter & (1 << j) != 0);
        if open {
            out |= 1 << i;
        } else {
            out &= !(1 << i);
        }
    }
    out
}

/// The selection's 1-based row in the new rows: a quest id (`0x5dffa0`) follows its quest, a quest gone leaves none.
pub fn remap_selection(selected: u32, rows: &[QuestLogRow]) -> u32 {
    if selected == 0 {
        return 0;
    }
    rows.iter()
        .position(|r| !r.is_header && r.quest_id == selected)
        .map_or(0, |i| i as u32 + 1)
}

/// The rebuild's VM half: the filter carried and set (`0x5e6c0e`), the rows folded (`0x5e6c13`) and written, then its tail sent ([`send_rebuild_tail`]).
pub(crate) fn apply_plan(model: &mut Model, plan: QuestLogPlan) -> RebuildTail {
    let query_time = plan.query_time;
    let filter = carry_collapse_filter(
        collapse_filter(model),
        &plan.old_sort_types,
        &plan.new_sort_types,
    );
    let mut rows = plan.rows;
    fold_quest_log(&mut rows, filter);
    let selection = remap_selection(selected_id(model), &rows);
    if collapse_filter(model) != filter {
        set_collapse_filter(model, filter);
    }
    model.quest_log_selection = selection;
    model.quest_log = rows;
    super::quest_watch::on_quest_log(model);
    RebuildTail {
        pois: super::quest_watch::rebuild_poi_asks(model),
        query_time,
    }
}

/// What a rebuild sends once its rows are written.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct RebuildTail {
    /// The quests with no POI held, in log-slot order (`0x5e6aab`-`0x5e6abe`).
    pois: Vec<u32>,
    query_time: bool,
}

/// The rebuild's sends in its order: the POI query (`0x5e6cd1`), then a due time query (`0x5e6d79`).
pub(crate) fn send_rebuild_tail(tail: RebuildTail) {
    if !tail.pois.is_empty() || tail.query_time {
        super::write_live(|l| l.send_quest_log_tail(&tail.pois, tail.query_time));
    }
}

/// Leaderboard line count (`0x5e1300`): the lines, the template's faction apart, or 1 if complete.
fn leader_board_count(e: &QuestLogEntryView) -> i64 {
    let built = e
        .objectives
        .iter()
        .filter(|o| !o.intermediate && !matches!(o.kind.as_str(), "log" | "reputation"))
        .count() as i64;
    let counted = built + i64::from(e.rep_objective);
    if counted == 0 && e.complete == 1 {
        1
    } else {
        counted
    }
}

/// Leaderboard line `index` (0-based) of a row (`0x5e1460`): the walk's lines in order, and past
/// them, or below 0, the closing `player`, `reputation` or `log` line when there is one.
fn leader_board_line(e: &QuestLogEntryView, index: i64) -> Option<&QuestLogObjectiveView> {
    let tail = e
        .objectives
        .last()
        .filter(|o| !o.intermediate && matches!(o.kind.as_str(), "player" | "reputation" | "log"));
    match usize::try_from(index) {
        Ok(i) if i < e.objectives.len() => e.objectives.get(i),
        _ => tail,
    }
}

/// The quest row at a 1-based index over every row, a header or one out of range answering none.
/// `i64::MIN` (a caller's saturating cast of -inf) is out of range too, not an overflow.
fn quest_row_at(model: &Model, index: i64) -> Option<&QuestLogRow> {
    index
        .checked_sub(1)
        .and_then(|i| usize::try_from(i).ok())
        .and_then(|i| model.quest_log.get(i))
        .filter(|e| !e.is_header)
}

/// [`quest_row_at`] with the row's answers.
fn quest_row(lua: &Lua, model: &Model, index: i64) -> Option<QuestLogEntryView> {
    quest_row_at(model, index).map(|r| resolve(lua, r))
}

fn selected_id(model: &Model) -> u32 {
    quest_row_at(model, i64::from(model.quest_log_selection)).map_or(0, |e| e.quest_id)
}

/// The collapse filter: the `questLogCollapseFilter` CVar's value where it is registered, else
/// the model's own copy (a bare VM).
fn collapse_filter(model: &Model) -> i32 {
    model
        .cvars
        .get("questlogcollapsefilter")
        .and_then(|c| c.value.trim().parse::<i64>().ok())
        .map_or(model.quest_log_collapse_filter, |v| v as i32)
}

fn set_collapse_filter(model: &mut Model, filter: i32) {
    model.quest_log_collapse_filter = filter;
    super::cvars::set_from_engine(model, "questLogCollapseFilter", filter.to_string());
}

/// `CollapseHeader` (`0x5e0c00`) at a 0-based row: a header clears (collapse) or sets its group's
/// bit, any other index sets the filter to 0 or -1; then the rows re-sort, the selection follows
/// its quest, and `QUEST_LOG_UPDATE` is signalled.
fn collapse_header(model: &mut Model, index: i64, collapse: bool) {
    let filter = collapse_filter(model);
    let header = usize::try_from(index)
        .ok()
        .and_then(|i| model.quest_log.get(i))
        .filter(|e| e.is_header)
        .map(|e| e.sort_index);
    let filter = match header {
        // A header outside the sort types changes nothing and signals nothing (`0x5e0c42`).
        Some(sort) if sort >= 25 => return,
        Some(sort) if collapse => filter & !(1 << sort),
        Some(sort) => filter | (1 << sort),
        None if collapse => 0,
        None => -1,
    };
    set_collapse_filter(model, filter);
    let selected = selected_id(model);
    fold_quest_log(&mut model.quest_log, filter);
    if selected != 0 {
        model.quest_log_selection = model
            .quest_log
            .iter()
            .position(|e| !e.is_header && e.quest_id == selected)
            .map_or(0, |i| i as u32 + 1);
    }
    // `0x5e0c7c`.
    super::live::unique_signal(model, "QUEST_LOG_UPDATE");
}

impl super::UiScript {
    /// Run a rebuild's VM half ([`QuestLogPlan`]).
    pub fn apply_quest_log_plan(&mut self, plan: QuestLogPlan) {
        let tail = apply_plan(&mut self.model_mut(), plan);
        send_rebuild_tail(tail);
    }

    /// Write the rebuilt row table (`0x5e6940`). A watch holds while any quest row, shown or folded, carries its id, so a collapse never prunes.
    pub fn set_quest_log_rows(&mut self, rows: Vec<QuestLogRow>) {
        let mut model = self.model_mut();
        model.quest_log = rows;
        super::quest_watch::on_quest_log(&mut model);
    }

    /// Seed a log into a VM no app lends rows to: the row table, and each quest's answers for the verbs to read where no view lends them.
    pub fn seed_quest_log(&mut self, state: QuestLogState) {
        let rows = state
            .entries
            .iter()
            .map(|e| QuestLogRow {
                quest_id: e.quest_id,
                slot: 0,
                is_header: e.is_header,
                title: if e.is_header {
                    e.title.clone()
                } else {
                    String::new()
                },
                sort_index: e.sort_index,
                collapsed: e.collapsed,
                hidden: e.hidden,
            })
            .collect();
        SEEDED.with(|s| {
            *s.borrow_mut() = Seed {
                rows: state
                    .entries
                    .into_iter()
                    .filter(|e| !e.is_header)
                    .map(|e| (e.quest_id, e))
                    .collect(),
                daily: state.daily_completed,
            }
        });
        self.set_quest_log_rows(rows);
    }

    /// The `QueryQuestsCompleted()` calls made with no host lent, as a count.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_quests_completed_queries(&mut self) -> u32 {
        self.take_calls_where(|c| {
            matches!(c, super::ScriptCall::Quest(QuestRequest::QueryCompleted)).then_some(())
        })
        .len() as u32
    }

    /// Replace the completed-quest list with an answer's ids.
    pub fn set_quests_completed(&mut self, ids: Vec<u32>) {
        self.model_mut().quests_completed = ids;
    }

    /// The 1-based selection, 0 for none.
    pub fn quest_log_selection(&self) -> u32 {
        self.model_ref().quest_log_selection
    }

    /// The quest's log slot from its row, folded or not, as `AbandonQuest` searches the rows.
    pub fn quest_log_slot(&self, quest_id: u32) -> Option<u8> {
        quest_row_of(&self.model_ref(), quest_id).map(|r| r.slot)
    }

    /// The selection word (`0xc23ad8`) as the minimap point reads it: the last quest selected,
    /// kept when that quest leaves the log, 0 after an index out of range.
    pub fn quest_log_point_quest(&self) -> u32 {
        self.model_ref().quest_log_point_quest
    }

    /// The selected quest's id, 0 for none: the reference's selection (`0x5dffa0`), which the app
    /// re-finds across a rebuild.
    pub fn quest_log_selected_id(&self) -> u32 {
        selected_id(&self.model_ref())
    }

    /// The live `questLogCollapseFilter`: bit `i` set shows sort type `i`'s quests (`0x5e08f0`).
    pub fn quest_log_collapse_filter(&self) -> i32 {
        collapse_filter(&self.model_ref())
    }

    /// Store the collapse filter the rebuild carried (`0x5e6c0e`), in the CVar and the model.
    pub fn set_quest_log_collapse_filter(&mut self, filter: i32) {
        if self.quest_log_collapse_filter() != filter {
            set_collapse_filter(&mut self.model_mut(), filter);
        }
    }

    /// The `AbandonQuest()` calls made with no host lent, as quest ids.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_quest_log_abandons(&mut self) -> Vec<u32> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::Quest(QuestRequest::Abandon { quest, .. }) => Some(*quest),
            _ => None,
        })
    }

    /// The `QuestLogPushQuest()` calls made with no host lent, as quest ids.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_quest_log_pushes(&mut self) -> Vec<u32> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::Quest(QuestRequest::Push { quest }) => Some(*quest),
            _ => None,
        })
    }

    /// The `ConfirmAcceptQuest()` calls made with no host lent, as a count.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_quest_confirms(&mut self) -> u32 {
        self.take_calls_where(|c| {
            matches!(c, super::ScriptCall::Quest(QuestRequest::ConfirmAccept)).then_some(())
        })
        .len() as u32
    }

    /// Set the selection, re-pointed by the app at the same quest when a rebuild shifts the rows.
    pub fn set_quest_log_selection(&mut self, i: u32) {
        set_field!(self, quest_log_selection, i);
    }
}

/// The server clock in unix seconds, read at call time (`0x5e4320`); `None` with no view lent or before the first time response.
fn server_now() -> Option<f64> {
    super::read_live(|l| l.server_unix_time()).flatten()
}

/// Signed seconds left on a row's timer, by the reference's formula at all four of its sites:
/// `slot.timer + G - now - 1`, `G` folded into `now`, so a quest's last second reads 0. A negative
/// value drops the row from the lists (`js`) and clamps to 0 in `GetQuestLogTimeLeft`. `None` when
/// there is nothing to show:
/// - an untimed row, or a header;
/// - a failed row: vmangos sets its timer to 1 (`Player.cpp:13430`), and the reference tests the
///   fail bit `[slot+0x7] & 0x2` first;
/// - no server clock yet, the reference's never-synced `G == 0`.
fn seconds_left(entry: &QuestLogEntryView, now: Option<f64>) -> Option<i64> {
    if entry.timer == 0 || entry.complete < 0 {
        return None;
    }
    let now = now?;
    Some((f64::from(entry.timer) - now - 1.0).floor() as i64)
}

/// [`seconds_left`] for the list verbs, which drop an expired row as the reference's `js` does.
fn live_seconds_left(entry: &QuestLogEntryView, now: Option<f64>) -> Option<i64> {
    seconds_left(entry, now).filter(|&s| s >= 0)
}

/// Register the quest-log globals.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // `numEntries`, the shown rows headers included (`0xc23ae4`), and `numQuests`, every quest
    // folded or not (`0x5df010`).
    g.set(
        "GetNumQuestLogEntries",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let (shown, quests) = counts(&model.quest_log);
            Ok((shown as i64, quests as i64))
        })?,
    )?;

    // `title, level, questTag, suggestedGroup, isHeader, isCollapsed, isComplete, isDaily,
    // questID`, nine (`0x5e5cc0`). The index truncates as `_ftol` does, and a missing or
    // non-number one raises `Usage:`; out of range, or on a header, the numbers read 0. The tenth,
    // `displayQuestID`, rides the `displayQuestID` CVar, which benilla does not register.
    g.set(
        "GetQuestLogTitle",
        lua.create_function(|lua, i: Value| {
            let n = ftol_arg(lua, i, "Usage: GetQuestLogTitle(index)")?;
            let entry = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                usize::try_from(n)
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|n| entry_at(lua, &model, n))
            };
            let Some(e) = entry else {
                return Ok(MultiValue::from_vec(vec![
                    Value::Nil,
                    Value::Integer(0),
                    Value::Nil,
                    Value::Integer(0),
                    Value::Nil,
                    Value::Nil,
                    Value::Nil,
                    Value::Nil,
                    Value::Integer(0),
                ]));
            };
            let tag = match &e.tag {
                Some(t) => Value::String(lua.create_string(t)?),
                None => Value::Nil,
            };
            let complete = match e.complete {
                0 => Value::Nil,
                c => Value::Integer(i64::from(c.signum())),
            };
            // The flags are 1 or nil, never booleans; `isCollapsed` is 1 only on a folded header.
            let flag = |b: bool| if b { Value::Integer(1) } else { Value::Nil };
            let quest = |v: u32| Value::Integer(if e.is_header { 0 } else { i64::from(v) });
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&e.title)?),
                quest(e.level),
                tag,
                quest(e.suggested_group),
                flag(e.is_header),
                flag(e.is_header && e.collapsed),
                complete,
                flag(e.is_daily),
                quest(e.quest_id),
            ]))
        })?,
    )?;

    // The selection's suggested group (`0x5df870`).
    g.set(
        "GetQuestLogGroupNum",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let index = model.quest_log_selection as usize;
            Ok(index
                .checked_sub(1)
                .and_then(|n| entry_at(lua, &model, n))
                .map_or(0, |e| i64::from(e.suggested_group)))
        })?,
    )?;

    // The daily count (`0x58db30`) and its constant cap, 25 (`0x58c470`).
    g.set(
        "GetDailyQuestsCompleted",
        lua.create_function(|_, ()| Ok(i64::from(daily_completed())))?,
    )?;
    g.set("GetMaxDailyQuests", lua.create_function(|_, ()| Ok(25i64))?)?;
    // `QueryQuestsCompleted()` (`0x5b1bb0`) sends the empty request inside the call (`0x5b1be7`);
    // the answer fires `QUEST_QUERY_COMPLETE`.
    g.set(
        "QueryQuestsCompleted",
        lua.create_function(|lua, ()| {
            super::calls::make(lua, super::ScriptCall::Quest(QuestRequest::QueryCompleted));
            Ok(())
        })?,
    )?;
    // `GetQuestsCompleted([table])` (`0x5b5290`): the given table, else a new one, with
    // `[questId] = true` for each id of the last answer.
    g.set(
        "GetQuestsCompleted",
        lua.create_function(|lua, given: Option<Value>| {
            let table = match given {
                Some(Value::Table(t)) => t,
                _ => lua.create_table()?,
            };
            let ids = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data")
                .quests_completed
                .clone();
            for id in ids {
                table.raw_set(id, true)?;
            }
            Ok(table)
        })?,
    )?;

    // `SelectQuestLogEntry(index)` (`0x5e02f0` -> `0x5dffa0`): out of range clears the selection,
    // a header leaves it where it was, as the reference's selection is a quest id. Every index
    // takes the selected quest's minimap point down first; a quest row then shows its own.
    g.set(
        "SelectQuestLogEntry",
        lua.create_function(|lua, i: Value| {
            let i = ftol_arg(lua, i, "Usage: SelectQuestLogEntry(index)")?;
            let mut model = crate::script::model_mut_of(lua);
            let clear = model.quest_log_point_quest != 0;
            let mut shown = 0;
            match (i as usize)
                .checked_sub(1)
                .and_then(|n| model.quest_log.get(n))
                .map(|e| (e.is_header, e.quest_id))
            {
                None => {
                    model.quest_log_selection = 0;
                    model.quest_log_point_quest = 0;
                }
                Some((true, _)) => {}
                Some((false, id)) => {
                    model.quest_log_selection = i as u32;
                    model.quest_log_point_quest = id;
                    shown = id;
                }
            }
            drop(model);
            if clear || shown != 0 {
                let request = QuestRequest::SelectionPoint {
                    clear,
                    quest: shown,
                };
                super::calls::make(lua, super::ScriptCall::Quest(request));
            }
            Ok(())
        })?,
    )?;

    // The 1-based selection, 0 for none.
    g.set(
        "GetQuestLogSelection",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(i64::from(model.quest_log_selection))
        })?,
    )?;

    g.set(
        "GetQuestLogQuestText",
        lua.create_function(|lua, ()| {
            let (desc, obj) = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                model
                    .selected_quest_detail()
                    .map(|d| (d.description.clone(), d.objectives_text.clone()))
                    .unwrap_or_default()
            };
            Ok((
                Value::String(lua.create_string(&desc)?),
                Value::String(lua.create_string(&obj)?),
            ))
        })?,
    )?;

    // Any row's line count (`0x5e41a0`): a numeric index names a row, a header or one out of
    // range none, and anything else the selection; the watch tracker reads unselected quests
    // (`QuestLogFrame.lua:616`).
    g.set(
        "GetNumQuestLeaderBoards",
        lua.create_function(|lua, i: Value| {
            let n = lua.coerce_number(i)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let row = match n {
                Some(n) => quest_row(lua, &model, n as i64),
                None => quest_row(lua, &model, i64::from(model.quest_log_selection)),
            };
            Ok(row.as_ref().map_or(0, leader_board_count))
        })?,
    )?;

    // `text, type, finished` of line `i` (`0x5e5f60`): the row at the second argument, else the
    // selection, as a header or a row out of range also reads (`QuestLogFrame.lua:635`).
    g.set(
        "GetQuestLogLeaderBoard",
        lua.create_function(|lua, (i, quest): (Value, Value)| {
            let i = ftol_arg(lua, i, "Usage: GetQuestLogLeaderBoard(index)")?;
            let quest = super::binding_abi::coerced_number(lua, Some(quest)) as i64;
            let line = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                quest_row(lua, &model, quest)
                    .or_else(|| quest_row(lua, &model, i64::from(model.quest_log_selection)))
                    .and_then(|e| leader_board_line(&e, i64::from(i) - 1).cloned())
            };
            // Three values either way, `finished` 1 or nil (`0x5e5f60`).
            let Some(l) = line else {
                return Ok(MultiValue::from_vec(vec![
                    Value::Nil,
                    Value::Nil,
                    Value::Nil,
                ]));
            };
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&l.text)?),
                Value::String(lua.create_string(&l.kind)?),
                flag(l.finished),
            ]))
        })?,
    )?;

    // ── Detail counts + money ────────────────────────────────────────────────────────────────────
    fn install_detail_count(
        lua: &Lua,
        name: &str,
        pick: fn(&super::quest_log::QuestLogDetail) -> i64,
    ) -> mlua::Result<()> {
        lua.globals().set(
            name,
            lua.create_function(move |lua, ()| {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                Ok(model
                    .selected_quest_detail()
                    .as_ref()
                    .map(pick)
                    .unwrap_or(0))
            })?,
        )
    }
    install_detail_count(lua, "GetNumQuestLogRewards", |d| d.rewards.len() as i64)?;
    install_detail_count(lua, "GetNumQuestLogChoices", |d| d.choices.len() as i64)?;
    install_detail_count(lua, "GetQuestLogRewardMoney", |d| i64::from(d.reward_money))?;
    // The selection's extra rewards (`0x5e49b0`, `0x5e4b70`, `0x5df3a0`, `0x5df400`).
    install_detail_count(lua, "GetQuestLogRewardXP", |d| i64::from(d.extras.xp))?;
    install_detail_count(lua, "GetQuestLogRewardHonor", |d| i64::from(d.extras.honor))?;
    install_detail_count(lua, "GetQuestLogRewardTalents", |d| {
        i64::from(d.extras.talents)
    })?;
    install_detail_count(lua, "GetQuestLogRewardArenaPoints", |d| {
        i64::from(d.extras.arena_points)
    })?;
    // `GetQuestLogRewardTitle` (`0x5e4c10`): the title's text, nil for none.
    lua.globals().set(
        "GetQuestLogRewardTitle",
        lua.create_function(|lua, ()| {
            let title = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                model
                    .selected_quest_detail()
                    .and_then(|d| d.extras.title.clone())
            };
            match title {
                Some(t) => Ok(Value::String(lua.create_string(&t)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    // `ProcessQuestLogRewardFactions` (`0x5df8a0`) refills the reward-faction list from the
    // selection; `GetNumQuestLogRewardFactions` (`0x5df910`) and `GetQuestLogRewardFactionInfo`
    // (`0x5df940`) read it, whichever panel filled it last. Out of range answers `0, 0`.
    lua.globals().set(
        "ProcessQuestLogRewardFactions",
        lua.create_function(|lua, ()| {
            let mut model = crate::script::model_mut_of(lua);
            let factions = model
                .selected_quest_detail()
                .map(|d| d.extras.factions.clone())
                .unwrap_or_default();
            model.quest_reward_factions = factions;
            Ok(())
        })?,
    )?;
    lua.globals().set(
        "GetNumQuestLogRewardFactions",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(model.quest_reward_factions.len() as i64)
        })?,
    )?;
    lua.globals().set(
        "GetQuestLogRewardFactionInfo",
        lua.create_function(|lua, i: Value| {
            // The double less one, cast inline (`0x5df977`): 0.5 is the first row.
            let n = number_value(lua, i, "Usage: GetQuestLogRewardFactionInfo(index)")?;
            let row = chop(n - 1.0);
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let (id, amount) = usize::try_from(row)
                .ok()
                .and_then(|n| model.quest_reward_factions.get(n).copied())
                .unwrap_or((0, 0));
            Ok((i64::from(id), i64::from(amount)))
        })?,
    )?;
    install_detail_count(lua, "GetQuestLogRequiredMoney", |d| {
        i64::from(d.required_money)
    })?;

    // `name, texture, numItems, quality, isUsable`, the giver panels' shape, as one stock routine
    // lays out both (`QuestFrameItems_Update`, `QuestFrame.lua:311`): five values, `isUsable` 1 or
    // nil. No selected quest, an index past the list or a template in flight answers
    // `nil, nil, 1, 0, nil`; a non-number index raises the reward getter's Usage line from both.
    fn install_detail_item(
        lua: &Lua,
        name: &str,
        pick: fn(&super::quest_log::QuestLogDetail) -> &Vec<QuestItemView>,
    ) -> mlua::Result<()> {
        lua.globals().set(
            name,
            lua.create_function(move |lua, index: Value| {
                let i = lua
                    .coerce_number(index)?
                    .ok_or_else(|| mlua::Error::runtime("Usage: GetQuestLogRewardInfo(index)"))?;
                let row = i.trunc() as i64 - 1;
                let item = {
                    let model = lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data");
                    model
                        .selected_quest_detail()
                        .and_then(|d| {
                            usize::try_from(row)
                                .ok()
                                .and_then(|n| pick(&d).get(n))
                                .cloned()
                        })
                        .map(|it| {
                            let verdict = crate::script::item_stats::quest_item_quality_usable(
                                &model, it.item_id, it.quality, it.usable,
                            );
                            (it, verdict)
                        })
                };
                let Some(((it, (quality, usable)), name)) =
                    item.and_then(|it| it.0.name.clone().map(|n| (it, n)))
                else {
                    return Ok(MultiValue::from_vec(vec![
                        Value::Nil,
                        Value::Nil,
                        Value::Integer(1),
                        Value::Integer(0),
                        Value::Nil,
                    ]));
                };
                let texture = match &it.texture {
                    Some(t) => Value::String(lua.create_string(t)?),
                    None => Value::Nil,
                };
                Ok(MultiValue::from_vec(vec![
                    Value::String(lua.create_string(&name)?),
                    texture,
                    Value::Integer(i64::from(it.count)),
                    Value::Integer(quality),
                    crate::script::binding_abi::flag(usable),
                ]))
            })?,
        )
    }
    install_detail_item(lua, "GetQuestLogChoiceInfo", |d| &d.choices)?;
    install_detail_item(lua, "GetQuestLogRewardInfo", |d| &d.rewards)?;

    // The item's escaped link, for the reward rows' ctrl and shift clicks (`QuestLogFrame.lua:545`,
    // `:549`), keyed by `this.type`, "choice" or "reward" (set by `QuestFrameItems_Update`). An
    // unknown type, an index out of range or a template not yet arrived answers nil.
    g.set(
        "GetQuestLogItemLink",
        lua.create_function(|lua, (kind, index): (Value, NumArg)| {
            // `is-string` and `is-number`, else the usage error (a number passes as the type);
            // the index `_ftol2` (`0x5df29b`), its 32 bits as they are.
            const USAGE: &str = r#"Usage: GetQuestLogItemLink("type", index)"#;
            let kind = super::binding_abi::optional_string(lua, &kind)
                .ok_or_else(|| mlua::Error::runtime(USAGE))?;
            let index = super::binding_abi::ftol_arg(lua, index, USAGE)? as u32 as usize;
            let link = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                model.selected_quest_detail().and_then(|d| {
                    let v = match kind.as_str() {
                        "choice" => &d.choices,
                        "reward" => &d.rewards,
                        _ => return None,
                    };
                    index
                        .checked_sub(1)
                        .and_then(|n| v.get(n))
                        .and_then(|it| it.link.clone())
                })
            };
            match link {
                Some(l) => Ok(Value::String(lua.create_string(&l)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    // 1 or nil, whether the selected slot has failed; the stock title then appends " - (Failed)"
    // (`QuestLogFrame.lua:354`).
    g.set(
        "IsCurrentQuestFailed",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let sel = model.quest_log_selection as usize;
            Ok(flag(
                sel.checked_sub(1)
                    .and_then(|n| entry_at(lua, &model, n))
                    .is_some_and(|e| e.complete < 0),
            ))
        })?,
    )?;

    // Header folds (`0x5e5100`, `0x5e5150`): a header's row flips its group's bit, and any other
    // index, 0 from the collapse-all button among them, folds or opens every header.
    g.set(
        "CollapseQuestHeader",
        lua.create_function(|lua, i: Value| {
            let i = ftol_arg(lua, i, "Usage: CollapseQuestHeader(index)")?;
            collapse_header(
                &mut crate::script::model_mut_of(lua),
                i64::from(i) - 1,
                true,
            );
            Ok(())
        })?,
    )?;
    g.set(
        "ExpandQuestHeader",
        lua.create_function(|lua, i: Value| {
            let i = ftol_arg(lua, i, "Usage: ExpandQuestHeader(index)")?;
            collapse_header(
                &mut crate::script::model_mut_of(lua),
                i64::from(i) - 1,
                false,
            );
            Ok(())
        })?,
    )?;

    // ── The abandon two-step (mark → confirm) ────────────────────────────────────────────────────
    // Marks the selected quest (`QuestLogFrame.xml:464`). The reference's copies the selection,
    // which there is a quest id; ours is a row index, so the id is resolved here, at the click,
    // before the rows can move.
    g.set(
        "SetAbandonQuest",
        lua.create_function(|lua, ()| {
            let mut model = crate::script::model_mut_of(lua);
            let sel = model.quest_log_selection as usize;
            model.quest_log_abandon_mark = sel
                .checked_sub(1)
                .and_then(|n| model.quest_log.get(n))
                .filter(|e| !e.is_header)
                .map_or(0, |e| e.quest_id);
            Ok(())
        })?,
    )?;
    // The marked quest's title, nil for none (`0x5df0e0`); the reference reads the quest cache by
    // id, the source of the rows' titles too.
    g.set(
        "GetAbandonQuestName",
        lua.create_function(|lua, ()| {
            let title = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let mark = model.quest_log_abandon_mark;
                (mark != 0)
                    .then(|| quest_entry(lua, &model, mark))
                    .flatten()
                    .map(|e| e.title)
            };
            Ok(match title {
                Some(t) => Value::String(lua.create_string(&t)?),
                None => Value::Nil,
            })
        })?,
    )?;
    // The marked quest's items an abandon destroys (`0x5e3d60`), nothing for none; the popup then
    // shows `ABANDON_QUEST_WITH_ITEMS` (`QuestLogFrame.xml:147`, `WatchFrame.lua:998`).
    g.set(
        "GetAbandonQuestItems",
        lua.create_function(|lua, ()| {
            let items = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let mark = model.quest_log_abandon_mark;
                (mark != 0)
                    .then(|| quest_entry(lua, &model, mark))
                    .flatten()
                    .and_then(|e| e.abandon_items)
            };
            Ok(match items {
                Some(t) => MultiValue::from_vec(vec![Value::String(lua.create_string(&t)?)]),
                None => MultiValue::new(),
            })
        })?,
    )?;
    // The popup's Yes (`0x5e4060` -> `0x5e0cc0`): the rows, folded ones included, are searched for
    // the marked id (`0x5e0cf6`), and a hit sends its slot inside the call (`0x5e0d19`). The mark
    // stays either way: only `SetAbandonQuest` (`0x5df0d5`) and the log's init (`0x5e71b8`) write it.
    g.set(
        "AbandonQuest",
        lua.create_function(|lua, ()| {
            let hit = {
                let model = crate::script::model_mut_of(lua);
                let mark = model.quest_log_abandon_mark;
                (mark != 0)
                    .then(|| quest_row_of(&model, mark).map(|row| (mark, row.slot)))
                    .flatten()
            };
            if let Some((quest, slot)) = hit {
                let request = QuestRequest::Abandon { quest, slot };
                super::calls::make(lua, super::ScriptCall::Quest(request));
            }
            Ok(())
        })?,
    )?;

    // ── Timed quests ─────────────────────────────────────────────────────────────

    // One return per live timer, in log order, re-read every OnUpdate: `QuestTimerFrame_Update`
    // takes them as varargs and hides on none (`QuestTimerFrame.lua:11`, `:26`, `:37`). A timer
    // run out marks its quest expired unless it is complete, inside the call (`0x5e634a` -> `0x5e57e0`): it reads failed at once, the questgivers are asked again, its line shows (`0x5e6385`), and `QUEST_LOG_UPDATE` follows (`0x5e63b0`).
    g.set(
        "GetQuestTimers",
        lua.create_function(|lua, ()| {
            let (left, due) = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let now = server_now();
                let mut left = Vec::new();
                let mut due = Vec::new();
                for e in entries(lua, &model) {
                    match seconds_left(&e, now) {
                        Some(s) if s >= 0 => left.push(Value::Integer(s)),
                        Some(_) if e.complete != 1 => due.push(e.quest_id),
                        _ => {}
                    }
                }
                (left, due)
            };
            if !due.is_empty() {
                let mut model = crate::script::model_mut_of(lua);
                for id in due {
                    fail_seeded(id);
                    if let Some(Some(Some(title))) = super::live::write_live(|l| l.expire_quest(id))
                    {
                        drop(model);
                        crate::script::ui_errors::show_now_s(lua, "ERR_QUEST_FAILED_S", title);
                        model = crate::script::model_mut_of(lua);
                    }
                }
                super::live::unique_signal(&mut model, "QUEST_LOG_UPDATE");
            }
            Ok(MultiValue::from_vec(left))
        })?,
    )?;

    // A timer's 1-based row, headers counted, for the timer buttons' click and tooltip
    // (`QuestTimerFrame.lua:43`, `QuestTimerFrame.xml:20`).
    g.set(
        "GetQuestIndexForTimer",
        lua.create_function(|lua, t: NumArg| {
            // `is-number` or the usage error, `_ftol2` (`0x5e4fe8`) less 1, 32 bits.
            let t = super::binding_abi::ftol_arg(lua, t, "Usage: GetQuestIndexForTimer(index)")?
                as u32 as usize;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let now = server_now();
            let index = t.checked_sub(1).and_then(|n| {
                entries(lua, &model)
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| live_seconds_left(e, now).is_some())
                    .nth(n)
                    .map(|(i, _)| i as i64 + 1)
            });
            Ok(match index {
                Some(i) => Value::Integer(i),
                None => Value::Nil,
            })
        })?,
    )?;

    // The selection's seconds left, nil without a timer, which hides the stock "Time Remaining:"
    // row (`QuestLogFrame.lua:364`).
    g.set(
        "GetQuestLogTimeLeft",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let left = (model.quest_log_selection as usize)
                .checked_sub(1)
                .and_then(|n| entry_at(lua, &model, n))
                .and_then(|e| seconds_left(&e, server_now()));
            Ok(match left {
                // Clamped where the lists drop the row, as in the reference.
                Some(s) => Value::Integer(s.max(0)),
                None => Value::Nil,
            })
        })?,
    )?;

    // ── Reward spell and party ───────────────────────────────────────────────────────────────────
    // `texture, name, isTradeskillSpell`, three nils without a reward spell.
    g.set(
        "GetQuestLogRewardSpell",
        lua.create_function(|lua, ()| {
            let spell = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                model
                    .selected_quest_detail()
                    .and_then(|d| d.reward_spell.clone())
            };
            super::quest::reward_spell_returns(lua, spell)
        })?,
    )?;
    // `GetQuestLogSpellLink` (`0x5e4840`): the selection's reward spell.
    g.set(
        "GetQuestLogSpellLink",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let spell = model.selected_quest_detail().and_then(|d| d.reward_spell);
            super::quest::reward_spell_link(lua, spell.as_ref())
        })?,
    )?;
    // `GetQuestResetTime` (`0x5e6de0`): whole seconds to the daily reset the last
    // `SMSG_QUERY_TIME_RESPONSE` placed; 0 before the first.
    g.set(
        "GetQuestResetTime",
        lua.create_function(|lua, ()| {
            // A due re-ask runs the rebuild inside the call first (`0x5e6dfa`, `0x5e6e00`).
            if let Some(Some(plan)) = super::write_live(|l| l.rebuild_quest_log_if_reask_due()) {
                let tail = apply_plan(&mut crate::script::model_mut_of(lua), plan);
                send_rebuild_tail(tail);
            }
            let reset = super::read_live(|l| l.quest_reset_unix()).flatten();
            Ok(reset
                .zip(server_now())
                .map_or(0, |(reset, now)| reset as i64 - now.floor() as i64))
        })?,
    )?;
    // `IsUnitOnQuest(index, "unit")` (`0x5e4070`): a quest row, not a header, and a unit that is
    // the player or a party slot (`0x52c680`, which skips the raid) held as a player, whose 25
    // quest-log slots hold the quest; 1 or nil.
    g.set(
        "IsUnitOnQuest",
        lua.create_function(|lua, (index, unit): (Value, Value)| {
            const USAGE: &str = "Usage: IsUnitOnQuest(index, \"unit\")";
            let index = ftol_arg(lua, index, USAGE)?;
            let token = super::binding_abi::string_arg(lua, unit, USAGE)?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let quest_id = (index as usize)
                .checked_sub(1)
                .and_then(|i| model.quest_log.get(i))
                .filter(|e| !e.is_header)
                .map_or(0, |e| e.quest_id);
            if quest_id == 0 {
                return Ok(Value::Nil);
            }
            let Some(guid) = model.token_guid(&token).filter(|&g| g != 0) else {
                return Ok(Value::Nil);
            };
            let tokens = model.tokens();
            if guid != tokens.player() && !tokens.in_party(guid) {
                return Ok(Value::Nil);
            }
            let on = model.unit(&token).is_some_and(|u| {
                u.has_object && u.is_player && u.guid == guid && u.quest_ids.contains(&quest_id)
            });
            Ok(flag(on))
        })?,
    )?;
    // ── The party share ──────────────────────────────────────────────────────
    /// The row the share verbs read: the 1-based `index` given, else the selection (`0x5df520`,
    /// `0x5e4ed0`); the tracker passes its own quest's row (`WatchFrame.lua:1010`, `:1089`).
    fn share_row(lua: &Lua, model: &Model, index: Option<Value>) -> Option<QuestLogEntryView> {
        let index = super::binding_abi::coerced_number(lua, index) as i64;
        let row = if index != 0 {
            index
        } else {
            i64::from(model.quest_log_selection)
        };
        usize::try_from(row)
            .ok()
            .and_then(|r| r.checked_sub(1))
            .and_then(|n| entry_at(lua, model, n))
            .filter(|e| !e.is_header)
    }

    // The share button enables on `GetQuestLogPushable() and GetNumPartyMembers() > 0`
    // (`QuestLogFrame.lua:301`) and clicks `QuestLogPushQuest()` (`QuestLogFrame.xml:512`).
    // `GetQuestLogPushable` answers 1, or no value at all.
    g.set(
        "GetQuestLogPushable",
        lua.create_function(|lua, index: Option<Value>| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(
                match share_row(lua, &model, index).is_some_and(|e| e.pushable) {
                    true => MultiValue::from_vec(vec![Value::Integer(1)]),
                    false => MultiValue::new(),
                },
            )
        })?,
    )?;
    g.set(
        "QuestLogPushQuest",
        lua.create_function(|lua, index: Option<Value>| {
            let id = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                // The verb checks the group and the sharable bit itself, as a macro can call it
                // solo; a party member or a raid passes. The id is resolved now.
                let cells = model.group_cells();
                if cells.party_count == 0 && cells.raid_count == 0 {
                    return Ok(());
                }
                share_row(lua, &model, index)
                    .filter(|e| e.pushable)
                    .map(|e| e.quest_id)
            };
            // The share goes out inside the call (`0x5e4f97` -> `0x6d4f00`).
            if let Some(quest) = id {
                let request = QuestRequest::Push { quest };
                super::calls::make(lua, super::ScriptCall::Quest(request));
            }
            Ok(())
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{QuestLogDetail, QuestLogEntryView, QuestLogObjectiveView, QuestLogState};
    use crate::script::{QuestItemView, UiScript};

    /// The server clock at `now`, with the daily reset at `reset`.
    fn clock_at(now: f64, reset: Option<f64>) -> crate::script::live::TestView {
        crate::script::live::TestView {
            server_unix: Some(now),
            quest_reset: reset,
            ..Default::default()
        }
    }

    fn two_quests() -> QuestLogState {
        QuestLogState {
            daily_completed: 0,
            entries: vec![
                QuestLogEntryView {
                    quest_id: 783,
                    title: "A Threat Within".into(),
                    level: 1,
                    complete: 0,
                    objectives: vec![QuestLogObjectiveView {
                        text: "Kobold Vermin slain: 3/10".into(),
                        kind: "monster".into(),
                        finished: false,
                        intermediate: false,
                        cur: 3,
                        req: 10,
                    }],
                    detail: Some(QuestLogDetail {
                        description: "Speak with Marshal McBride.".into(),
                        objectives_text: "Report to Marshal McBride.".into(),
                        required_money: 0,
                        reward_money: 40,
                        choices: vec![],
                        rewards: vec![QuestItemView {
                            item_id: 2024,
                            name: Some("Militia Hammer".into()),
                            texture: None,
                            count: 1,
                            quality: 1,
                            usable: true,
                            link: Some("|cffffffff|Hitem:2024:0:0:0|h[Militia Hammer]|h|r".into()),
                        }],
                        reward_spell: None,
                        extras: Default::default(),
                    }),
                    ..Default::default()
                },
                QuestLogEntryView {
                    quest_id: 7,
                    title: "Kobold Camp Cleanup".into(),
                    level: 3,
                    complete: 1,
                    objectives: vec![QuestLogObjectiveView {
                        text: "Kobold Worker slain: 10/10".into(),
                        kind: "monster".into(),
                        finished: true,
                        intermediate: false,
                        cur: 10,
                        req: 10,
                    }],
                    detail: Some(QuestLogDetail {
                        description: "The kobolds have overrun the camp.".into(),
                        objectives_text: "Kill 10 Kobold Vermin.".into(),
                        required_money: 0,
                        reward_money: 250,
                        choices: vec![],
                        rewards: vec![],
                        reward_spell: None,
                        extras: Default::default(),
                    }),
                    ..Default::default()
                },
            ],
        }
    }

    /// The can-use test clears `isUsable` (`0x5e45eb`); inventory type 0 answers quality -1
    /// (`0x5e45b4`).
    #[test]
    fn a_log_reward_the_player_cannot_use_answers_unusable() {
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(two_quests());
        s.run("SelectQuestLogEntry(1)").unwrap();
        s.set_player_req_state(crate::script::PlayerReqState {
            level: 10,
            class_id: 1,
            race_id: 1,
            ..Default::default()
        });
        let hammer = crate::script::ItemTemplateView {
            quality: 1,
            inventory_type: 13,
            allowable_class: -1,
            allowable_race: -1,
            ..Default::default()
        };
        s.set_item_template(2024, hammer.clone());
        let row = "local _, _, _, q, u = GetQuestLogRewardInfo(1) return q, u == 1";
        assert_eq!(s.eval::<(i64, bool)>(row).unwrap(), (1, true));
        s.set_item_template(
            2024,
            crate::script::ItemTemplateView {
                required_level: 20,
                inventory_type: 0,
                ..hammer
            },
        );
        assert_eq!(s.eval::<(i64, bool)>(row).unwrap(), (-1, false));
    }

    #[test]
    fn entries_and_title_tuple() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(
            s.eval::<(i64, i64)>("return GetNumQuestLogEntries()")
                .unwrap(),
            (0, 0)
        );
        assert!(s.eval::<bool>("return GetQuestLogTitle(1) == nil").unwrap());

        s.seed_quest_log(two_quests());
        assert_eq!(
            s.eval::<(i64, i64)>("return GetNumQuestLogEntries()")
                .unwrap(),
            (2, 2)
        );
        assert!(s
            .eval::<bool>(
                "local t, l, tag, g, h, c, done, daily, id = GetQuestLogTitle(1)\n\
                 return t == 'A Threat Within' and l == 1 and tag == nil and g == 0\n\
                    and h == nil and c == nil and done == nil and daily == nil and id == 783"
            )
            .unwrap());
        assert!(s
            .eval::<bool>(
                "local t, _, _, _, _, _, done, _, id = GetQuestLogTitle(2)\n\
                 return t == 'Kobold Camp Cleanup' and done == 1 and id == 7"
            )
            .unwrap());
    }

    /// The shape of `0x5e5cc0`: nine values, the numbers 0 out of range.
    #[test]
    fn out_of_range_is_nine_values_with_zero_numbers_and_a_bad_arg_raises() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.arity("GetQuestLogTitle(1)").unwrap(), 9);
        assert!(s
            .eval::<bool>(
                "local t, l, _, g, _, _, _, _, id = GetQuestLogTitle(1)\n\
                 return t == nil and l == 0 and g == 0 and id == 0"
            )
            .unwrap());
        assert!(s
            .eval::<bool>("local t, l = GetQuestLogTitle(1) return t == nil and l == 0")
            .unwrap());

        s.seed_quest_log(two_quests());
        for i in ["0", "-1", "99"] {
            assert!(
                s.eval::<bool>(&format!(
                    "local t, l = GetQuestLogTitle({i}) return t == nil and l == 0"
                ))
                .unwrap(),
                "index {i} is out of range, not an error"
            );
        }
        // `_ftol` truncates toward zero: 1.9 is entry 1.
        assert!(s
            .eval::<bool>("return GetQuestLogTitle(1.9) == 'A Threat Within'")
            .unwrap());

        for bad in ["", "nil", "{}", "print"] {
            let e = format!(
                "{:?}",
                s.eval::<mlua::Value>(&format!("return GetQuestLogTitle({bad})"))
                    .unwrap_err()
            );
            assert!(
                e.contains("Usage: GetQuestLogTitle(index)"),
                "arg `{bad}` must raise Usage:, got {e}"
            );
        }
    }

    #[test]
    fn is_header_and_is_collapsed_are_one_or_nil_never_booleans() {
        let mut s = UiScript::new().unwrap();
        let mut state = two_quests();
        state.entries.insert(
            0,
            QuestLogEntryView {
                title: "Elwynn Forest".into(),
                is_header: true,
                collapsed: true,
                ..Default::default()
            },
        );
        state.entries.insert(
            1,
            QuestLogEntryView {
                title: "Westfall".into(),
                is_header: true,
                collapsed: false,
                ..Default::default()
            },
        );
        s.seed_quest_log(state);

        assert!(s
            .eval::<bool>(
                "local _, l, _, _, h, c = GetQuestLogTitle(1) return h == 1 and c == 1 and l == 0"
            )
            .unwrap());
        assert!(s
            .eval::<bool>("local _, _, _, _, h, c = GetQuestLogTitle(2) return h == 1 and c == nil")
            .unwrap());
        assert!(s
            .eval::<bool>(
                "local _, _, _, _, h, c = GetQuestLogTitle(3)\n\
                 return h == nil and c == nil and type(h) ~= 'boolean'"
            )
            .unwrap());
    }

    #[test]
    fn tag_is_the_bare_word_and_nil_when_absent() {
        let mut s = UiScript::new().unwrap();
        let mut state = two_quests();
        state.entries[1].tag = Some("Elite".into());
        s.seed_quest_log(state);
        assert!(s
            .eval::<bool>("local _, _, tag = GetQuestLogTitle(1) return tag == nil")
            .unwrap());
        assert!(s
            .eval::<bool>("local _, _, tag = GetQuestLogTitle(2) return tag == 'Elite'")
            .unwrap());
    }

    #[test]
    fn selection_is_synchronous() {
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(two_quests());
        assert_eq!(s.eval::<i64>("return GetQuestLogSelection()").unwrap(), 0);
        assert_eq!(
            s.eval::<i64>("SelectQuestLogEntry(2); return GetQuestLogSelection()")
                .unwrap(),
            2
        );
        assert_eq!(s.quest_log_selection(), 2);
    }

    #[test]
    fn a_log_walk_answers_per_entry_without_a_push_between() {
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(two_quests());
        let walk: String = s
            .eval(
                "local out = ''\n\
                 for i = 1, GetNumQuestLogEntries() do\n\
                   SelectQuestLogEntry(i)\n\
                   local desc, obj = GetQuestLogQuestText()\n\
                   out = out .. i .. '=' .. desc .. '|'\n\
                 end\n\
                 return out",
            )
            .unwrap();
        assert_eq!(
            walk, "1=Speak with Marshal McBride.|2=The kobolds have overrun the camp.|",
            "each entry must answer with its OWN detail inside a single frame"
        );
    }

    #[test]
    fn the_detail_counts_follow_the_selection_too() {
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(two_quests());
        assert_eq!(
            s.eval::<i64>("SelectQuestLogEntry(1); return GetQuestLogRewardMoney()")
                .unwrap(),
            40
        );
        assert_eq!(
            s.eval::<i64>("SelectQuestLogEntry(2); return GetQuestLogRewardMoney()")
                .unwrap(),
            250
        );
        assert_eq!(
            s.eval::<i64>("SelectQuestLogEntry(2); return GetNumQuestLogRewards()")
                .unwrap(),
            0
        );
    }

    #[test]
    fn a_header_selection_has_no_detail() {
        let mut s = UiScript::new().unwrap();
        let mut state = two_quests();
        state.entries.insert(
            0,
            QuestLogEntryView {
                title: "Elwynn Forest".into(),
                is_header: true,
                ..Default::default()
            },
        );
        s.seed_quest_log(state);
        assert!(s
            .eval::<bool>(
                "SelectQuestLogEntry(1); local d = GetQuestLogQuestText(); return d == ''"
            )
            .unwrap());
    }

    /// The faction counts once with or without its line; the player line takes the rest (`0x5e1300`).
    #[test]
    fn the_templates_faction_counts_one_line_with_or_without_its_own() {
        let line = |kind: &str| QuestLogObjectiveView {
            text: kind.into(),
            kind: kind.into(),
            ..Default::default()
        };
        let row = |objectives, rep_objective| QuestLogState {
            daily_completed: 0,
            entries: vec![QuestLogEntryView {
                quest_id: 1,
                objectives,
                rep_objective,
                ..Default::default()
            }],
        };
        let mut s = UiScript::new().unwrap();
        let read = |s: &mut UiScript, i: i32| {
            s.eval::<Option<String>>(&format!(
                "return (select(2, GetQuestLogLeaderBoard({i}, 1)))"
            ))
            .unwrap()
        };

        s.seed_quest_log(row(vec![line("reputation")], true));
        assert_eq!(
            s.eval::<i64>("return GetNumQuestLeaderBoards(1)").unwrap(),
            1
        );
        assert_eq!(read(&mut s, 1).as_deref(), Some("reputation"));

        s.seed_quest_log(row(vec![line("monster")], true));
        assert_eq!(
            s.eval::<i64>("return GetNumQuestLeaderBoards(1)").unwrap(),
            2
        );
        assert_eq!(read(&mut s, 2), None);

        s.seed_quest_log(row(vec![line("player")], true));
        assert_eq!(
            s.eval::<i64>("return GetNumQuestLeaderBoards(1)").unwrap(),
            2
        );
        assert_eq!(read(&mut s, 2).as_deref(), Some("player"));
    }

    #[test]
    fn detail_getters_read() {
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(two_quests());
        s.run("SelectQuestLogEntry(1)").unwrap();
        assert!(s
            .eval::<bool>(
                "local d, o = GetQuestLogQuestText()\n\
                 return d == 'Speak with Marshal McBride.' and o == 'Report to Marshal McBride.'"
            )
            .unwrap());
        assert_eq!(
            s.eval::<i64>("return GetNumQuestLeaderBoards()").unwrap(),
            1
        );
        assert_eq!(
            s.eval::<i64>("return GetNumQuestLeaderBoards(1)").unwrap(),
            1
        );
        assert_eq!(
            s.eval::<i64>("return GetNumQuestLeaderBoards(2)").unwrap(),
            1
        );
        assert!(s
            .eval::<bool>(
                "local t, k, f = GetQuestLogLeaderBoard(1, 2)\n\
                 return t == 'Kobold Worker slain: 10/10' and k == 'monster' and f == 1"
            )
            .unwrap());
        assert!(s
            .eval::<bool>(
                "local t, k, f = GetQuestLogLeaderBoard(1)\n\
                 return t == 'Kobold Vermin slain: 3/10' and k == 'monster' and f == nil"
            )
            .unwrap());
        assert_eq!(
            s.eval::<i64>("return GetQuestLogRewardMoney()").unwrap(),
            40
        );
        assert_eq!(s.eval::<i64>("return GetNumQuestLogRewards()").unwrap(), 1);
        // Five values, `isUsable` 1 or nil.
        assert_eq!(s.arity("GetQuestLogRewardInfo(1)").unwrap(), 5);
        assert!(s
            .eval::<bool>(
                "local n, _, c, q, u = GetQuestLogRewardInfo(1)\n\
                 return n == 'Militia Hammer' and c == 1 and q == 1 and u == 1"
            )
            .unwrap());
        // No row answers the miss, `nil, nil, 1, 0, nil`, from either getter.
        for call in [
            "GetQuestLogChoiceInfo(1)",
            "GetQuestLogRewardInfo(2)",
            "GetQuestLogRewardInfo(0)",
        ] {
            assert_eq!(s.arity(call).unwrap(), 5, "{call}");
            assert!(
                s.eval::<bool>(&format!(
                    "local n, t, c, q, u = {call}\n\
                     return n == nil and t == nil and c == 1 and q == 0 and u == nil"
                ))
                .unwrap(),
                "{call}"
            );
        }
        // A non-number index raises the reward getter's line from both.
        for call in ["GetQuestLogRewardInfo()", "GetQuestLogChoiceInfo({})"] {
            let e = s.run(call).expect_err(call).to_string();
            assert!(
                e.contains("Usage: GetQuestLogRewardInfo(index)"),
                "{call}: {e}"
            );
        }

        assert_eq!(
            s.eval::<String>("return GetQuestLogItemLink(\"reward\", 1)")
                .unwrap(),
            "|cffffffff|Hitem:2024:0:0:0|h[Militia Hammer]|h|r"
        );
        assert!(s
            .eval::<bool>("return GetQuestLogItemLink(\"choice\", 1) == nil")
            .unwrap());
        assert!(s
            .eval::<bool>("return GetQuestLogItemLink(\"reward\", 9) == nil")
            .unwrap());
        assert!(s
            .eval::<bool>("return GetQuestLogItemLink(\"bogus\", 1) == nil")
            .unwrap());
    }

    #[test]
    fn abandon_two_step_pins_the_click_time_target() {
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(two_quests());
        s.run("SelectQuestLogEntry(2); SetAbandonQuest()").unwrap();
        assert_eq!(
            s.eval::<String>("return GetAbandonQuestName()").unwrap(),
            "Kobold Camp Cleanup"
        );
        // The mark is the quest id, not the selection: entry 2 is quest 7.
        s.run("SelectQuestLogEntry(1); AbandonQuest()").unwrap();
        assert_eq!(s.take_quest_log_abandons(), vec![7]);
        assert!(s.take_quest_log_abandons().is_empty(), "drained");
        // 12340 keeps the mark (`0x5e0cc0` reads it, only `0x5df0d5` and `0x5e71b8` write it).
        s.run("AbandonQuest()").unwrap();
        assert_eq!(s.take_quest_log_abandons(), vec![7]);
    }

    #[test]
    fn failed_state_reads() {
        let mut s = UiScript::new().unwrap();
        let mut state = two_quests();
        state.entries[0].complete = -1;
        s.seed_quest_log(state);
        s.run("SelectQuestLogEntry(1)").unwrap();
        assert!(s.eval::<bool>("return IsCurrentQuestFailed()").unwrap());
        assert!(s
            .eval::<bool>("local _, _, _, _, _, _, done = GetQuestLogTitle(1)\nreturn done == -1")
            .unwrap());
        s.run("SelectQuestLogEntry(2)").unwrap();
        assert!(!s.eval::<bool>("return IsCurrentQuestFailed()").unwrap());
    }

    #[test]
    fn watch_set_is_id_keyed_and_survives_a_log_shuffle() {
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(two_quests());
        s.run("AddQuestWatch(2)").unwrap(); // quest 7
        assert_eq!(s.eval::<i64>("return GetNumQuestWatches()").unwrap(), 1);
        assert!(s.eval::<bool>("return IsQuestWatched(2)").unwrap());
        assert!(!s.eval::<bool>("return IsQuestWatched(1)").unwrap());
        assert_eq!(s.eval::<i64>("return GetQuestIndexForWatch(1)").unwrap(), 2);
        assert_eq!(s.quest_log_watched(), vec![7]);

        // Quest 783 leaves and quest 7 moves to row 1, keeping its watch.
        let mut shuffled = two_quests();
        shuffled.entries.remove(0);
        s.seed_quest_log(shuffled);
        assert_eq!(s.eval::<i64>("return GetNumQuestWatches()").unwrap(), 1);
        assert!(s.eval::<bool>("return IsQuestWatched(1)").unwrap());
        assert_eq!(s.eval::<i64>("return GetQuestIndexForWatch(1)").unwrap(), 1);

        s.run("RemoveQuestWatch(1)").unwrap();
        assert_eq!(s.eval::<i64>("return GetNumQuestWatches()").unwrap(), 0);
        s.run("AddQuestWatch(1)").unwrap();
        s.seed_quest_log(QuestLogState::default());
        assert_eq!(s.eval::<i64>("return GetNumQuestWatches()").unwrap(), 0);
    }

    /// The prune counts folded quests; a collapse never prunes.
    #[test]
    fn a_collapsed_header_keeps_its_quests_watched() {
        let header = |collapsed| QuestLogEntryView {
            title: "Elwynn Forest".into(),
            is_header: true,
            collapsed,
            ..Default::default()
        };
        let expanded = || {
            let mut state = two_quests();
            state.entries.insert(0, header(false));
            state
        };
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(expanded());
        s.run("AddQuestWatch(3)").unwrap(); // quest 7
        assert_eq!(s.quest_log_watched(), vec![7]);

        // Collapsed: only the header is shown, its quests still rows.
        let mut folded = expanded();
        folded.entries[0].collapsed = true;
        for e in &mut folded.entries[1..] {
            e.hidden = true;
        }
        s.seed_quest_log(folded);
        assert_eq!(
            s.eval::<(i64, i64)>("return GetNumQuestLogEntries()")
                .unwrap(),
            (1, 2)
        );
        assert_eq!(
            s.eval::<i64>("return GetNumQuestWatches()").unwrap(),
            1,
            "a collapse must not prune the watch of a quest still in the log"
        );
        s.seed_quest_log(expanded());
        assert_eq!(s.eval::<i64>("return GetNumQuestWatches()").unwrap(), 1);
        assert_eq!(s.eval::<i64>("return GetQuestIndexForWatch(1)").unwrap(), 3);

        // Quest 7 leaves the log, neither visible nor folded.
        let mut gone = expanded();
        gone.entries.retain(|e| e.quest_id != 7);
        s.seed_quest_log(gone);
        assert_eq!(s.eval::<i64>("return GetNumQuestWatches()").unwrap(), 0);
    }

    /// Every value carries the reference's `-1`: 500 seconds to the deadline reads 499.
    #[test]
    fn timers_count_down_against_the_pushed_server_clock() {
        let mut s = UiScript::new().unwrap();
        let mut state = two_quests();
        state.entries[1].timer = 1_000_900;
        s.seed_quest_log(state);

        // No server clock yet.
        assert_eq!(s.arity("GetQuestTimers()").unwrap(), 0);
        assert!(s
            .eval::<bool>("return GetQuestLogTimeLeft() == nil")
            .unwrap());

        let mut clock_v = clock_at(1_000_400.0, None);
        crate::script::live::lending(&mut clock_v, || {
            assert_eq!(s.arity("GetQuestTimers()").unwrap(), 1);
            assert_eq!(s.eval::<i64>("return (GetQuestTimers())").unwrap(), 499);
            assert_eq!(s.eval::<i64>("return GetQuestIndexForTimer(1)").unwrap(), 2);
            assert!(s
                .eval::<bool>("return GetQuestIndexForTimer(2) == nil")
                .unwrap());

            s.run("SelectQuestLogEntry(1)").unwrap();
            assert!(s
                .eval::<bool>("return GetQuestLogTimeLeft() == nil")
                .unwrap());
            s.run("SelectQuestLogEntry(2)").unwrap();
            assert_eq!(s.eval::<i64>("return GetQuestLogTimeLeft()").unwrap(), 499);

            // Only the clock moves, and the number falls.
            let mut clock_v = clock_at(1_000_880.0, None);
            crate::script::live::lending(&mut clock_v, || {
                assert_eq!(s.eval::<i64>("return GetQuestLogTimeLeft()").unwrap(), 19);

                // The last second reads 0.
                let mut clock_v = clock_at(1_000_899.0, None);
                crate::script::live::lending(&mut clock_v, || {
                    assert_eq!(s.eval::<i64>("return GetQuestLogTimeLeft()").unwrap(), 0);

                    // Past the deadline the lists drop the row and `GetQuestLogTimeLeft` clamps to 0.
                    let mut clock_v = clock_at(1_000_910.0, None);
                    crate::script::live::lending(&mut clock_v, || {
                        assert_eq!(s.eval::<i64>("return GetQuestLogTimeLeft()").unwrap(), 0);
                        assert_eq!(s.arity("GetQuestTimers()").unwrap(), 0);
                        assert!(s
                            .eval::<bool>("return GetQuestIndexForTimer(1) == nil")
                            .unwrap());
                    });
                });
            });
        });
    }

    /// vmangos sets a failed quest's timer to 1 and leaves it in the log (`Player::FailQuest`).
    #[test]
    fn a_failed_timed_quest_drops_out_of_the_timer_list() {
        let mut s = UiScript::new().unwrap();
        let mut state = two_quests();
        state.entries[0].timer = 1_000_900;
        state.entries[1].timer = 1; // failed: the server's sentinel
        state.entries[1].complete = -1;
        s.seed_quest_log(state);
        let mut clock_v = clock_at(1_000_400.0, None);
        crate::script::live::lending(&mut clock_v, || {
            assert_eq!(s.arity("GetQuestTimers()").unwrap(), 1);
            assert_eq!(s.eval::<i64>("return (GetQuestTimers())").unwrap(), 499);
            assert_eq!(s.eval::<i64>("return GetQuestIndexForTimer(1)").unwrap(), 1);
            s.run("SelectQuestLogEntry(2)").unwrap();
            assert!(s
                .eval::<bool>("return GetQuestLogTimeLeft() == nil")
                .unwrap());
        });
    }

    #[test]
    fn pushable_follows_the_selection() {
        let mut s = UiScript::new().unwrap();
        let mut state = two_quests();
        state.entries[0].pushable = true; // 783 is sharable, 7 is not
        s.seed_quest_log(state);

        assert_eq!(
            s.eval::<Option<i64>>("return GetQuestLogPushable()")
                .unwrap(),
            None,
            "no selection yet"
        );
        s.run("SelectQuestLogEntry(1)").unwrap();
        assert_eq!(
            s.eval::<Option<i64>>("return GetQuestLogPushable()")
                .unwrap(),
            Some(1)
        );
        s.run("SelectQuestLogEntry(2)").unwrap();
        assert_eq!(
            s.eval::<Option<i64>>("return GetQuestLogPushable()")
                .unwrap(),
            None
        );
    }

    /// A miss keeps the mark, as the reference returns before the clear.
    #[test]
    fn abandon_mark_is_a_quest_id_that_survives_a_reindex() {
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(two_quests());
        s.run("SelectQuestLogEntry(2); SetAbandonQuest()").unwrap(); // quest 7

        // Quest 7 moves to row 1 and a stranger takes row 2.
        let mut moved = two_quests();
        moved.entries.swap(0, 1);
        moved.entries[1].quest_id = 999;
        s.seed_quest_log(moved.clone());
        assert_eq!(
            s.eval::<String>("return GetAbandonQuestName()").unwrap(),
            "Kobold Camp Cleanup"
        );
        s.run("AbandonQuest()").unwrap();
        assert_eq!(s.take_quest_log_abandons(), vec![7]);

        // Folded away: still abandonable.
        s.run("SelectQuestLogEntry(1); SetAbandonQuest()").unwrap();
        let mut folded = moved.clone();
        folded.entries[0].hidden = true;
        s.seed_quest_log(folded);
        s.run("AbandonQuest()").unwrap();
        assert_eq!(s.take_quest_log_abandons(), vec![7]);

        // Gone from the log: nothing queues, and the mark stays.
        s.seed_quest_log(moved.clone());
        s.run("SelectQuestLogEntry(1); SetAbandonQuest()").unwrap();
        let mut gone = moved.clone();
        gone.entries.remove(0);
        s.seed_quest_log(gone);
        s.run("AbandonQuest()").unwrap();
        assert!(s.take_quest_log_abandons().is_empty());
        s.seed_quest_log(moved);
        s.run("AbandonQuest()").unwrap();
        assert_eq!(
            s.take_quest_log_abandons(),
            vec![7],
            "the kept mark still names 7"
        );
    }

    /// A party of one other, so `QuestLogPushQuest`'s party check passes.
    fn in_a_party(s: &mut UiScript) {
        s.set_party(crate::script::PartyState {
            members: vec![crate::script::PartyMemberInfo {
                name: "Mate".into(),
                guid: 0x300,
                online: true,
            }],
            ..Default::default()
        });
    }

    #[test]
    fn push_queues_the_selected_quest_id_not_its_index() {
        let mut s = UiScript::new().unwrap();
        let mut state = two_quests();
        state.entries[1].pushable = true; // quest id 7
        s.seed_quest_log(state);
        in_a_party(&mut s);
        s.run("SelectQuestLogEntry(2)").unwrap();
        s.run("QuestLogPushQuest()").unwrap();
        assert_eq!(s.take_quest_log_pushes(), vec![7], "entry 2 is quest id 7");
        assert!(s.take_quest_log_pushes().is_empty(), "drained");
    }

    #[test]
    fn push_without_a_selection_queues_nothing() {
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(two_quests());
        in_a_party(&mut s);
        s.run("QuestLogPushQuest()").unwrap();
        assert!(s.take_quest_log_pushes().is_empty());
    }

    /// The reference checks the party and the sharable bit itself; each guard is tested alone.
    #[test]
    fn push_refuses_solo_and_refuses_an_unsharable_quest() {
        let sharable = || {
            let mut state = two_quests();
            state.entries[0].pushable = true; // quest id 783
            state
        };

        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(sharable());
        s.run("SelectQuestLogEntry(1)").unwrap();
        s.run("QuestLogPushQuest()").unwrap();
        assert!(s.take_quest_log_pushes().is_empty(), "solo pushes nothing");

        in_a_party(&mut s);
        s.run("QuestLogPushQuest()").unwrap();
        assert_eq!(s.take_quest_log_pushes(), vec![783]);

        s.run("SelectQuestLogEntry(2)").unwrap();
        s.run("QuestLogPushQuest()").unwrap();
        assert!(
            s.take_quest_log_pushes().is_empty(),
            "an unsharable quest pushes nothing even in a party"
        );
    }

    #[test]
    fn push_on_a_header_row_queues_nothing() {
        let mut s = UiScript::new().unwrap();
        in_a_party(&mut s);
        let mut state = two_quests();
        state.entries.insert(
            0,
            QuestLogEntryView {
                quest_id: 0,
                title: "Elwynn Forest".into(),
                is_header: true,
                pushable: true, // even if something wrongly marked it so
                ..Default::default()
            },
        );
        s.seed_quest_log(state);
        s.run("SelectQuestLogEntry(1)").unwrap();
        s.run("QuestLogPushQuest()").unwrap();
        assert!(
            s.take_quest_log_pushes().is_empty(),
            "a header is not a quest"
        );
    }

    /// `GetQuestResetTime` (`0x5e6de0`): whole seconds from the server clock to the reset the
    /// last `SMSG_QUERY_TIME_RESPONSE` placed, 0 before either is known.
    #[test]
    fn quest_reset_time_counts_down_on_the_server_clock() {
        let s = UiScript::new().unwrap();
        assert_eq!(s.eval::<i64>("return GetQuestResetTime()").unwrap(), 0);
        let mut clock_v = clock_at(1_000_000.0, Some(1_003_600.0));
        crate::script::live::lending(&mut clock_v, || {
            assert_eq!(s.eval::<i64>("return GetQuestResetTime()").unwrap(), 3600);
            let mut clock_v = clock_at(1_000_100.5, Some(1_003_600.0));
            crate::script::live::lending(&mut clock_v, || {
                assert_eq!(s.eval::<i64>("return GetQuestResetTime()").unwrap(), 3500);
            });
        });
    }

    /// A header at row 1, then [`two_quests`] at rows 2 and 3.
    fn with_header() -> QuestLogState {
        let mut log = two_quests();
        log.entries.insert(
            0,
            QuestLogEntryView {
                title: "Elwynn Forest".into(),
                is_header: true,
                ..Default::default()
            },
        );
        log.entries[1].pushable = true;
        log
    }

    const ME: u64 = 0x1;
    const MATE: u64 = 0x2;
    const STRANGER: u64 = 0x3;

    /// `0x5e4070`: a quest row, a unit that is the player or in the party, held as a player, whose
    /// slots carry the quest; 1 or nil.
    #[test]
    fn is_unit_on_quest_scans_a_party_members_quest_log() {
        use crate::script::{UnitGuids, UnitState};
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(with_header());
        let mut guids = UnitGuids {
            player: ME,
            target: STRANGER,
            ..Default::default()
        };
        guids.party[0] = MATE;
        s.set_unit_guids(&guids);
        let unit = |guid, ids: &[u32]| {
            let mut quest_ids = [0; 25];
            quest_ids[..ids.len()].copy_from_slice(ids);
            Some(UnitState {
                exists: true,
                has_object: true,
                is_player: true,
                guid,
                quest_ids,
                ..Default::default()
            })
        };
        s.set_unit("player", unit(ME, &[783]));
        s.set_unit("party1", unit(MATE, &[7, 783]));
        s.set_unit("target", unit(STRANGER, &[783]));
        let on =
            |s: &UiScript, call: &str| s.eval::<Option<i64>>(&format!("return {call}")).unwrap();
        assert_eq!(on(&s, "IsUnitOnQuest(2, 'party1')"), Some(1));
        assert_eq!(on(&s, "IsUnitOnQuest(3, 'party1')"), Some(1));
        assert_eq!(
            on(&s, "IsUnitOnQuest(2, 'player')"),
            Some(1),
            "the player is a member"
        );
        assert_eq!(on(&s, "IsUnitOnQuest(3, 'player')"), None);
        assert_eq!(
            on(&s, "IsUnitOnQuest(2, 'target')"),
            None,
            "a stranger is no member, whatever its fields say"
        );
        assert_eq!(on(&s, "IsUnitOnQuest(1, 'party1')"), None, "a header row");
        assert_eq!(on(&s, "IsUnitOnQuest(9, 'party1')"), None, "past the log");
        assert_eq!(on(&s, "IsUnitOnQuest(2, 'party2')"), None, "an empty slot");
        let err = s
            .run("IsUnitOnQuest('x', 'party1')")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Usage: IsUnitOnQuest(index, \"unit\")"),
            "{err}"
        );
    }

    /// `0x5b1bb0` queues the empty request; `0x5b5290` keys the last answer's ids to true, into
    /// the table given or a new one.
    #[test]
    fn completed_quests_are_queried_and_read_back_as_a_set() {
        let mut s = UiScript::new().unwrap();
        s.run("QueryQuestsCompleted(); QueryQuestsCompleted()")
            .unwrap();
        assert_eq!(s.take_quests_completed_queries(), 2);
        assert_eq!(s.take_quests_completed_queries(), 0, "drained");
        s.set_quests_completed(vec![7, 783]);
        assert!(s
            .eval::<bool>("local t = GetQuestsCompleted() return t[7] == true and t[783] == true and t[33] == nil")
            .unwrap());
        assert!(s
            .eval::<bool>("local mine = {x = 1} local t = GetQuestsCompleted(mine) return t == mine and mine.x == 1 and mine[7] == true")
            .unwrap());
    }

    /// The selection is a quest: a header click leaves it, a click past the log clears it
    /// (`0x5dffa0`).
    #[test]
    fn selecting_a_header_keeps_the_selected_quest() {
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(with_header());
        s.run("SelectQuestLogEntry(3)").unwrap();
        s.run("SelectQuestLogEntry(1)").unwrap();
        assert_eq!(s.eval::<i64>("return GetQuestLogSelection()").unwrap(), 3);
        s.run("SelectQuestLogEntry(9)").unwrap();
        assert_eq!(s.eval::<i64>("return GetQuestLogSelection()").unwrap(), 0);
    }

    /// The tracker shares by row (`0x5df520`, `0x5e4ed0`); no row means the selection, and an
    /// `GetQuestLogRewardFactionInfo` takes 1 from the double and casts inline (`0x5df977`): 0.5
    /// and 1.5 are the first row, 2 the second, 2^32 + 1 the first again; NaN and -1e300 are past
    /// the 64-bit range, whose indefinite keeps a low dword of 0: the first row too.
    #[test]
    fn the_reward_faction_row_is_the_double_less_one() {
        let s = UiScript::new().unwrap();
        s.model_mut().quest_reward_factions = vec![(72, 250), (69, -25)];
        let info = |s: &UiScript, i: &str| {
            s.eval::<(i64, i64)>(&format!("return GetQuestLogRewardFactionInfo({i})"))
                .unwrap()
        };
        assert_eq!(info(&s, "0.5"), (72, 250));
        assert_eq!(info(&s, "1.5"), (72, 250));
        assert_eq!(info(&s, "2"), (69, -25));
        assert_eq!(info(&s, "4294967297"), (72, 250));
        assert_eq!(info(&s, "0/0"), (72, 250));
        assert_eq!(info(&s, "-1e300"), (72, 250));
        assert_eq!(info(&s, "3"), (0, 0));
    }

    /// unshareable quest answers no value at all.
    #[test]
    fn the_share_verbs_take_a_row_before_the_selection() {
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(with_header());
        s.run("SelectQuestLogEntry(3)").unwrap();
        assert_eq!(
            s.eval::<i64>("return select('#', GetQuestLogPushable())")
                .unwrap(),
            0
        );
        assert_eq!(s.eval::<i64>("return GetQuestLogPushable(2)").unwrap(), 1);
        assert_eq!(
            s.eval::<i64>("return select('#', GetQuestLogPushable(1))")
                .unwrap(),
            0
        );
        s.run("QuestLogPushQuest(2)").unwrap();
        assert!(
            s.take_quest_log_pushes().is_empty(),
            "no group: nothing queued"
        );
    }

    /// Three values either way, `finished` 1 or nil (`0x5e5f60`), and a nil abandon name.
    #[test]
    fn the_leaderboard_answers_three_values_and_no_mark_names_nil() {
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(two_quests());
        assert!(s
            .eval::<bool>(
                "local t, k, f = GetQuestLogLeaderBoard(1, 2) return f == 1 and k == 'monster'"
            )
            .unwrap());
        assert!(s
            .eval::<bool>("local t, k, f = GetQuestLogLeaderBoard(1, 1) return f == nil")
            .unwrap());
        assert_eq!(
            s.eval::<i64>("return select('#', GetQuestLogLeaderBoard(5, 1))")
                .unwrap(),
            3
        );
        assert!(s
            .eval::<bool>("return GetAbandonQuestName() == nil")
            .unwrap());
    }

    /// The greeting's completion test (`0x58bcb0`) reads the row's completion and objective-less
    /// tests, never its lines, and reaches a folded row.
    #[test]
    fn the_greeting_test_reads_complete_or_objective_less_rows_folded_or_not() {
        let at = |log: &QuestLogState, id: u32| {
            let mut s = UiScript::new().unwrap();
            s.seed_quest_log(log.clone());
            let model = s.model_ref();
            super::quest_complete_at(s.lua(), &model, id)
        };
        let mut log = two_quests();
        log.entries[0].objectives[0].kind = "event".into();
        assert!(!at(&log, 783), "an event line is not objective-less");
        log.entries[0].no_objectives = true;
        assert!(at(&log, 783));
        log.entries[1].hidden = true;
        assert!(at(&log, 7), "a folded complete quest");
        assert!(!at(&log, 999), "off the log");
    }

    /// Two headers (sort types 0 and 1), each with one quest: the stock order.
    fn two_zones() -> QuestLogState {
        let header = |title: &str, sort_index| QuestLogEntryView {
            title: title.into(),
            is_header: true,
            sort_index,
            ..Default::default()
        };
        let quests = two_quests().entries;
        let mut b = quests[1].clone();
        b.sort_index = 1;
        QuestLogState {
            entries: vec![
                header("Elwynn Forest", 0),
                quests[0].clone(),
                header("Westfall", 1),
                b,
            ],
            daily_completed: 0,
        }
    }

    /// A fold re-sorts at once (`0x5e0c00`): the folded quest moves past the shown rows, where
    /// every index verb still reaches it, and `QUEST_LOG_UPDATE` is signalled.
    #[test]
    fn a_fold_keeps_its_quests_as_rows_past_the_shown_count() {
        let mut s = UiScript::new().unwrap();
        s.seed_quest_log(two_zones());
        s.run("SelectQuestLogEntry(2); AddQuestWatch(2)").unwrap(); // quest 783
        s.model_mut().pending_events.clear();

        s.run("CollapseQuestHeader(1)").unwrap();
        assert_eq!(
            s.eval::<(i64, i64)>("return GetNumQuestLogEntries()")
                .unwrap(),
            (3, 2),
            "Elwynn, Westfall and its quest are shown; both quests count"
        );
        assert!(s
            .eval::<bool>(
                "local t, _, _, _, h, c = GetQuestLogTitle(1) \
                 return t == 'Elwynn Forest' and h == 1 and c == 1"
            )
            .unwrap());
        assert!(s
            .eval::<bool>(
                "local t, _, _, _, _, _, _, _, id = GetQuestLogTitle(4) \
                 return t == 'A Threat Within' and id == 783"
            )
            .unwrap());
        assert_eq!(s.eval::<i64>("return GetQuestIndexForWatch(1)").unwrap(), 4);
        assert_eq!(s.quest_log_index(783), 4);
        assert_eq!(s.eval::<i64>("return GetQuestLogSelection()").unwrap(), 4);
        assert!(s
            .eval::<bool>("return GetQuestLogLeaderBoard(1, 4) == 'Kobold Vermin slain: 3/10'")
            .unwrap());
        assert_eq!(s.quest_log_collapse_filter(), !1);
        assert!(s
            .model_ref()
            .pending_events
            .iter()
            .any(|(e, _)| e == "QUEST_LOG_UPDATE"));

        s.run("ExpandQuestHeader(1)").unwrap();
        assert_eq!(s.quest_log_collapse_filter(), -1);
        assert_eq!(s.quest_log_index(783), 2);
        // Any index but a header's folds or opens them all.
        s.run("CollapseQuestHeader(0)").unwrap();
        assert_eq!(s.quest_log_collapse_filter(), 0);
        assert_eq!(
            s.eval::<(i64, i64)>("return GetNumQuestLogEntries()")
                .unwrap(),
            (2, 2)
        );
        s.run("ExpandQuestHeader(3)").unwrap(); // a folded quest's row: every header opens
        assert_eq!(s.quest_log_collapse_filter(), -1);
        let e = format!("{:?}", s.run("CollapseQuestHeader()").unwrap_err());
        assert!(e.contains("Usage: CollapseQuestHeader(index)"), "{e}");
    }

    /// The fold writes `questLogCollapseFilter` where it is registered, queued for the archive.
    #[test]
    fn a_fold_writes_the_collapse_filter_cvar() {
        let mut s = UiScript::new().unwrap();
        s.register_cvars([("questLogCollapseFilter", "-1")]);
        s.seed_quest_log(two_zones());
        s.run("CollapseQuestHeader(3)").unwrap(); // Westfall, bit 1
        assert_eq!(s.cvar("questLogCollapseFilter").as_deref(), Some("-3"));
        assert_eq!(
            s.take_cvar_changes(),
            vec![("questLogCollapseFilter".to_string(), "-3".to_string())]
        );
        // A loaded value is the one the next fold starts from.
        s.set_cvar_host("questLogCollapseFilter", "0");
        s.run("ExpandQuestHeader(1)").unwrap();
        assert_eq!(s.cvar("questLogCollapseFilter").as_deref(), Some("1"));
    }

    /// `GetNumQuestLeaderBoards` (`0x5e1300`) counts neither the drops nor the done quest's
    /// `log` line, 1 when that is all; past the lines the closing line answers (`0x5e1460`).
    #[test]
    fn the_leaderboard_count_skips_drops_and_the_log_line_answers_past_the_rest() {
        let line = |kind: &str, text: &str, intermediate| QuestLogObjectiveView {
            text: text.into(),
            kind: kind.into(),
            finished: true,
            intermediate,
            ..Default::default()
        };
        let mut s = UiScript::new().unwrap();
        let mut log = two_quests();
        log.entries[0].objectives = vec![
            line("monster", "Kobold Vermin slain: 3/10", false),
            line("item", "Torch: 0/1", true),
            line("player", "Players slain: 0/5", false),
        ];
        log.entries[1].objectives = vec![line("log", "Report to Marshal McBride.", false)];
        s.seed_quest_log(log);
        assert_eq!(
            s.eval::<i64>("return GetNumQuestLeaderBoards(1)").unwrap(),
            2
        );
        assert_eq!(
            s.eval::<i64>("return GetNumQuestLeaderBoards(2)").unwrap(),
            1
        );
        assert_eq!(
            s.eval::<i64>("return GetNumQuestLeaderBoards(99)").unwrap(),
            0
        );
        for (i, want) in [
            (2, "Torch: 0/1"),
            (3, "Players slain: 0/5"),
            (9, "Players slain: 0/5"),
            (0, "Players slain: 0/5"),
        ] {
            assert_eq!(
                s.eval::<String>(&format!("return (GetQuestLogLeaderBoard({i}, 1))"))
                    .unwrap(),
                want,
                "line {i}"
            );
        }
        assert_eq!(
            s.eval::<String>("return (GetQuestLogLeaderBoard(4, 2))")
                .unwrap(),
            "Report to Marshal McBride."
        );
        // A header or an index out of range reads the selection.
        s.run("SelectQuestLogEntry(2)").unwrap();
        assert_eq!(
            s.eval::<String>("return (GetQuestLogLeaderBoard(1, 99))")
                .unwrap(),
            "Report to Marshal McBride."
        );
    }

    /// `GetAbandonQuestItems` (`0x5e3d60`) reads the marked quest's items, nothing for none.
    #[test]
    fn the_abandon_items_name_the_marked_quests_items() {
        let mut s = UiScript::new().unwrap();
        let mut log = two_quests();
        log.entries[1].abandon_items = Some("Kobold Ear, Torch".into());
        s.seed_quest_log(log);
        assert_eq!(s.arity("GetAbandonQuestItems()").unwrap(), 0);
        s.run("SelectQuestLogEntry(1); SetAbandonQuest()").unwrap();
        assert_eq!(s.arity("GetAbandonQuestItems()").unwrap(), 0);
        s.run("SelectQuestLogEntry(2); SetAbandonQuest()").unwrap();
        assert_eq!(
            s.eval::<String>("return GetAbandonQuestItems()").unwrap(),
            "Kobold Ear, Torch"
        );
    }

    /// A timer run out marks its quest expired in `GetQuestTimers`, inside the call (`0x5e6240` -> `0x5e57e0`), unless it is complete; its cached title queues the line, and `QUEST_LOG_UPDATE` follows.
    #[test]
    fn a_run_out_timer_marks_its_quest_failed_at_once() {
        let mut s = UiScript::new().unwrap();
        let mut state = two_quests();
        state.entries[0].timer = 1_000_900; // in progress
        state.entries[1].timer = 1_000_900; // complete
        s.seed_quest_log(state);
        let view = crate::script::live::TestView {
            server_unix: Some(1_000_950.0),
            quest_titles: [(783, "The Fargodeep Mine".to_string())].into(),
            ..Default::default()
        };
        let mut clock_v = view;
        crate::script::live::lending(&mut clock_v, || {
            s.model_mut().pending_events.clear();

            assert_eq!(s.arity("GetQuestTimers()").unwrap(), 0);
            assert!(s
                .eval::<bool>(
                    "local _, _, _, _, _, _, done = GetQuestLogTitle(1) return done == -1"
                )
                .unwrap());
            s.run("SelectQuestLogEntry(1)").unwrap();
            assert!(s
                .eval::<bool>("return IsCurrentQuestFailed() == 1")
                .unwrap());
            assert!(s
                .eval::<bool>("local _, _, _, _, _, _, done = GetQuestLogTitle(2) return done == 1")
                .unwrap());
            assert_eq!(
                crate::script::live::test_view(|v| v.expired.clone()),
                vec![783]
            );
            assert_eq!(
                s.take_shown_s(),
                vec![("ERR_QUEST_FAILED_S", "The Fargodeep Mine".to_string())]
            );
            assert!(s
                .model_ref()
                .pending_events
                .iter()
                .any(|(e, _)| e == "QUEST_LOG_UPDATE"));
            // Marked once: the next call finds it failed.
            s.run("GetQuestTimers()").unwrap();
            assert_eq!(
                crate::script::live::test_view(|v| v.expired.clone()),
                vec![783]
            );
            assert!(s.take_shown_s().is_empty());
        });
    }
}
