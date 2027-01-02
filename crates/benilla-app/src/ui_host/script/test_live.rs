//! A fixed live view over this thread's set answers, lent around a test's calls into Lua: the
//! death and summon verbs read what the test sets, as the app's verbs read the `World`.

use std::cell::RefCell;
use std::ops::{Deref, DerefMut};

use benilla_ui::script::{
    CompanionState, CompanionType, CompanionView, DressUpIntent, Hops, LiveState, PetActionView,
    PetBarLive, PetBookState, PetStats, PetitionRequest, PossessView, RuneRegen, RuneState,
    ScriptValue, SpellTargetingLive, StableCallback, StableFamily, StableList, TaxiAct, UiScript,
    UnitBase, UnitCast, UnitGuids, WorldMapPlayer, WorldMapPoiView, WorldMapPoint,
};

/// The client's Lua functions, for a test's world no plugin seated them in.
pub(crate) const CLIENT_API: super::safe_world::LuaApi = crate::frames::lua_api::API;

/// The death answers a test sets.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct DeathUiState {
    /// Seconds left on the release timer; `None` is the no-timer flag (-1).
    pub release_remaining: Option<f32>,
    /// Seconds until the corpse is reclaimable.
    pub recovery_delay: f32,
    pub resurrect_sickness: bool,
    pub resurrect_has_timer: bool,
    pub spirit_healer_in_range: bool,
    pub sickness_duration_ms: Option<u32>,
    pub self_res_label: Option<String>,
    pub falling: bool,
    pub out_of_bounds: bool,
    pub cannot_be_resurrected: bool,
}

/// The summon answers a test sets.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct SummonConfirmUiState {
    pub summoner: String,
    pub area: String,
    pub time_left_ms: u32,
}

/// The pet and companion answers a test sets.
#[derive(Clone, Debug, Default)]
struct PetAnswers {
    stats: (bool, PetStats),
    menu: Option<(bool, bool, bool)>,
    companions: CompanionState,
    possess: Option<PossessView>,
    stable: StableList,
    /// The stable's creature records, by entry.
    stable_families: std::collections::HashMap<u32, StableFamily>,
    /// The pet bar's bar-wide state, `None` for no pet info.
    pet_bar: Option<PetBarLive>,
    /// The pet bar's slots, which the drag writes.
    pet_slots: Vec<PetActionView>,
    /// The pet's book.
    pet_book: Option<PetBookState>,
    /// The verbs' writes inside their calls, in order.
    pet_writes: PetWrites,
}

/// What the pet verbs wrote inside their calls, as the live view sends it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct PetWrites {
    /// The drag's packets, one or two `(0-based slot, word)` pairs each.
    pub placed: Vec<Vec<(u32, u32)>>,
    /// The 0-based slots the bar toggle reached past its gate.
    pub toggled: Vec<u32>,
    /// The book's sets that flipped, `(spell, state)`.
    pub spell_autocasts: Vec<(u32, bool)>,
    /// `PetStopAttack` calls.
    pub stops: u32,
}

/// The spell and action answers a test sets.
#[derive(Clone, Debug, Default)]
struct SpellAnswers {
    /// The rune table and the player's rates; `None` without the player object.
    runes: Option<(RuneState, RuneRegen)>,
    /// The targeting cursor.
    targeting: SpellTargetingLive,
    /// The units' held casts and channels, by `(guid, channel)`.
    unit_casts: std::collections::HashMap<(u64, bool), UnitCast>,
    /// `SpellStopCasting`'s test.
    stoppable: Option<benilla_ui::script::StopStep>,
}

/// The world map's live answers a test sets, as the map's verbs read them at the call.
#[derive(Clone, Debug, Default)]
pub(super) struct MapAnswers {
    pub player: Option<WorldMapPlayer>,
    pub words: Option<Vec<u32>>,
    pub corpse: Option<WorldMapPoint>,
    pub release: Option<WorldMapPoint>,
    pub gossip: Option<WorldMapPoiView>,
    pub units: std::collections::HashMap<u64, WorldMapPoint>,
    pub party: Vec<u64>,
    pub raid: Vec<u64>,
    pub arrow_facing: Option<f32>,
}

thread_local! {
    static SPELL: RefCell<SpellAnswers> = RefCell::default();
    static DEATH: RefCell<DeathUiState> = RefCell::default();
    static SUMMON: RefCell<SummonConfirmUiState> = RefCell::default();
    static PET: RefCell<PetAnswers> = RefCell::default();
    /// The writes the verbs made inside their calls, in call order.
    static WRITES: RefCell<VerbWrites> = RefCell::default();
    static MINIMAP: RefCell<MinimapAnswers> = RefCell::default();
    static NOTICES: RefCell<NoticeAnswers> = RefCell::default();
    static INSTANCE: RefCell<InstanceAnswers> = RefCell::default();
    static MAP: RefCell<MapAnswers> = RefCell::default();
    /// The player object is held at [`MAP_ME`] with its model, whose look a model pane's
    /// `SetUnit("player")` copies (`0x4d4db0` at `0x597819`, the model at `0x597610`), with no
    /// world map answers.
    static PLAYER_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Holds the player object in [`View`]'s world until the guard drops: `"player"` names
/// [`MAP_ME`], a held unit with a model.
#[must_use = "the player is held only while the guard lives"]
pub(crate) fn hold_player() -> HeldPlayer {
    PLAYER_HELD.with(|p| p.set(true));
    HeldPlayer(())
}

/// [`hold_player`]'s guard: dropping it lets the player go, so no later test on the thread holds it.
pub(crate) struct HeldPlayer(());

impl Drop for HeldPlayer {
    fn drop(&mut self) {
        PLAYER_HELD.with(|p| p.set(false));
    }
}

/// The guid `"player"` resolves to in [`View`]'s world.
pub(super) const MAP_ME: u64 = 0x10;

/// `f` over this thread's world map answers.
pub(super) fn map_answers<R>(f: impl FnOnce(&MapAnswers) -> R) -> R {
    MAP.with(|m| f(&m.borrow()))
}

pub(super) fn map_active_player_held() -> bool {
    map_answers(|m| m.player.is_some())
}

pub(super) fn map_unit_base(base: UnitBase) -> Option<u64> {
    map_answers(|m| {
        Some(match base {
            UnitBase::Player => {
                if m.player.is_some() || PLAYER_HELD.with(|p| p.get()) {
                    MAP_ME
                } else {
                    0
                }
            }
            UnitBase::Party(row) => m.party.get(row as usize).copied().unwrap_or(0),
            UnitBase::Raid(row) => m.raid.get(row as usize).copied().unwrap_or(0),
            _ => return None,
        })
    })
}

pub(super) fn map_unit_token(base: UnitBase, hops: Hops<'_>, _focus: u64) -> Option<Option<u64>> {
    if !matches!(
        base,
        UnitBase::Player | UnitBase::Party(_) | UnitBase::Raid(_)
    ) {
        return None;
    }
    if hops.is_empty() {
        Some(Some(map_unit_base(base)?))
    } else {
        Some(None)
    }
}

pub(super) fn map_unit_tables() -> Option<UnitGuids> {
    map_answers(|m| {
        let mut party = [0u64; 4];
        for (slot, &guid) in party.iter_mut().zip(&m.party) {
            *slot = guid;
        }
        Some(UnitGuids {
            player: if m.player.is_some() { MAP_ME } else { 0 },
            party,
            raid: m.raid.clone(),
            ..Default::default()
        })
    })
}

pub(super) fn map_unit_position(guid: u64) -> Option<WorldMapPoint> {
    map_answers(|m| {
        if guid == MAP_ME {
            return m.player.map(|p| p.pos);
        }
        m.units.get(&guid).copied()
    })
}

pub(super) fn map_player() -> Option<WorldMapPlayer> {
    map_answers(|m| m.player)
}

pub(super) fn map_wmo_group() -> u32 {
    map_answers(|m| m.player.map_or(0, |p| p.wmo_group))
}

pub(super) fn map_explored_words() -> Option<Vec<u32>> {
    map_answers(|m| {
        m.player?;
        Some(m.words.clone().unwrap_or_default())
    })
}

pub(super) fn map_corpse() -> Option<WorldMapPoint> {
    map_answers(|m| m.corpse)
}

pub(super) fn map_release() -> Option<WorldMapPoint> {
    map_answers(|m| m.release)
}

pub(super) fn map_gossip_poi() -> Option<WorldMapPoiView> {
    map_answers(|m| m.gossip.clone())
}

pub(super) fn map_arrow_facing() -> Option<f32> {
    map_answers(|m| m.arrow_facing)
}

/// The instance and mirror-timer answers a test sets, and the reset sends.
#[derive(Clone, Debug, Default)]
struct InstanceAnswers {
    current_map: Option<benilla_ui::script::MapRecordView>,
    can_reset: bool,
    resets_sent: u32,
    /// Each record and the test clock's ms it was stated at.
    mirror: [Option<(benilla_ui::script::MirrorTimer, u32)>; 3],
    /// The test's millisecond clock, which the records' elapsed time reads.
    clock_ms: u32,
}

/// Set the instance and mirror-timer answers on a bare VM, as [`View`] answers them while lent.
pub(crate) trait InstanceAnswersExt {
    /// The record of the map the game UI stands on.
    fn set_current_map(&mut self, map: Option<benilla_ui::script::MapRecordView>);
    /// `CanShowResetInstances`' predicate.
    fn set_can_show_reset_instances(&mut self, can: bool);
    /// The `CMSG_RESET_INSTANCES` sent since the last take.
    fn take_reset_instance_sends(&mut self) -> u32;
    /// Mirror-timer record `index`, stated now on the test clock.
    fn set_mirror_timer(&mut self, index: usize, timer: Option<benilla_ui::script::MirrorTimer>);
    /// Move the test clock the records' elapsed time reads.
    fn advance_mirror_clock(&mut self, secs: f32);
}

impl InstanceAnswersExt for UiScript {
    fn set_current_map(&mut self, map: Option<benilla_ui::script::MapRecordView>) {
        INSTANCE.with(|i| i.borrow_mut().current_map = map);
    }

    fn set_can_show_reset_instances(&mut self, can: bool) {
        INSTANCE.with(|i| i.borrow_mut().can_reset = can);
    }

    fn take_reset_instance_sends(&mut self) -> u32 {
        INSTANCE.with(|i| std::mem::take(&mut i.borrow_mut().resets_sent))
    }

    fn set_mirror_timer(&mut self, index: usize, timer: Option<benilla_ui::script::MirrorTimer>) {
        INSTANCE.with(|i| {
            let mut i = i.borrow_mut();
            let now = i.clock_ms;
            i.mirror[index] = timer.map(|t| (t, now));
        });
    }

    fn advance_mirror_clock(&mut self, secs: f32) {
        INSTANCE.with(|i| {
            let mut i = i.borrow_mut();
            i.clock_ms = i.clock_ms.wrapping_add((secs * 1000.0).round() as u32);
        });
    }
}

/// The minimap and clock answers a test sets.
#[derive(Clone, Debug, Default)]
struct MinimapAnswers {
    inside: bool,
    game_time: Option<(i32, i32)>,
    player_xy: Option<(f32, f32)>,
    ping_point: (f32, f32),
}

/// Set the minimap and clock answers on a bare VM, as [`View`] answers them while lent.
pub(crate) trait MinimapAnswersExt {
    /// The indoor flag the minimap's draw last wrote.
    fn set_minimap_inside(&mut self, inside: bool);
    /// The game clock's hour and minute.
    fn set_game_time(&mut self, hour: i32, minute: i32);
    /// Our world point, and with it the player object.
    fn set_player_world_xy(&mut self, xy: (f32, f32));
    /// The ping's stored world point.
    fn set_minimap_ping_point(&mut self, point: (f32, f32));
}

impl MinimapAnswersExt for UiScript {
    fn set_minimap_inside(&mut self, inside: bool) {
        MINIMAP.with(|m| m.borrow_mut().inside = inside);
    }

    fn set_game_time(&mut self, hour: i32, minute: i32) {
        MINIMAP.with(|m| m.borrow_mut().game_time = Some((hour, minute)));
    }

    fn set_player_world_xy(&mut self, xy: (f32, f32)) {
        MINIMAP.with(|m| m.borrow_mut().player_xy = Some(xy));
    }

    fn set_minimap_ping_point(&mut self, point: (f32, f32)) {
        MINIMAP.with(|m| m.borrow_mut().ping_point = point);
    }
}

/// The GM ticket table a test sets, and what the ticket verbs sent.
#[derive(Default)]
struct NoticeAnswers {
    gm_categories: Vec<(u32, String)>,
    gm_sent: Vec<benilla_ui::script::GmTicketIntent>,
    tutorial_triggers: Vec<u32>,
    tutorial_flags: Vec<u32>,
    tutorial_clears: u32,
    tutorial_resets: u32,
    tutorials_shown: bool,
}

/// Set the GM ticket table on a bare VM and read its verbs' sends, as [`View`] answers them.
pub(crate) trait NoticesExt {
    /// `GMTicketCategory.dbc`'s rows.
    fn set_gm_ticket_categories(&mut self, rows: Vec<(u32, String)>);
    /// The ticket verbs' sends inside their calls since the last take, oldest first.
    fn take_gm_ticket_intents(&mut self) -> Vec<benilla_ui::script::GmTicketIntent>;
    /// The 0-based ids the trigger was reached with inside the calls, oldest first.
    fn take_tutorial_triggers(&mut self) -> Vec<u32>;
    /// The 0-based ids the flag setter was reached with, oldest first.
    fn take_tutorial_flag_requests(&mut self) -> Vec<u32>;
    /// `ClearTutorials()` and `ResetTutorials()` calls since the last take.
    fn take_tutorial_clears(&mut self) -> u32;
    fn take_tutorial_resets(&mut self) -> u32;
    /// Whether bank A holds a bit, `CanResetTutorials`' read.
    fn set_tutorials_shown(&mut self, shown: bool);
}

impl NoticesExt for UiScript {
    fn set_gm_ticket_categories(&mut self, rows: Vec<(u32, String)>) {
        NOTICES.with(|n| n.borrow_mut().gm_categories = rows);
    }

    fn take_gm_ticket_intents(&mut self) -> Vec<benilla_ui::script::GmTicketIntent> {
        NOTICES.with(|n| std::mem::take(&mut n.borrow_mut().gm_sent))
    }

    fn take_tutorial_triggers(&mut self) -> Vec<u32> {
        NOTICES.with(|n| std::mem::take(&mut n.borrow_mut().tutorial_triggers))
    }

    fn take_tutorial_flag_requests(&mut self) -> Vec<u32> {
        NOTICES.with(|n| std::mem::take(&mut n.borrow_mut().tutorial_flags))
    }

    fn take_tutorial_clears(&mut self) -> u32 {
        NOTICES.with(|n| std::mem::take(&mut n.borrow_mut().tutorial_clears))
    }

    fn take_tutorial_resets(&mut self) -> u32 {
        NOTICES.with(|n| std::mem::take(&mut n.borrow_mut().tutorial_resets))
    }

    fn set_tutorials_shown(&mut self, shown: bool) {
        NOTICES.with(|n| n.borrow_mut().tutorials_shown = shown);
    }
}

/// Run `f` with `view` lent as the live view, as a call into Lua lends the `World`.
pub(crate) fn lending<V: LiveState + 'static, R>(view: &mut V, f: impl FnOnce() -> R) -> R {
    benilla_ui::script::world_loan::lend_live(&mlua::Lua::new(), view, f)
}

/// `f` over the `V` lent right now, between calls into Lua.
pub(crate) fn lent_view<V: 'static, R>(f: impl FnOnce(&mut V) -> R) -> R {
    benilla_ui::script::world_loan::with_lent::<V, R>(f).expect("a test view is lent")
}

/// Set pet and companion answers on a bare VM, as [`View`] answers them while lent.
pub(crate) trait PetAnswersExt {
    /// The pet bar as the live view answers it: `has_bar`, `actions_usable`, `pickup_allowed`, and the slots, the attacking global raised by a slot showing it.
    fn set_pet_actions(
        &mut self,
        has_bar: bool,
        actions_usable: bool,
        pickup_allowed: bool,
        slots: Vec<PetActionView>,
    );
    fn set_pet_stats(&mut self, has_ui: bool, stats: PetStats);
    fn set_pet_menu(&mut self, abandon: bool, rename: bool, dismiss: bool);
    fn set_companions(&mut self, state: CompanionState);
    fn set_possess_spell(&mut self, possess: Option<PossessView>);
    fn set_stable(&mut self, list: StableList, families: Vec<(u32, StableFamily)>);
    fn set_pet_book(&mut self, book: PetBookState);
    /// What the pet verbs wrote inside their calls since the last take.
    fn take_pet_writes(&mut self) -> PetWrites;
}

/// The writes the verbs made inside their calls, as the live view receives them.
#[derive(Default)]
struct VerbWrites {
    dressup: Vec<DressUpIntent>,
    petition: Vec<PetitionRequest>,
    taxi: Vec<TaxiAct>,
    trainer_buys: Vec<u32>,
}

/// Record a bare VM's verb writes as the live view receives them, inside each verb's call; the
/// windows a test seeds stay its own, as [`View`] answers none of them.
pub(crate) trait VerbWritesExt {
    /// Run `f` with [`View`] lent for its length only, its writes recorded.
    fn with_writes<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R;
    /// The dressing-room edits made since the last take, oldest first.
    fn take_dressup_edits(&mut self) -> Vec<DressUpIntent>;
    /// The charter acts made since the last take, oldest first.
    fn take_petition_acts(&mut self) -> Vec<PetitionRequest>;
    /// The taxi acts made since the last take, oldest first.
    fn take_taxi_acts(&mut self) -> Vec<TaxiAct>;
    /// The trainer buys sent since the last take, oldest first.
    fn take_trainer_buys(&mut self) -> Vec<u32>;
}

impl VerbWritesExt for UiScript {
    fn with_writes<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.with_live(&mut View, f)
    }

    fn take_dressup_edits(&mut self) -> Vec<DressUpIntent> {
        WRITES.with(|w| std::mem::take(&mut w.borrow_mut().dressup))
    }

    fn take_petition_acts(&mut self) -> Vec<PetitionRequest> {
        WRITES.with(|w| std::mem::take(&mut w.borrow_mut().petition))
    }

    fn take_taxi_acts(&mut self) -> Vec<TaxiAct> {
        WRITES.with(|w| std::mem::take(&mut w.borrow_mut().taxi))
    }

    fn take_trainer_buys(&mut self) -> Vec<u32> {
        WRITES.with(|w| std::mem::take(&mut w.borrow_mut().trainer_buys))
    }
}

/// Set spell and action answers on a bare VM, as [`View`] answers them while lent.
pub(crate) trait SpellAnswersExt {
    /// The rune table and the player's `PLAYER_RUNE_REGEN` rates, with the player object held.
    fn set_runes(&mut self, runes: RuneState, regen: RuneRegen);
    /// The targeting cursor up or down, an arm counted as the cast's cursor arm counts it.
    fn set_spell_targeting(&mut self, active: bool);
    /// A unit's held cast, or with `channel` its channel; `None` clears it.
    fn set_unit_cast(&mut self, guid: u64, channel: bool, cast: Option<UnitCast>);
    /// `SpellStopCasting`'s test: an in-flight cast to stop.
    fn set_casting(&mut self, casting: bool);
}

impl SpellAnswersExt for UiScript {
    fn set_runes(&mut self, runes: RuneState, regen: RuneRegen) {
        SPELL.with(|s| s.borrow_mut().runes = Some((runes, regen)));
    }

    fn set_unit_cast(&mut self, guid: u64, channel: bool, cast: Option<UnitCast>) {
        SPELL.with(|s| {
            let casts = &mut s.borrow_mut().unit_casts;
            match cast {
                Some(c) => casts.insert((guid, channel), c),
                None => casts.remove(&(guid, channel)),
            };
        });
    }

    fn set_casting(&mut self, casting: bool) {
        let step = casting.then_some(benilla_ui::script::StopStep::Cast);
        SPELL.with(|s| s.borrow_mut().stoppable = step);
    }

    fn set_spell_targeting(&mut self, active: bool) {
        SPELL.with(|s| {
            let t = &mut s.borrow_mut().targeting;
            if active && !t.active {
                t.arms = t.arms.wrapping_add(1);
            }
            t.active = active;
        });
    }
}

impl PetAnswersExt for UiScript {
    fn set_pet_actions(
        &mut self,
        has_bar: bool,
        actions_usable: bool,
        pickup_allowed: bool,
        slots: Vec<PetActionView>,
    ) {
        PET.with(|p| {
            let mut p = p.borrow_mut();
            p.pet_bar = Some(PetBarLive {
                has_bar,
                actions_usable,
                pickup_allowed,
                attacking: slots.iter().any(|s| s.attack_active),
                time_remaining_ms: None,
            });
            p.pet_slots = if has_bar { slots } else { Vec::new() };
        });
    }

    fn set_pet_book(&mut self, book: PetBookState) {
        PET.with(|p| p.borrow_mut().pet_book = Some(book));
    }

    fn take_pet_writes(&mut self) -> PetWrites {
        PET.with(|p| std::mem::take(&mut p.borrow_mut().pet_writes))
    }

    fn set_pet_stats(&mut self, has_ui: bool, stats: PetStats) {
        PET.with(|p| p.borrow_mut().stats = (has_ui, stats));
    }

    fn set_pet_menu(&mut self, abandon: bool, rename: bool, dismiss: bool) {
        PET.with(|p| p.borrow_mut().menu = Some((abandon, rename, dismiss)));
    }

    fn set_companions(&mut self, state: CompanionState) {
        PET.with(|p| p.borrow_mut().companions = state);
    }

    fn set_possess_spell(&mut self, possess: Option<PossessView>) {
        PET.with(|p| p.borrow_mut().possess = possess);
    }

    fn set_stable(&mut self, list: StableList, families: Vec<(u32, StableFamily)>) {
        PET.with(|p| {
            let mut p = p.borrow_mut();
            p.stable = list;
            p.stable_families = families.into_iter().collect();
        });
    }
}

/// The view over this thread's set answers.
pub(crate) struct View;

impl LiveState for View {
    /// Every creature record counts as cached, so `SetCreature` takes the pane.
    fn creature_record_cached(&self, _: u32) -> bool {
        true
    }

    fn unit_flags(&self, _: u64) -> Option<u32> {
        None
    }

    fn gm_ticket_categories(&self) -> Vec<(u32, String)> {
        NOTICES.with(|n| n.borrow().gm_categories.clone())
    }

    fn gm_ticket_send(
        &mut self,
        intent: benilla_ui::script::GmTicketIntent,
    ) -> Option<&'static str> {
        NOTICES.with(|n| n.borrow_mut().gm_sent.push(intent));
        None
    }

    fn tutorial_trigger(&mut self, id: u32) -> bool {
        NOTICES.with(|n| n.borrow_mut().tutorial_triggers.push(id));
        false
    }

    fn tutorial_flag(&mut self, id: u32) {
        NOTICES.with(|n| n.borrow_mut().tutorial_flags.push(id));
    }

    fn tutorials_clear(&mut self, reset: bool) {
        NOTICES.with(|n| {
            let mut n = n.borrow_mut();
            if reset {
                n.tutorial_resets += 1;
            } else {
                n.tutorial_clears += 1;
            }
        });
    }

    fn tutorials_any_shown(&self) -> bool {
        NOTICES.with(|n| n.borrow().tutorials_shown)
    }

    fn current_map_record(&self) -> Option<benilla_ui::script::MapRecordView> {
        INSTANCE.with(|i| i.borrow().current_map.clone())
    }

    fn can_show_reset_instances(&self) -> bool {
        INSTANCE.with(|i| i.borrow().can_reset)
    }

    fn reset_instances_send(&mut self) {
        INSTANCE.with(|i| i.borrow_mut().resets_sent += 1);
    }

    fn mirror_timer(&self, index: usize) -> Option<benilla_ui::script::MirrorTimer> {
        INSTANCE.with(|i| {
            let i = i.borrow();
            let (timer, at) = i.mirror.get(index).cloned().flatten()?;
            Some(benilla_ui::script::MirrorTimer {
                elapsed_ms: i.clock_ms.wrapping_sub(at),
                ..timer
            })
        })
    }

    fn dress_up(
        &mut self,
        _pane: benilla_ui::widget::FrameHandle,
        intent: DressUpIntent,
        _unit: Option<u64>,
    ) {
        WRITES.with(|w| w.borrow_mut().dressup.push(intent));
    }

    fn petition_act(
        &mut self,
        act: PetitionRequest,
    ) -> Option<benilla_ui::script::PetitionOutcome> {
        // `HasFilledPetition`'s walk is a read; the test's vendor answers it.
        if act != PetitionRequest::HasFilled {
            WRITES.with(|w| w.borrow_mut().petition.push(act));
        }
        None
    }

    fn taxi_act(&mut self, act: TaxiAct) -> Option<benilla_ui::script::TaxiOutcome> {
        WRITES.with(|w| w.borrow_mut().taxi.push(act));
        None
    }

    fn trainer_buy(&mut self, spell_id: u32) -> bool {
        WRITES.with(|w| w.borrow_mut().trainer_buys.push(spell_id));
        true
    }

    fn unit_health(&self, _: u64) -> Option<u32> {
        None
    }

    /// The held player with its world model, alpha 1.0 as a display with no alpha row gives
    /// (`0x715b50`), and a native display with a model (`0x597e10`).
    fn unit_model(&self, guid: u64) -> Option<benilla_ui::script::UnitModel> {
        (guid == MAP_ME && PLAYER_HELD.with(|p| p.get())).then_some(benilla_ui::script::UnitModel {
            alpha: 1.0,
            native_model: true,
        })
    }

    fn active_player(&self) -> Option<u64> {
        None
    }

    fn active_player_held(&self) -> bool {
        map_active_player_held()
    }

    fn unit_base(&self, base: UnitBase) -> Option<u64> {
        map_unit_base(base)
    }

    fn unit_token(&self, base: UnitBase, hops: Hops<'_>, focus: u64) -> Option<Option<u64>> {
        map_unit_token(base, hops, focus)
    }

    fn unit_tables(&self) -> Option<UnitGuids> {
        map_unit_tables()
    }

    fn world_map_unit_position(&self, guid: u64) -> Option<WorldMapPoint> {
        map_unit_position(guid)
    }

    fn world_map_player(&self) -> Option<WorldMapPlayer> {
        map_player()
    }

    fn world_map_wmo_group(&self) -> u32 {
        map_wmo_group()
    }

    fn world_map_explored_words(&self) -> Option<Vec<u32>> {
        map_explored_words()
    }

    fn world_map_corpse(&self) -> Option<WorldMapPoint> {
        map_corpse()
    }

    fn world_map_release(&self) -> Option<WorldMapPoint> {
        map_release()
    }

    fn world_map_gossip_poi(&self) -> Option<WorldMapPoiView> {
        map_gossip_poi()
    }

    fn world_map_arrow_facing(&self) -> Option<f32> {
        map_arrow_facing()
    }

    fn has_control(&self) -> bool {
        true
    }

    fn far_sight(&self) -> bool {
        false
    }

    fn minimap_inside(&self) -> bool {
        MINIMAP.with(|m| m.borrow().inside)
    }

    fn game_time(&self) -> Option<(i32, i32)> {
        MINIMAP.with(|m| m.borrow().game_time)
    }

    fn player_world_xy(&self) -> Option<(f32, f32)> {
        MINIMAP.with(|m| m.borrow().player_xy)
    }

    fn minimap_ping_point(&self) -> (f32, f32) {
        MINIMAP.with(|m| m.borrow().ping_point)
    }

    fn set_minimap_ping_point(&mut self, point: (f32, f32)) {
        MINIMAP.with(|m| m.borrow_mut().ping_point = point);
    }

    fn release_time_left_ms(&self) -> Option<u32> {
        DEATH.with(|d| {
            d.borrow()
                .release_remaining
                .map(|s| (s.max(0.0) * 1000.0) as u32)
        })
    }

    fn corpse_recovery_delay_ms(&self) -> u32 {
        DEATH.with(|d| (d.borrow().recovery_delay.max(0.0) * 1000.0) as u32)
    }

    fn resurrect_sickness(&self) -> bool {
        DEATH.with(|d| d.borrow().resurrect_sickness)
    }

    fn resurrect_has_timer(&self) -> bool {
        DEATH.with(|d| d.borrow().resurrect_has_timer)
    }

    fn spirit_healer_in_range(&self) -> bool {
        DEATH.with(|d| d.borrow().spirit_healer_in_range)
    }

    fn res_sickness_duration_ms(&self) -> Option<u32> {
        DEATH.with(|d| d.borrow().sickness_duration_ms)
    }

    fn self_res_label(&self) -> Option<String> {
        DEATH.with(|d| d.borrow().self_res_label.clone())
    }

    fn falling(&self) -> bool {
        DEATH.with(|d| d.borrow().falling)
    }

    fn out_of_bounds(&self) -> bool {
        DEATH.with(|d| d.borrow().out_of_bounds)
    }

    fn cannot_be_resurrected(&self) -> bool {
        DEATH.with(|d| d.borrow().cannot_be_resurrected)
    }

    fn summon_summoner(&self) -> String {
        SUMMON.with(|s| s.borrow().summoner.clone())
    }

    fn summon_area(&self) -> String {
        SUMMON.with(|s| s.borrow().area.clone())
    }

    fn companion_spells(&self, ty: CompanionType) -> Vec<u32> {
        PET.with(|p| {
            let p = p.borrow();
            p.companions.list(ty).iter().map(|c| c.spell_id).collect()
        })
    }

    fn companion(&self, ty: CompanionType, index: usize) -> Option<CompanionView> {
        PET.with(|p| p.borrow().companions.list(ty).get(index).cloned())
    }

    fn companion_random_pool(&self) -> Vec<u32> {
        PET.with(|p| p.borrow().companions.random_pool.clone())
    }

    fn pet_stats(&self) -> (bool, PetStats) {
        PET.with(|p| p.borrow().stats.clone())
    }

    fn pet_menu(&self) -> (bool, bool, bool) {
        PET.with(|p| p.borrow().menu.unwrap_or((false, false, true)))
    }

    /// Any unit asked answers the pet's family, as the tests name only the pet.
    fn creature_family(&self, _: u64) -> Option<String> {
        PET.with(|p| p.borrow().stats.1.family.clone())
    }

    fn summon_time_left_ms(&self) -> u32 {
        SUMMON.with(|s| s.borrow().time_left_ms)
    }

    fn possess(&self) -> Option<PossessView> {
        PET.with(|p| p.borrow().possess.clone())
    }

    fn stable(&self) -> StableList {
        PET.with(|p| p.borrow().stable.clone())
    }

    fn stable_family(&mut self, entry: u32, _: Option<StableCallback>) -> Option<StableFamily> {
        PET.with(|p| p.borrow().stable_families.get(&entry).cloned())
    }

    fn pet_bar(&self) -> Option<PetBarLive> {
        PET.with(|p| p.borrow().pet_bar.clone())
    }

    fn pet_action(
        &self,
        index: usize,
        _anchor: std::time::Instant,
        _ui_now: f64,
    ) -> Option<PetActionView> {
        PET.with(|p| p.borrow().pet_slots.get(index).cloned())
    }

    fn pet_place_action(&mut self, entries: &[(u32, u32)]) -> bool {
        PET.with(|p| {
            let mut p = p.borrow_mut();
            p.pet_writes.placed.push(entries.to_vec());
            for &(i, word) in entries {
                if let Some(s) = p.pet_slots.get_mut(i as usize) {
                    s.packed = word;
                }
            }
        });
        true
    }

    fn pet_stop_attack(&mut self) {
        PET.with(|p| p.borrow_mut().pet_writes.stops += 1);
    }

    fn pet_toggle_autocast(&mut self, index: u32) -> bool {
        PET.with(|p| {
            let mut p = p.borrow_mut();
            if !p.pet_bar.as_ref().is_some_and(|b| b.actions_usable) {
                return false;
            }
            p.pet_writes.toggled.push(index);
            if let Some(s) = p.pet_slots.get_mut(index as usize) {
                if s.autocast_allowed {
                    s.autocast_enabled = !s.autocast_enabled;
                }
            }
            true
        })
    }

    fn pet_set_spell_autocast(&mut self, spell_id: u32, state: Option<bool>) -> bool {
        PET.with(|p| {
            let mut p = p.borrow_mut();
            let Some(slot) = p
                .pet_book
                .as_mut()
                .and_then(|b| b.slots.iter_mut().rev().find(|s| s.spell_id == spell_id))
            else {
                return false;
            };
            let Some((true, on)) = slot.autocast else {
                return false;
            };
            let on = state.unwrap_or(!on);
            slot.autocast = Some((true, on));
            p.pet_writes.spell_autocasts.push((spell_id, on));
            true
        })
    }

    fn pet_book(&self, _: std::time::Instant, _: f64) -> Option<PetBookState> {
        PET.with(|p| p.borrow().pet_book.clone())
    }

    fn spell_targeting(&self) -> SpellTargetingLive {
        SPELL.with(|s| s.borrow().targeting)
    }

    fn unit_cast(&self, guid: u64, channel: bool) -> Option<UnitCast> {
        SPELL.with(|s| s.borrow().unit_casts.get(&(guid, channel)).cloned())
    }

    fn stop_casting_step(&self) -> Option<benilla_ui::script::StopStep> {
        SPELL.with(|s| s.borrow().stoppable)
    }

    fn runes(&self) -> Option<(RuneState, RuneRegen)> {
        SPELL.with(|s| s.borrow().runes.clone())
    }
}

/// A VM whose death, summon and world map answers start at their defaults, read through [`View`].
pub(super) struct Lent {
    script: UiScript,
}

impl Lent {
    pub(super) fn new(script: UiScript) -> Self {
        DEATH.with(|d| *d.borrow_mut() = DeathUiState::default());
        SUMMON.with(|s| *s.borrow_mut() = SummonConfirmUiState::default());
        MAP.with(|m| *m.borrow_mut() = MapAnswers::default());
        Self { script }
    }

    pub(super) fn set_death(&mut self, state: DeathUiState) {
        DEATH.with(|d| *d.borrow_mut() = state);
    }

    pub(super) fn set_summon_confirm(&mut self, state: SummonConfirmUiState) {
        SUMMON.with(|s| *s.borrow_mut() = state);
    }

    pub(super) fn set_map_world(&mut self, f: impl FnOnce(&mut MapAnswers)) {
        MAP.with(|m| {
            let mut m = m.borrow_mut();
            f(&mut m);
        });
    }

    /// `f` over the VM with [`View`] lent, unless a test lent its own view around the call.
    fn with_view<R>(&mut self, f: impl FnOnce(&mut UiScript) -> R) -> R {
        if self.script.has_live() {
            f(&mut self.script)
        } else {
            self.script.with_live(&mut View, f)
        }
    }

    pub(super) fn set_world_map_catalog(&mut self, catalog: benilla_ui::script::WorldMapCatalog) {
        self.with_view(|s| s.set_world_map_catalog(catalog));
    }

    pub(super) fn sync_world_map_to_player_zone(&mut self) {
        self.with_view(|s| s.sync_world_map_to_player_zone());
    }

    pub(super) fn world_map_explored_moved(&mut self) {
        self.with_view(|s| s.world_map_explored_moved());
    }

    pub(super) fn set_world_map_explored(&mut self, words: Vec<u32>) {
        self.set_map_world(|w| w.words = Some(words));
        self.world_map_explored_moved();
    }

    pub(super) fn set_world_map_world_states(
        &mut self,
        states: std::collections::HashMap<u32, i32>,
    ) {
        self.with_view(|s| s.set_world_map_world_states(states));
    }

    pub(super) fn run(&mut self, src: &str) -> mlua::Result<()> {
        self.with_view(|s| s.run(src))
    }

    pub(super) fn eval<T: mlua::FromLuaMulti>(&mut self, src: &str) -> mlua::Result<T> {
        self.with_view(|s| s.eval::<T>(src))
    }

    pub(super) fn tick(&mut self, elapsed: f32) {
        self.with_view(|s| s.tick(elapsed));
    }

    pub(super) fn fire_event(&mut self, event: &'static str, args: Vec<ScriptValue>) {
        self.with_view(|s| s.fire_event(event, args));
    }
}

impl Deref for Lent {
    type Target = UiScript;

    fn deref(&self) -> &UiScript {
        &self.script
    }
}

impl DerefMut for Lent {
    fn deref_mut(&mut self) -> &mut UiScript {
        &mut self.script
    }
}

/// The loot verbs a fixture recorded from a test's calls where no `World` was lent, by kind; the other calls
/// stay on the record.
pub(crate) trait LootVerbsExt {
    /// `LootSlot`'s rows, in call order.
    fn take_loot_picks(&mut self) -> Vec<u32>;
    /// `ConfirmLootSlot`'s rows, in call order.
    fn take_loot_confirms(&mut self) -> Vec<u32>;
    /// The last `CloseLoot`'s `noUI`, if one was made.
    fn take_loot_close(&mut self) -> Option<bool>;
    /// `GiveMasterLoot`'s (slot, candidate) pairs, in call order.
    fn take_loot_master_gives(&mut self) -> Vec<(u32, u32)>;
}

/// Take the waiting loot verbs `pick` answers for, leaving every other recorded call in its order.
fn take_loot_where<T>(
    s: &mut UiScript,
    pick: impl Fn(benilla_ui::script::LootVerb) -> Option<T>,
) -> Vec<T> {
    let mut taken = Vec::new();
    let mut rest = Vec::new();
    for call in s.take_script_calls() {
        match call {
            benilla_ui::script::ScriptCall::Loot(verb) if pick(verb).is_some() => {
                taken.extend(pick(verb));
            }
            other => rest.push(other),
        }
    }
    s.requeue_script_calls(rest);
    taken
}

impl LootVerbsExt for UiScript {
    fn take_loot_picks(&mut self) -> Vec<u32> {
        use benilla_ui::script::LootVerb;
        take_loot_where(self, |v| match v {
            LootVerb::Slot(slot) => Some(slot),
            _ => None,
        })
    }

    fn take_loot_confirms(&mut self) -> Vec<u32> {
        use benilla_ui::script::LootVerb;
        take_loot_where(self, |v| match v {
            LootVerb::Confirm(slot) => Some(slot),
            _ => None,
        })
    }

    fn take_loot_close(&mut self) -> Option<bool> {
        use benilla_ui::script::LootVerb;
        take_loot_where(self, |v| match v {
            LootVerb::Close { no_ui } => Some(no_ui),
            _ => None,
        })
        .pop()
    }

    fn take_loot_master_gives(&mut self) -> Vec<(u32, u32)> {
        use benilla_ui::script::LootVerb;
        take_loot_where(self, |v| match v {
            LootVerb::MasterGive { slot, candidate } => Some((slot, candidate)),
            _ => None,
        })
    }
}
