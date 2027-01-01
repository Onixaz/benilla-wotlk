//! The spell's packet handlers: the spell book and action bar, the cast lifecycle, cooldowns,
//! channels and spell modifiers. They reach the lifecycle state
//! ([`super::inflight`], [`super::cooldowns`], [`super::mods`]) and the windows' stores through
//! [`Lifecycle`] and [`Scene`].

use std::time::{Duration, Instant};

use benilla_formats::LearnAnnouncement;
use benilla_protocol::messages::{
    ActionButton, SpellCooldown, ACTION_BUTTONS_LOCK, ACTION_BUTTONS_SET,
    ACTION_KIND_EQUIPMENT_SET, ACTION_KIND_SPELL,
};
use bevy::prelude::*;

use super::cast_target::CastTargeting;
use super::learn_place::{self, Learner};
use super::{
    ActiveChannel, AutoRepeatActive, CastCommit, CastLadder, CooldownList, Cooldowns, PendingCast,
    QueuedMeleeSpell,
};
use crate::units::creature_anim::{CastEvent, CastEventKind, Casting, SpellGoTargets};
use crate::windows::action::{CastRefusals, PlayerActions, Spells};
use crate::windows::cast::CastBarEdge;
use crate::windows::spellbook::LearnedInTab;
use benilla_ui::frames::action::errors::UiError;

use benilla_protocol::{SessionEvent, SessionEventKind};
use bevy::ecs::system::SystemParam;

use crate::net::NetHandlerApp;
use benilla_session::net::{GuidIndex, NetCommands, ObjectStore, SelfGuid, SelfPlayer};

/// Register the spell's handlers; called from [`super::SpellPlugin`].
pub(super) fn register(app: &mut App) {
    use SessionEventKind as K;
    app.init_resource::<crate::windows::action::LastFailure>();
    app.net_handler(K::SpellBook, on_spell_book)
        .net_handler(K::ActionButtons, on_action_buttons)
        .net_handler(K::Disconnected, on_session_end)
        .net_handler(K::SpellLearned, on_spell_learned)
        .net_handler(K::SpellRemoved, on_spell_removed)
        .net_handler(K::SpellSuperceded, on_spell_superceded)
        .net_handler(K::CastResult, on_cast_result)
        .net_handler(K::SpellStart, on_spell_start)
        .net_handler(K::SpellGo, on_spell_go)
        .net_handler(K::SpellChainTargets, on_spell_chain_targets)
        .net_handler(K::SpellFailed, on_spell_failed)
        .net_handler(K::SpellDelayed, on_spell_delayed)
        .net_handler(K::CancelAutoRepeat, on_cancel_auto_repeat)
        .net_handler(K::SpellCooldowns, on_cooldown_packet)
        .net_handler(K::CooldownEvent, on_cooldown_packet)
        .net_handler(K::ClearCooldown, on_cooldown_packet)
        .net_handler(K::CooldownCheat, on_cooldown_packet)
        .net_handler(K::ModifyCooldown, on_cooldown_packet)
        .net_handler(K::ItemCooldown, on_item_cooldown)
        .net_handler(K::ChannelStart, on_channel)
        .net_handler(K::ChannelUpdate, on_channel)
        .net_handler(K::ResumeCastBar, on_resume_cast_bar)
        .net_handler(K::ResetRangedCombatTimer, on_reset_ranged_combat_timer)
        .net_handler(K::SpellModifier, on_spell_modifier);
}

/// The cast lifecycle's state and catalogs, which every handler here folds its packet into,
/// plus the windows' stores the spell packets write. The cast reply's handler takes the ladder
/// instead ([`on_cast_result`]).
#[derive(SystemParam)]
pub(crate) struct Lifecycle<'w> {
    self_guid: Res<'w, SelfGuid>,
    index: Res<'w, GuidIndex>,
    spells: Option<Res<'w, Spells>>,
    net: Res<'w, NetCommands>,
    actions: ResMut<'w, PlayerActions>,
    slots: ResMut<'w, crate::windows::action::ActionSlots>,
    /// The macros' bound spells, which the rank replace re-points (`0x5ab0f3`).
    bound: Option<ResMut<'w, crate::windows::macros::MacroBoundSpells>>,
    /// The book the update rebuilds (`0x53ca70`).
    book: ResMut<'w, crate::windows::spellbook::SpellBook>,
    summons: Res<'w, super::SummonSlots>,
    /// The companion lists the known-spell adds file into (`0x5426a5`).
    companions: ResMut<'w, crate::windows::companion::CompanionLists>,
    /// The known-spell buffer our object's init replays (`0xc9eb3c`).
    known_buffer: ResMut<'w, crate::windows::companion::KnownSpellBuffer>,
    names: Res<'w, crate::units::names::NameCache>,
    name_waits: Option<ResMut<'w, crate::units::names::NameWaits>>,
    skill_lines: Option<Res<'w, crate::windows::spellbook::SkillLines>>,
    ui: ResMut<'w, crate::ui_host::script::live::UiEvents>,
    multicast: ResMut<'w, super::multicast::MultiCastLists>,
    /// The book update's school masks, which the not-interruptible test reads.
    schools: ResMut<'w, crate::windows::cast::InterruptSchools>,
    pending: ResMut<'w, PendingCast>,
    queued_melee: ResMut<'w, QueuedMeleeSpell>,
    cooldowns: ResMut<'w, Cooldowns>,
    auto_repeat: ResMut<'w, AutoRepeatActive>,
    channel: ResMut<'w, ActiveChannel>,
    spell_mods: ResMut<'w, crate::spell::SpellModifiers>,
    pet_bar: ResMut<'w, crate::windows::pet::PetBar>,
    /// The animation call-order counter: every animation-bearing message stamps `next()`, in packet
    /// order.
    play_seq: ResMut<'w, crate::units::creature_anim::PlaySeq>,
}

impl Lifecycle<'_> {
    /// The rank replace's macro leg, `0x5aafd0(old, new)`: a bar macro bound to `old` (or the rank below `new`) re-points at `new`, synced in turn.
    fn replace_macro_rank(&mut self, old: Option<u32>, new: u32) {
        let Some(bound) = self.bound.as_deref_mut() else {
            return;
        };
        let catalog = self.spells.as_deref().map(|s| &s.catalog);
        let record = catalog.and_then(|c| Some((c, c.get(new)?)));
        let replaces = |spell: u32| match old {
            Some(old) => spell == old,
            None => record.is_some_and(|(c, r)| learn_place::is_rank_below(c, r, spell)),
        };
        if crate::windows::macros::replace_rank(&mut bound.0, &self.slots, new, replaces) {
            debug!("net: a bar macro re-pointed at spell {new}");
            self.ui.world(crate::windows::macros::sync_vm_bindings);
        }
    }

    /// The book update (`0x53ca70`): book, school masks, macro pass when `macros`, `SPELLS_CHANGED`, then `LEARNED_SPELL_IN_TAB` (`0x542d16`).
    fn update_book(&mut self, learned: &LearnedInTab, macros: bool) {
        let inputs = crate::windows::spellbook::BookInputs {
            known: &self.actions.spells,
            spells: self.spells.as_deref(),
            summons: &self.summons.0,
            skill_lines: self.skill_lines.as_deref().map(|s| &*s.catalog),
        };
        self.book
            .update(&inputs, &mut self.schools, &mut self.ui, macros);
        self.book.flash(learned, &inputs, &mut self.ui);
    }
}

/// The scene a cast lands in: the streamed units, the item store, and the animation, text and
/// loot sinks.
#[derive(SystemParam)]
pub(crate) struct Scene<'w, 's> {
    commands: Commands<'w, 's>,
    casting: Query<'w, 's, &'static Casting>,
    /// Our attack-sent guid `[+0xa20]`'s two writers: the server's attack start and our swing sent.
    attack_self: Query<
        'w,
        's,
        (
            Has<crate::units::creature_anim::Engaged>,
            Has<crate::units::creature_anim::AttackSent>,
        ),
        With<SelfPlayer>,
    >,
    /// Our swing-sent and stop flags, which the deferred start's melee enter reads.
    swing: Option<Res<'w, crate::units::creature_anim::SwingFlags>>,
    stores: Query<'w, 's, &'static mut ObjectStore>,
    items: ResMut<'w, crate::items::Items>,
    enchants: Option<Res<'w, crate::items::Enchants>>,
    loot_latch: ResMut<'w, crate::windows::loot::LootLatch>,
    cast_events: MessageWriter<'w, CastEvent>,
    go_targets: MessageWriter<'w, SpellGoTargets>,
    sheaths: MessageWriter<'w, crate::units::creature_anim::SheathRequest>,
    /// Where a GO's extra points' transports are.
    decks: Query<'w, 's, &'static GlobalTransform>,
    /// Our sent trajectory casts, whose start sets no cast state.
    local_trajectory: Option<Res<'w, crate::units::vehicle::LocalTrajectoryGos>>,
    /// The frame clock in ms (`[0xcd76ac]`), for `0x71c390`'s five-second mana rule.
    real_time: Option<Res<'w, Time<Real>>>,
}

/// `SMSG_INITIAL_SPELLS`, once at login, into the action store the UI feed reads.
fn on_spell_book(In(ev): In<SessionEvent>, mut l: Lifecycle, mut sc: Scene) {
    if let SessionEvent::SpellBook {
        spell_ids,
        cooldowns,
    } = ev
    {
        // The ranged swing time the category adjustment adds, off our own store when streamed.
        let ranged_ms = l
            .self_guid
            .0
            .and_then(|g| l.index.0.get(&g))
            .and_then(|&e| sc.stores.get(e).ok())
            .and_then(|s| s.0.unit_ranged_attack_time())
            .unwrap_or(0);
        // The buffer our object's init replays into the companion lists (`0x6df0c0`).
        l.known_buffer.0.clone_from(&spell_ids);
        spell_book(
            spell_ids,
            cooldowns,
            &mut l.actions,
            &mut l.cooldowns,
            InitialCooldownInputs {
                spells: l.spells.as_deref(),
                items: &mut sc.items,
                net: &l.net,
                mods: &l.spell_mods,
                ranged_ms,
            },
        );
        // The book load files the totems without a refill (`0x6e7fc5`).
        l.multicast.lists = Default::default();
        if let Some(spells) = l.spells.as_deref() {
            for d in l
                .actions
                .spells
                .iter()
                .filter_map(|&id| spells.catalog.get(id))
            {
                if d.in_spellbook(&l.summons.0) {
                    l.multicast.learn(d, &spells.catalog);
                }
            }
        }
    }
    // The load passes the registrar with its live flag clear, which skips the book update
    // (`0x542cc8`); our object's init runs it (`0x6e7fdb`).
}

fn on_action_buttons(In(ev): In<SessionEvent>, mut l: Lifecycle) {
    if let SessionEvent::ActionButtons { state, buttons } = ev {
        let player = l.self_guid.0.is_some_and(|g| l.index.0.contains_key(&g));
        let bar = (&*l.actions, &mut *l.slots);
        action_buttons(state, buttons, player, bar, &l.net, &mut l.ui);
    }
}

/// Every session end returns to glue, whose next world entry zeroes the bar (`0x5a79d0`, via
/// `0x52b550` from `0x405540`) before the login goes out; the lock lives on the player object.
fn on_session_end(
    In(ev): In<SessionEvent>,
    mut slots: ResMut<crate::windows::action::ActionSlots>,
    last_failure: Option<ResMut<crate::windows::action::LastFailure>>,
) {
    if let SessionEvent::Disconnected { .. } = ev {
        clear_bar(&mut slots);
        // The same entry's spell init zeroes the failure repeat's kept spell and resets the
        // auto-ranged reason (`0x742a5c` -> `0x8102f9`, `0x8102ef`).
        if let Some(mut last) = last_failure {
            last.clear_spell();
            last.clear_auto_ranged_reason();
        }
    }
}

/// The bar and its lock emptied without a send; the stored table stays (`0xad9f6c` is only
/// overwritten).
fn clear_bar(actions: &mut crate::windows::action::ActionSlots) {
    if !actions.buttons.is_empty() {
        actions.buttons.clear();
        actions.dirty = true;
    }
    actions.locked = false;
}

fn on_spell_learned(
    In(ev): In<SessionEvent>,
    mut l: Lifecycle,
    stores: Query<&ObjectStore>,
    mut commands: Commands,
) {
    refill_in_turn(&mut commands);
    if let SessionEvent::SpellLearned { spell_id } = ev {
        // `0x4d4db0` on the active player (`0x10`): our own player, once its object has streamed.
        let me = our_store(&l, &stores);
        let learner = me.map(|store| Learner {
            level: store.0.unit_level().unwrap_or(0),
            class: store.0.unit_class().unwrap_or(0),
            form: store.0.unit_shapeshift_form(),
        });
        let mut flash = LearnedInTab::default();
        // A live learn's rank replace (`0x6e7b46`): a bar macro bound to the rank below follows.
        if learner.is_some() {
            l.replace_macro_rank(None, spell_id);
        }
        // The rank replace signals each slot at its write (`0x5aae80`); the first-rank placement waits for the book.
        let place = learned_spell(
            spell_id,
            (&mut l.actions, &mut l.slots),
            l.spells.as_deref(),
            &mut *l.ui,
            &mut flash,
            learner,
            &l.net,
            &l.summons.0,
        );
        // The registrar's stance and reactive lists (`0x542647`), past which a live learn signals
        // `UPDATE_SHAPESHIFT_FORMS`.
        if learner.is_some() {
            use crate::windows::action::usable_cache::{edit_step, ListEdit};
            l.ui.world(edit_step(ListEdit::Learn {
                spell: spell_id,
                replaces: None,
            }));
            // Past the registrar our player's add files a recipe and rebuilds whole (`0x6e7b52`, then `0x6e7c1a`).
            if is_recipe(l.spells.as_deref(), spell_id) {
                l.ui.world(move |w| crate::windows::tradeskill::recipe_learned(w, spell_id));
            }
        }
        // The totem lists, and a live learn's refill (`0x542d33`, `0x542df1`).
        let display = l
            .spells
            .as_deref()
            .and_then(|s| Some((s, s.catalog.get(spell_id)?)));
        if let Some((spells, d)) = display.filter(|(_, d)| d.in_spellbook(&l.summons.0)) {
            let changed = l.multicast.learn(d, &spells.catalog);
            if learner.is_some() && (changed || super::multicast::CALL_SPELLS.contains(&spell_id)) {
                l.multicast.refill_due = true;
            }
        }
        // The registrar names the spell ahead of its companion and unbooked exits (`0x542699`); before our object exists the init's book update does.
        if let Some(spells) = l.spells.as_deref().filter(|_| me.is_some()) {
            l.book
                .name_unlisted(spell_id, spells, &l.summons.0, &mut l.ui);
        }
        // The add's companion arm, its line and `COMPANION_LEARNED` (`0x5426a5`); before our object exists the spell waits in the buffer its init replays (`0x6e7de0`).
        match me.map(|me| race_class_of(&me.0)) {
            Some(me) => companion_add(&mut l, me, spell_id),
            None => l.known_buffer.0.push(spell_id),
        }
        // A live learn's book update, tab flash and tutorial at its step, then the placement (`0x542cbf`-`0x542d1d`, `0x542de3`).
        if !flash.0.is_empty() {
            l.update_book(&flash, true);
            l.ui.world(|w| crate::windows::tutorial::trigger_at_step(w, LEARN_TUTORIAL));
        }
        if let Some(page) = place {
            l.ui.world(move |world| learn_place_step(world, spell_id, page));
        }
    }
}

/// Whether the spell's row carries `SPELL_ATTR_IS_TRADESKILL` (`0x6e7bdb`).
fn is_recipe(spells: Option<&Spells>, spell_id: u32) -> bool {
    spells
        .and_then(|s| s.catalog.get(spell_id))
        .is_some_and(|d| d.attributes & benilla_formats::SPELL_ATTR_IS_TRADESKILL != 0)
}

/// The tutorial a live learn into a tab raises after its flash (`0x542d1b`).
const LEARN_TUTORIAL: u32 = 0x27;

/// A live learn's first-rank placement on `page`'s first empty button, after the book's listeners: the spell through the cursor and `PlaceAction` (`0x542dc0`-`0x542de3`).
fn learn_place_step(world: &mut World, spell_id: u32, page: u8) {
    let Some(slot) = world
        .get_resource::<crate::windows::action::ActionSlots>()
        .and_then(|bar| learn_place::first_empty_slot(bar, page))
    else {
        return;
    };
    let icon = world
        .get_resource::<Spells>()
        .and_then(|s| s.catalog.get(spell_id)?.icon.clone());
    info!("net: learned spell {spell_id} placed on bar slot {slot} (page {page})");
    crate::ui_host::script::live::with_live_world(world, |script| {
        script.place_learned_spell(spell_id, icon, u32::from(slot) + 1);
    });
}

fn on_spell_removed(In(ev): In<SessionEvent>, mut l: Lifecycle, commands: Commands) {
    let SessionEvent::SpellRemoved { spell_id } = ev else {
        return;
    };
    let recipe = our_object_exists(&l) && is_recipe(l.spells.as_deref(), spell_id);
    if recipe {
        // Our player's removal (`0x6e7878` -> `0x6e71d0`) rebuilds a recipe's list (`0x6e72e6`) before the book removal (`0x6e7361`), so its listeners still find the recipe in the known list.
        l.ui.world(move |w| crate::windows::tradeskill::recipe_removed(w, spell_id));
        l.ui.world(move |w| {
            if let Err(e) = w.run_system_cached_with(spell_removed, spell_id) {
                error!("net: the spell removal did not run: {e}");
            }
        });
    } else {
        spell_removed(In(spell_id), l, commands);
    }
}

/// The book's side of `SMSG_REMOVED_SPELL`, from the known-spell removal (`0x6e7361` -> `0x53fad0`) on.
fn spell_removed(In(spell_id): In<u32>, mut l: Lifecycle, mut commands: Commands) {
    refill_in_turn(&mut commands);
    // The known-spell removal drops a companion from its list (`0x53fad0`); before our object exists it zeroes the buffer's entry (`0x6e7888`).
    let exists = our_object_exists(&l);
    if !exists {
        l.known_buffer.0.retain(|&s| s != spell_id);
    } else {
        companion_remove(&mut l, spell_id);
    }
    // The removal's first argument: whether the spell was in the known list (`0x53fbe2`).
    let held = l.actions.spells.contains(&spell_id);
    removed_spell(spell_id, &mut l.actions, l.spells.as_deref(), &mut *l.ui);
    unlearn_totem(&mut l.multicast, spell_id);
    // The plain unlearn drops its stance entry (`0x53fe44`, notify clear, `0x6e7361`).
    if exists {
        use crate::windows::action::usable_cache::{edit_step, ListEdit};
        l.ui.world(edit_step(ListEdit::Remove(spell_id)));
    }
    // The removal ends in the book update, a spell it held or not (`0x5401b8`), then the bar's
    // spell removal (`0x6e7367` -> `0x5aab90`) and cursor spell drop (`0x6e738d`-`0x6e7396`).
    if exists {
        l.update_book(&LearnedInTab::default(), held);
        l.ui.world(move |world| crate::windows::action::slots::remove_spell(world, spell_id));
        // The drop's clear plays its sound, a verb that needs the `World` lent.
        l.ui.write(move |script| script.drop_cursor_spell(spell_id));
    }
}

/// The companion arm of a known-spell removal (`0x53fad0`); the lists are borrowed only for a spell they hold, so another removal leaves them unchanged.
fn companion_remove(l: &mut Lifecycle, spell_id: u32) {
    let Some(spells) = l.spells.as_deref() else {
        return;
    };
    let companion = spells
        .catalog
        .get(spell_id)
        .and_then(|d| d.companion_kind(&l.summons.0))
        .is_some();
    if !companion && !l.companions.random_pool().contains(&spell_id) {
        return;
    }
    let mut cx = crate::windows::companion::CompanionCx {
        catalog: &spells.catalog,
        summons: &l.summons.0,
        names: &l.names,
        name_waits: None,
        commands: &l.net,
        ui: &mut l.ui,
    };
    crate::windows::companion::remove_known(&mut l.companions, spell_id, &mut cx);
}

/// Whether the object manager holds our object, from its create on (`0x6e7840`), not from the frame's tag.
fn our_object_exists(l: &Lifecycle) -> bool {
    l.self_guid.0.is_some_and(|g| l.index.0.contains_key(&g))
}

/// Our object's fields, held from its create on (`0x6e7d60`).
fn our_store<'a>(l: &Lifecycle, stores: &'a Query<&ObjectStore>) -> Option<&'a ObjectStore> {
    let e = l.self_guid.0.and_then(|g| l.index.0.get(&g))?;
    stores.get(*e).ok()
}

/// Our race and class off our fields.
fn race_class_of(f: &benilla_protocol::ObjectFields) -> (u8, u8) {
    (f.unit_race().unwrap_or(0), f.unit_class().unwrap_or(0))
}

/// The companion arm of a live known-spell add (`0x5426a5`); `(race, class)` are ours, which the pool's skill line lookup reads (`0x6e7b00`).
fn companion_add(l: &mut Lifecycle, (race, class): (u8, u8), spell_id: u32) {
    let Some(spells) = l.spells.as_deref() else {
        return;
    };
    let line = l
        .skill_lines
        .as_deref()
        .and_then(|s| s.catalog.spell_to_line(spell_id, race, class));
    // Borrowed only for a companion or a pool spell, so another learn leaves the lists unchanged.
    let companion = spells
        .catalog
        .get(spell_id)
        .and_then(|d| d.companion_kind(&l.summons.0))
        .is_some();
    if !companion && line != Some(crate::windows::companion::SKILL_LINE_COMPANIONS) {
        return;
    }
    let mut cx = crate::windows::companion::CompanionCx {
        catalog: &spells.catalog,
        summons: &l.summons.0,
        names: &l.names,
        name_waits: l.name_waits.as_deref_mut(),
        commands: &l.net,
        ui: &mut l.ui,
    };
    if let Some(id) =
        crate::windows::companion::add_known(&mut l.companions, spell_id, true, line, &mut cx)
    {
        // The companion add's tutorial at its step (`0x542751`).
        crate::windows::tutorial::queue_trigger(&mut l.ui, id);
    }
}

/// Run the totem bar's refill once the calling handler's commands apply, when the handler made one
/// due: a learn or unlearn refills inside its handler (`0x542df1`, `0x53ff4f`). Queued first, it
/// still runs after the handler's own writes, which apply before its queued commands.
fn refill_in_turn(commands: &mut Commands) {
    commands.queue(super::multicast::refill_if_due);
}

/// The unlearn's totem sweep (`0x53fe57`); an emptied list or a call spell refills (`0x53ff4f`).
fn unlearn_totem(lists: &mut super::multicast::MultiCastLists, spell_id: u32) {
    if lists.unlearn(spell_id) || super::multicast::CALL_SPELLS.contains(&spell_id) {
        lists.refill_due = true;
    }
}

fn on_spell_superceded(
    In(ev): In<SessionEvent>,
    mut l: Lifecycle,
    stores: Query<&ObjectStore>,
    mut commands: Commands,
) {
    refill_in_turn(&mut commands);
    if let SessionEvent::SpellSuperceded {
        old_spell_id,
        new_spell_id,
    } = ev
    {
        // The rank replace runs first, streamed or not (`0x6e7e46`): a bar macro on the old rank follows.
        l.replace_macro_rank(Some(old_spell_id), new_spell_id);
        // Before our object exists the pair edits the buffer: the old entry renamed (`0x6e7ed1`), else the new one appended (`0x6e7f36`); after, the removal then the registrar with notify set run their companion arms (`0x542eba`, `0x542ec6`), each ending in a book update (`0x5401b8`, `0x542cd4`).
        let me = our_store(&l, &stores).map(|me| race_class_of(&me.0));
        match me {
            Some(me) => {
                companion_remove(&mut l, old_spell_id);
                let held = l.actions.spells.remove(&old_spell_id);
                l.update_book(&LearnedInTab::default(), held);
                // The registrar's language case (`0x542ec6` -> `0x5420ec`).
                crate::windows::unit::player::language_learned(
                    &mut *l.ui,
                    l.spells.as_deref(),
                    new_spell_id,
                );
                companion_add(&mut l, me, new_spell_id);
            }
            None => {
                // The rest of the pair before our object (removal, book update, flash) is #1646.
                // The pair's registrar runs before the stream check (`0x6e7e53`), so its language case signals too (`0x5420ec`).
                crate::windows::unit::player::language_learned(
                    &mut *l.ui,
                    l.spells.as_deref(),
                    new_spell_id,
                );
                let buffer = &mut l.known_buffer.0;
                match buffer.iter_mut().find(|s| **s == old_spell_id) {
                    Some(s) => *s = new_spell_id,
                    None => buffer.push(new_spell_id),
                }
            }
        }
        let mut flash = LearnedInTab::default();
        superceded_spell(
            old_spell_id,
            new_spell_id,
            &mut l.actions,
            l.spells.as_deref(),
            &mut *l.ui,
            &mut flash,
        );
        // The pair is unlearn then a live learn (`0x542eb0`).
        unlearn_totem(&mut l.multicast, old_spell_id);
        let display = l
            .spells
            .as_deref()
            .and_then(|s| Some((s, s.catalog.get(new_spell_id)?)));
        if let Some((spells, d)) = display.filter(|(_, d)| d.in_spellbook(&l.summons.0)) {
            if l.multicast.learn(d, &spells.catalog) {
                l.multicast.refill_due = true;
            }
        }
        if me.is_some() {
            // The removal kept the old rank's stance entry (notify set, `0x542eb7`); the registrar
            // replaces it in place (`0x54252d`).
            use crate::windows::action::usable_cache::{edit_step, ListEdit};
            l.ui.world(edit_step(ListEdit::Learn {
                spell: new_spell_id,
                replaces: Some(old_spell_id),
            }));
            // The registrar returns before its book update for a hidden spell or a recipe (`0x54265c`, `0x542692`).
            let hidden_or_recipe = l
                .spells
                .as_deref()
                .and_then(|s| s.catalog.get(new_spell_id))
                .is_some_and(|d| {
                    d.attributes & (ATTR_DO_NOT_DISPLAY | benilla_formats::SPELL_ATTR_IS_TRADESKILL)
                        != 0
                });
            if !hidden_or_recipe {
                l.update_book(&flash, true);
            }
            // Then our player's removal (`0x6e7e81`): the list rebuilds (`0x6e72e6`), then the book update (`0x6e7361`; bar and cursor legs #1351).
            l.ui.world(move |w| crate::windows::tradeskill::recipe_removed(w, old_spell_id));
            l.update_book(&LearnedInTab::default(), false);
            // Then our player's add (`0x6e7e92`): a recipe joins its array and rebuilds (`0x6e7c1a`).
            l.ui.world(move |w| crate::windows::tradeskill::recipe_learned(w, new_spell_id));
        }
    }
}

/// What the cast-result handler reaches beyond the ladder.
#[derive(SystemParam)]
pub(crate) struct Reply<'w, 's> {
    ui: ResMut<'w, crate::ui_host::script::live::UiEvents>,
    self_guid: Res<'w, SelfGuid>,
    index: Res<'w, GuidIndex>,
    casting: Query<'w, 's, &'static Casting>,
    cast_events: MessageWriter<'w, CastEvent>,
    play_seq: ResMut<'w, crate::units::creature_anim::PlaySeq>,
}

/// The cast-failed handler (`0x808200`): its line, its cast's end, then its finish ([`finish_ours`]), whose `modalNextSpell` chain goes out before the next packet.
fn on_cast_result(In(ev): In<SessionEvent>, mut ladder: CastLadder, mut r: Reply) {
    if let SessionEvent::CastResult {
        cast_count,
        spell_id,
        success,
        reason,
        arg,
        arg2,
        wire_reason,
    } = ev
    {
        use crate::windows::action::signals::{cooldown_site, spellbook, Tail};
        let row = ladder
            .spells
            .as_deref()
            .and_then(|s| s.catalog.get(spell_id));
        let on_event = row.is_some_and(|d| d.cooldown_on_event());
        // The failure routine's error mapping (`0x808341`): a not-ready refusal with no argument
        // releases an on-hold record, then signals (`0x807f6b`-`0x807fa4`).
        let category = row.map_or(0, |d| d.category);
        let not_ready_hold = !success
            && reason == Some(0x3c)
            && arg.unwrap_or(0) == 0
            && ladder
                .cooldowns
                .as_ref()
                .has_on_hold_record(spell_id, 0, category);
        if not_ready_hold {
            ladder.cooldowns.clear_spell(spell_id);
        }
        // Its start cooldown clear signals when a record matched (`0x80476d`); DONT_REPORT
        // returns before it.
        let start_cleared =
            !success && reason != Some(0x17) && ladder.cooldowns.has_spell(spell_id);
        // The routine's auto-repeat cancel (`0x8082d3`, `0x8083c6`), signalled in its place below.
        let mut cancels: Vec<&'static str> = Vec::new();
        // The pending record's caster, an item use's item (`0x809bb1` -> `0x8051d0`, `0x80624d`).
        let item = ladder
            .pending
            .find(spell_id, cast_count)
            .map(|rec| rec.caster)
            .filter(|&c| c != 0 && Some(c) != r.self_guid.0);
        if !success {
            if let Some(reason) = reason {
                let state = crate::windows::action::RepeatState {
                    repeat: ladder.auto_repeat.0,
                    ranged: ladder.auto_repeat.1,
                };
                r.ui.world(move |world| {
                    crate::windows::action::cancel_repeat_on_refusal(
                        world,
                        spell_id,
                        reason,
                        state,
                        true,
                        false,
                        Some((spell_id, cast_count)),
                    );
                });
            }
        }
        cast_result(
            (spell_id, cast_count, wire_reason.unwrap_or(0)),
            success,
            reason,
            &mut ladder.ecs,
            &r.self_guid,
            &r.index,
            &r.casting,
            &mut r.cast_events,
            ladder.pending.as_mut(),
            ladder.queued_melee.as_mut(),
            ladder.cooldowns.as_mut(),
            ladder.auto_repeat.as_mut(),
            ladder.spells.as_deref(),
            &ladder.commands,
            r.play_seq.next(),
            &mut cancels,
            false,
            false,
        );
        // The routine's signals in its order: the hold's release, the auto-repeat cancel, the
        // start cooldown's clear, then the cast's end through `0x7fecc0` and its finish's
        // selection update (`0x808b7f`, `0x8055f9`, `0x8054f0`).
        if not_ready_hold {
            cooldown_site(&mut r.ui, true, Tail::Bags);
        }
        for event in cancels {
            r.ui.fire(event, Vec::new());
        }
        if start_cleared {
            spellbook(&mut r.ui);
        }
        if let (false, Some(me)) = (success, r.self_guid.0) {
            end_our_tracking(
                &mut r.ui,
                (me, spell_id, cast_count),
                &r.self_guid,
                &r.index,
                &r.casting,
                false,
            );
        }
        // The red line, independent of the bar: a pre-start failure still shows it, after the
        // routine's cancel and before the cast's end (`0x808aa5`, `0x808b00`, then `0x808b75`).
        // `0x17` DONT_REPORT shows nothing. `SMSG_CAST_FAILED` is addressed to the caster, and this
        // handler is ours.
        let failed_ours = !success && reason.is_some() && r.self_guid.0.is_some();
        if let (false, Some(reason)) = (success, reason) {
            let fail = crate::windows::action::CastFail {
                arg,
                arg2,
                item,
                ..crate::windows::action::CastFail::local(spell_id, reason)
            };
            match (reason, r.self_guid.0) {
                (0x17, Some(caster)) => {
                    r.ui.world(move |world| {
                        crate::windows::action::note_dont_report(world, spell_id, reason);
                    });
                    r.ui.cast_edge(CastBarEdge::Failed {
                        caster,
                        spell_id,
                        cast_count,
                        reason,
                    });
                }
                (0x17, None) => {}
                // The line, then the end, on `DONT_REPORT` after a silent exit (`0x8086ff`).
                (_, Some(caster)) => r.ui.world(move |world| {
                    crate::windows::action::play_refusal_fizzle(world, spell_id);
                    crate::windows::action::refuse_then_end(world, fail, caster, cast_count);
                }),
                (_, None) => r.ui.refuse(fail),
            }
        }
        // The failure routine's finish after the line's and the end's listeners (`0x808b7f` -> `0x8054f0`).
        finish_ours(
            &mut r.ui,
            spell_id,
            cast_count,
            failed_ours && cast_count != 0,
            None,
        );
        // Past the routine, a failure other than not-ready of a cooldown-on-event spell drops its on-hold record, then signals (`0x809bd5`-`0x809c05`).
        if !success && reason != Some(0x3c) && on_event {
            cooldown_site(&mut r.ui, true, Tail::Bags);
        }
    }
}

/// What [`next_of`] (`0x80551e`-`0x80559f`) does when a finished cast has a non-zero
/// `modalNextSpell`: equals `0x6d71e0` -> press the attack icon if idle and
/// uncharmed (`0x805536`-`0x805585`), else cast the chained spell (`0x805587`-`0x80559a`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChainAction {
    AttackIcon,
    Cast(u32),
}

/// The finish's steps (`0x8054f0`): the `modalNextSpell` chain's action (`0x80551e`-`0x80559a`)
/// at `target` (`0x805587`-`0x805595`, 0 = the selection) with `unit` casting it (`0x80558d`),
/// the record's release when named (`0x8055a2`), then the selection update when `select`
/// (`0x8055b5`).
fn finish_steps(
    world: &mut World,
    action: Option<ChainAction>,
    unit: Option<u64>,
    target: u64,
    release: Option<(u32, u8)>,
    select: bool,
) {
    use crate::net::handlers::step;
    match action {
        Some(ChainAction::AttackIcon) => chain_attack_icon(world),
        Some(ChainAction::Cast(next)) => {
            step(world, send_chained, (next, unit, target));
        }
        None => {}
    }
    if let Some((spell_id, cast_count)) = release {
        step(world, release_ours, (spell_id, cast_count));
    }
    if select {
        step(world, select_now, ());
    }
}

/// Our cast's finish (`0x8054f0`), each call a step: the `modalNextSpell` chain (`0x80551e`-`0x80559f`)
/// at the held record's target (`0x805587`-`0x805595`), then the record's release (`0x8055a2`),
/// then the selection update when `select` (`0x8055b5`).
/// `unit` names our controlled pet or vehicle when it cast: the chained spell goes out with that
/// unit as caster (`0x805599`), the player's otherwise.
fn finish_ours(
    ui: &mut crate::ui_host::script::live::UiEvents,
    spell_id: u32,
    cast_count: u8,
    select: bool,
    unit: Option<u64>,
) {
    use crate::net::handlers::step;
    ui.world(move |world| {
        let chained = step(world, modal_chain, (spell_id, cast_count)).flatten();
        let (action, target) = chained.map_or((None, 0), |c| (Some(c.action), c.target));
        finish_steps(
            world,
            action,
            unit,
            target,
            Some((spell_id, cast_count)),
            select,
        );
    });
}

/// A refused cast's finish (`0x8054f0`): the chain at the held record's target (`0x805587`-`0x805595`)
/// with `unit` casting it (`0x80558d`), the record's release (`0x8055a2`), then the selection
/// update (`0x8055b5`) when the count is nonzero (`0x8055ab`), behind the caster gate
/// (`0x805501`-`0x805518`). The record's caster must resolve to a unit (`0x808b5e`); a missing one
/// skips the finish.
pub(crate) fn finish_refused(world: &mut World, finish: super::RefusalFinish) {
    use crate::net::handlers::step;
    let super::RefusalFinish {
        spell_id,
        cast_count,
        caster,
        unit,
        gate,
        target,
    } = finish;
    if !crate::windows::action::refusal_unit_present(world, caster) {
        return;
    }
    let action = if gate {
        step(world, chain_action, spell_id).flatten()
    } else {
        None
    };
    finish_steps(
        world,
        action,
        unit,
        target,
        Some((spell_id, cast_count)),
        gate && cast_count != 0,
    );
}

/// The refused record's `modalNextSpell` action (`0x80551e`-`0x805536`): the record is held, so
/// only the spell's column 38 and the modal spell `0x6d71e0` decide it.
fn chain_action(
    In(spell_id): In<u32>,
    spells: Option<Res<Spells>>,
    modal: crate::spell::auto_combat::ModalNextSpell,
) -> Option<ChainAction> {
    next_of(spells.as_deref(), modal.get(), spell_id)
}

/// The finish's chain test (`0x80551e`-`0x805536`): our record still held names a spell whose
/// column 38 is non-zero; compares against the modal spell `0x6d71e0` answers, and keeps the
/// record's target guid (`[record+0x30]`).
fn modal_chain(
    In((spell_id, cast_count)): In<(u32, u8)>,
    pending: Res<PendingCast>,
    spells: Option<Res<Spells>>,
    modal: crate::spell::auto_combat::ModalNextSpell,
) -> Option<Chained> {
    let action = chain_of(
        &pending,
        spells.as_deref(),
        modal.get(),
        spell_id,
        cast_count,
    )?;
    let target = pending.find(spell_id, cast_count).map_or(0, |r| r.target);
    Some(Chained { action, target })
}

/// The chain test's outcome: the action and the held record's target guid (`[record+0x30]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chained {
    action: ChainAction,
    target: u64,
}

/// [`modal_chain`]'s read: the chained action of `spell_id`'s held record, if any.
fn chain_of(
    pending: &PendingCast,
    spells: Option<&Spells>,
    modal: Option<u32>,
    spell_id: u32,
    cast_count: u8,
) -> Option<ChainAction> {
    pending.find(spell_id, cast_count)?;
    next_of(spells, modal, spell_id)
}

/// The chain test on a held record of `spell_id` (`0x80551e`-`0x805536`): its column 38, compared
/// against `0x6d71e0`.
fn next_of(spells: Option<&Spells>, modal: Option<u32>, spell_id: u32) -> Option<ChainAction> {
    let next = spells?.catalog.get(spell_id)?.modal_next_spell;
    if next == 0 {
        return None;
    }
    if Some(next) == modal {
        Some(ChainAction::AttackIcon)
    } else {
        Some(ChainAction::Cast(next))
    }
}

/// `0x805538`-`0x805585`: when the chained spell equals `0x6d71e0`, press the attack icon on the
/// selection if the active player exists, is not in auto-ranged mode (`[+0x1858] & 2 == 0`), is
/// not attacking (`0x71af90`), and is not charmed (`UNIT_FIELD_CHARMEDBY == 0`).
fn chain_attack_icon(world: &mut World) {
    type ChainSelf<'a> = (
        &'a benilla_session::net::ObjectStore,
        Has<crate::units::creature_anim::Engaged>,
        Has<crate::units::creature_anim::AttackSent>,
    );
    let ok = world
        .run_system_cached(
            |me: Query<ChainSelf, With<SelfPlayer>>,
             mode: Option<Res<crate::spell::auto_combat::CombatModeFlags>>| {
                let Ok((store, engaged, sent)) = me.single() else {
                    return false;
                };
                let auto = mode.as_deref().is_some_and(|m| m.auto());
                let attacking = engaged || sent;
                let charmed = store.0.unit_charmed_by().unwrap_or(0) != 0;
                !auto && !attacking && !charmed
            },
        )
        .unwrap_or(false);
    if ok {
        crate::windows::action::attack_icon_in_world(world, None);
    }
}

/// A stopped targeting cursor's finish (`0x806366` -> `0x8054f0`), each call a step: the chain (`0x80551e`-`0x80559f`) on the cursor's record, held to the stop and never bound to a target yet (`[record+0x30]` is 0), cast by `unit` when not the active player (`0x80635d`, `0x80558d`), then the selection update (`0x8055b5`).
pub(crate) fn finish_stopped_cursor(world: &mut World, spell_id: u32, unit: Option<u64>) {
    use crate::net::handlers::step;
    let action = step(world, cursor_chain, spell_id).flatten();
    finish_steps(world, action, unit, 0, None, true);
}

fn cursor_chain(
    In(spell_id): In<u32>,
    spells: Option<Res<Spells>>,
    modal: crate::spell::auto_combat::ModalNextSpell,
) -> Option<ChainAction> {
    next_of(spells.as_deref(), modal.get(), spell_id)
}

/// The finish's selection update (`0x8055b5`).
fn select_now(mut ui: ResMut<crate::ui_host::script::live::UiEvents>) {
    crate::windows::action::signals::selection(&mut ui);
}

/// The `modalNextSpell` chain's send at the held record's target (`0x805587`-`0x805595`), the selection when it is 0 (`0x80cb42`-`0x80cb4e`), through every rung a press takes; its `UNIT_SPELLCAST_SENT` in the handler's turn (`0x80b556`). With `unit`, our controlled
/// pet or vehicle casts it, as the finish passes its casting unit to the cast entry (`0x805599`).
fn send_chained(
    In((next, unit, target)): In<(u32, Option<u64>, u64)>,
    mut ladder: CastLadder,
    targeting: CastTargeting,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    if let Some(unit) = unit {
        let owner_casts =
            super::owner_casts(ladder.spells.as_ref().and_then(|s| s.catalog.get(next)));
        let target = (target != 0).then_some(target);
        let ctx = targeting.pet_context(unit, target, owner_casts);
        ladder.send_pet(next, &ctx, unit);
    } else {
        let ctx = if target != 0 {
            targeting.context_at(super::cast_target::Aim::Unit(Some(target)))
        } else {
            targeting.context()
        };
        ladder.send_chained(next, &ctx, CastCommit::Spell);
    }
    ladder.press.defer(&mut ui);
}

fn on_spell_start(In(ev): In<SessionEvent>, mut l: Lifecycle, mut sc: Scene) {
    if let SessionEvent::SpellStart {
        caster,
        cast_count,
        spell_id,
        cast_flags,
        cast_time_ms,
        target,
        target_mask,
        power,
        ammo_display_id,
        immunities,
    } = ev
    {
        if let (Some(power), Some(d)) = (
            power,
            l.spells.as_deref().and_then(|s| s.catalog.get(spell_id)),
        ) {
            crate::windows::unit::apply_cast_power(
                caster,
                d,
                power,
                false,
                0,
                &l.index,
                &mut sc.stores,
                l.self_guid.0,
                &mut l.ui,
            );
        }
        let controlled_pet = is_controlled_unit(caster, &l.self_guid, &l.index, &sc.stores);
        spell_start(
            caster,
            cast_count,
            spell_id,
            cast_flags,
            cast_time_ms,
            target,
            target_mask,
            ammo_display_id,
            immunities,
            &mut sc.commands,
            &l.index,
            &sc.casting,
            &mut sc.cast_events,
            &l.self_guid,
            controlled_pet,
            &mut l.ui,
            l.spells.as_deref(),
            sc.local_trajectory.as_deref(),
            l.play_seq.next(),
        );
    }
}

/// The loot state our own cast arms the auto-loot flag in.
#[derive(SystemParam)]
struct SpellGoLoot<'w> {
    loot: ResMut<'w, crate::windows::loot::LootState>,
    cfg: Res<'w, crate::windows::loot::LootConfig>,
    script: Option<NonSend<'w, benilla_ui::script::UiScript>>,
}

fn on_spell_go(In(ev): In<SessionEvent>, mut l: Lifecycle, mut sc: Scene, mut arm: SpellGoLoot) {
    if !matches!(ev, SessionEvent::SpellGo { .. }) {
        return;
    }
    on_spell_go_inner(ev, &mut l, &mut sc, &mut arm);
}

fn on_spell_go_inner(ev: SessionEvent, l: &mut Lifecycle, sc: &mut Scene, arm: &mut SpellGoLoot) {
    if let SessionEvent::SpellGo {
        caster,
        cast_count,
        spell_id,
        cast_flags,
        server_time,
        hits,
        misses,
        target,
        go_target,
        target_mask,
        src,
        dest,
        power,
        ammo,
        item_caster,
        trajectory,
        reflects,
        points,
        ..
    } = ev
    {
        // A point on a transport not here is dropped; the rest keep their place now (`0x80e559`).
        let points = points
            .into_iter()
            .filter_map(|(p, deck)| {
                let at = benilla_assets::coords::wow_to_bevy(p);
                if deck == 0 {
                    return Some(crate::units::entities::DeckPoint {
                        at,
                        deck: None,
                        world: at,
                    });
                }
                let e = *l.index.0.get(&deck)?;
                let world = crate::units::entities::deck_place(at, sc.decks.get(e).ok()?);
                Some(crate::units::entities::DeckPoint {
                    at,
                    deck: Some(e),
                    world,
                })
            })
            .collect();
        let deck = |guid: u64| {
            let e = *l.index.0.get(&guid)?;
            Some((e, *sc.decks.get(e).ok()?))
        };
        let wire = dest;
        let src = src.map(|(p, t)| resolve_point(p, t, deck));
        let dest = dest.map(|(p, t)| resolve_point(p, t, deck));
        // A source or dest on a transport not here ends the GO at its release (`0x80e647`).
        let here = !matches!(src, Some(None)) && !matches!(dest, Some(None));
        if here {
            if let (Some(power), Some(d)) = (
                power,
                l.spells.as_deref().and_then(|s| s.catalog.get(spell_id)),
            ) {
                let frame_ms = sc
                    .real_time
                    .as_deref()
                    .map_or(0, |t| t.elapsed().as_millis() as u32);
                crate::windows::unit::apply_cast_power(
                    caster,
                    d,
                    power,
                    true,
                    frame_ms,
                    &l.index,
                    &mut sc.stores,
                    l.self_guid.0,
                    &mut l.ui,
                );
            }
        }
        if benilla_assets::trace::enabled_for("dfx") {
            benilla_assets::trace::line(
                "dfx",
                &format!("go spell={spell_id} wire={wire:?} dest={dest:?} here={here}"),
            );
        }
        let attacking = sc.attack_self.single().is_ok_and(|(e, sent)| e || sent);
        let seen = sc.swing.as_deref().copied().unwrap_or_default();
        spell_go(
            caster,
            cast_count,
            spell_id,
            cast_flags,
            server_time,
            hits,
            misses,
            reflects,
            target,
            go_target,
            (target_mask, src.flatten(), dest.flatten(), points, here),
            ammo.map(
                |(display_id, inventory_type)| crate::units::creature_anim::ItemModel {
                    display_id,
                    inventory_type,
                },
            ),
            item_caster,
            trajectory,
            &mut sc.commands,
            &l.index,
            &sc.casting,
            &mut sc.cast_events,
            &mut sc.go_targets,
            &l.self_guid,
            &sc.stores,
            &mut l.ui,
            &mut l.pending,
            &mut l.queued_melee,
            &mut sc.loot_latch,
            (
                &mut l.cooldowns,
                l.spells.as_deref(),
                (&mut sc.items, sc.enchants.as_deref()),
                &l.net,
                &mut l.pet_bar,
                &l.spell_mods,
            ),
            (&mut l.auto_repeat, &mut sc.sheaths, (attacking, seen)),
            l.play_seq.next(),
        );
        // After the chest arm, the effect loop arms the auto-loot flag (`0x80f780`).
        let display = l.spells.as_deref().and_then(|s| s.catalog.get(spell_id));
        if let (true, Some(d)) = (l.self_guid.0 == Some(caster), display) {
            let closed = crate::windows::loot::arm_on_spell_go(
                &d.effects,
                &mut arm.loot,
                &arm.cfg,
                arm.script.as_deref(),
                &mut sc.loot_latch,
                &l.net,
                &mut *l.ui,
            );
            crate::windows::loot::deselect_dead_in_turn(&mut l.ui, closed);
        }
    }
}

fn on_spell_chain_targets(In(ev): In<SessionEvent>, l: Lifecycle, mut sc: Scene) {
    if let SessionEvent::SpellChainTargets {
        caster,
        spell_id,
        targets,
    } = ev
    {
        spell_chain_targets(caster, spell_id, targets, &mut sc.commands, &l.index);
    }
}

fn on_spell_failed(
    In(ev): In<SessionEvent>,
    mut l: Lifecycle,
    mut sc: Scene,
    mut sounds: MessageWriter<benilla_session::net::ServerSoundMessage>,
) {
    if let SessionEvent::SpellFailed {
        other,
        caster,
        cast_count,
        spell_id,
        reason,
        wire_reason,
    } = ev
    {
        if !other {
            spell_failure(
                caster,
                spell_id,
                reason,
                l.spells.as_deref(),
                &l.index,
                &l.self_guid,
                &mut l.auto_repeat,
                &mut sc.commands,
                &l.net,
                &mut sounds,
                &mut *l.ui,
            );
        }
        // Both handlers end the cast through `0x7fecc0` with the packet's reason (`0x809db3`,
        // `0x806bb0`), and finish ours with the selection update (`0x809dc1`, `0x806bbe`).
        spell_failed_other(
            other,
            caster,
            (spell_id, cast_count, wire_reason),
            &mut sc.commands,
            &l.index,
            &sc.casting,
            &mut sc.cast_events,
            &l.self_guid,
            l.play_seq.next(),
        );
        end_our_tracking(
            &mut l.ui,
            (caster, spell_id, cast_count),
            &l.self_guid,
            &l.index,
            &sc.casting,
            !other,
        );
        l.ui.cast_edge(CastBarEdge::Failed {
            caster,
            spell_id,
            cast_count,
            reason,
        });
        // The finish after the end's listeners (`0x809dc1` / `0x806bbe` -> `0x8054f0`): ours or our
        // controlled pet/vehicle's (`0x7fe8d0`) chains and selects, any other caster's releases its
        // own record alone.
        if l.self_guid.0 == Some(caster) {
            finish_ours(&mut l.ui, spell_id, cast_count, cast_count != 0, None);
        } else if is_controlled_unit(caster, &l.self_guid, &l.index, &sc.stores) {
            finish_ours(
                &mut l.ui,
                spell_id,
                cast_count,
                cast_count != 0,
                Some(caster),
            );
        } else {
            l.ui.world(move |world| {
                if let Some(mut pending) = world.get_resource_mut::<PendingCast>() {
                    pending.release_of(spell_id, cast_count, caster);
                }
            });
        }
    }
}

/// Our cast's pending record and the queued strike it was, released (`0x8055a2`).
fn release_ours(
    In((spell_id, cast_count)): In<(u32, u8)>,
    mut pending: ResMut<PendingCast>,
    mut queued_melee: ResMut<QueuedMeleeSpell>,
) {
    pending.release(spell_id, cast_count);
    // The strike's record is the one unlinked (`0x805100`), never a listener's re-queue.
    queued_melee.clear_record(spell_id, cast_count);
}

fn on_spell_delayed(In(ev): In<SessionEvent>, mut l: Lifecycle) {
    if let SessionEvent::SpellDelayed { caster, delay_ms } = ev {
        spell_delayed(caster, delay_ms, &l.self_guid, &mut l.ui);
    }
}

fn on_cancel_auto_repeat(In(ev): In<SessionEvent>, mut l: Lifecycle, mut sc: Scene) {
    if let SessionEvent::CancelAutoRepeat { guid } = ev {
        cancel_auto_repeat(
            guid,
            &mut l.auto_repeat,
            &l.self_guid,
            &l.index,
            &mut sc.commands,
            &mut *l.ui,
        );
    }
}

/// The five cooldown packets, routed by the caster guid: `SMSG_SPELL_COOLDOWN` and
/// `SMSG_COOLDOWN_CHEAT` through [`addressed_store`], the other three through
/// [`pet_or_player_store`]. Each ends in the spellbook's cooldown signals and its list's own
/// ([`crate::windows::action::signals`]).
fn on_cooldown_packet(In(ev): In<SessionEvent>, mut l: Lifecycle, stores: Query<&ObjectStore>) {
    use crate::windows::action::signals::{cooldown_site, Tail};
    let pet = |caster: u64| l.pet_bar.has_bar() && l.pet_bar.spells.pet_guid == caster;
    let me = |caster: u64| l.self_guid.0 == Some(caster);
    // `(usable, tail)` of the site the packet reaches, or none.
    let site = match ev {
        // Ours or the pet's alone, the player tested first (`0x806e0e`, `0x80702e`-`0x807048`;
        // `0x804122`, `0x80413f`-`0x804179`).
        SessionEvent::SpellCooldowns { caster, .. } | SessionEvent::CooldownCheat { caster } => {
            if me(caster) {
                Some((false, Tail::Bags))
            } else if pet(caster) {
                Some((false, Tail::Pet))
            } else {
                None
            }
        }
        // The modify (`0x802bc6`-`0x802bdc`) on any caster, the pet's list for the pet's guid.
        SessionEvent::CooldownEvent { caster, .. } | SessionEvent::ClearCooldown { caster, .. } => {
            Some((true, Tail::of_list(pet(caster))))
        }
        // The delay (`0x802c0e`-`0x802c24`); spell 0 is skipped before it (`0x8040e4`).
        SessionEvent::ModifyCooldown {
            spell_id, caster, ..
        } => (spell_id != 0).then(|| (true, Tail::of_list(pet(caster)))),
        _ => None,
    };
    // The ranged swing time `SMSG_SPELL_COOLDOWN`'s category adjustment adds, off our own store.
    let ranged_ms = l
        .self_guid
        .0
        .and_then(|g| l.index.0.get(&g))
        .and_then(|&e| stores.get(e).ok())
        .and_then(|s| s.0.unit_ranged_attack_time())
        .unwrap_or(0);
    cooldown_packet(ev, ranged_ms, &mut l);
    if let Some((usable, tail)) = site {
        cooldown_site(&mut l.ui, usable, tail);
    }
}

fn cooldown_packet(ev: SessionEvent, ranged_ms: u32, l: &mut Lifecycle) {
    let Lifecycle {
        self_guid,
        spells,
        cooldowns,
        pet_bar,
        spell_mods,
        ..
    } = l;
    match ev {
        SessionEvent::SpellCooldowns {
            caster,
            flags,
            cooldowns: pairs,
        } => {
            if let Some(store) = addressed_store(caster, self_guid, cooldowns, pet_bar) {
                let list = if self_guid.0 == Some(caster) {
                    CooldownList::Player {
                        ranged_attack_time_ms: ranged_ms,
                    }
                } else {
                    CooldownList::Pet
                };
                spell_cooldowns(
                    caster,
                    flags,
                    pairs,
                    spells.as_deref(),
                    spell_mods,
                    list,
                    store,
                );
            }
        }
        SessionEvent::CooldownEvent { spell_id, caster } => {
            let store = pet_or_player_store(caster, cooldowns, pet_bar);
            cooldown_event(spell_id, caster, store);
        }
        SessionEvent::ClearCooldown { spell_id, caster } => {
            let store = pet_or_player_store(caster, cooldowns, pet_bar);
            clear_cooldown(spell_id, caster, store);
        }
        SessionEvent::CooldownCheat { caster } => {
            if let Some(store) = addressed_store(caster, self_guid, cooldowns, pet_bar) {
                cooldown_cheat(caster, store);
            }
        }
        // `0x804010`'s `0x491` arm skips spell 0 (`0x8040e4`).
        SessionEvent::ModifyCooldown {
            spell_id,
            caster,
            delay_ms,
        } if spell_id != 0 => {
            let store = pet_or_player_store(caster, cooldowns, pet_bar);
            let now = Instant::now();
            // The row, so a category-held cooldown (Elemental Mastery) reads too.
            let row = spells.as_deref().and_then(|s| s.catalog.get(spell_id));
            let left = |store: &Cooldowns| store.info(spell_id, 0, row, now).remaining_ms;
            let before = left(store);
            store.delay(spell_id, delay_ms);
            let after = left(store);
            debug!(
                "net: modify cooldown — spell {spell_id} by {delay_ms} ms on {caster:#x}: \
                 {before} → {after} ms left"
            );
        }
        _ => {}
    }
}

fn on_item_cooldown(In(ev): In<SessionEvent>, mut l: Lifecycle, sc: Scene) {
    if let SessionEvent::ItemCooldown {
        item_guid,
        spell_id,
    } = ev
    {
        item_cooldown(item_guid, spell_id, &l.index, &sc.stores, &mut l.cooldowns);
        // Whether or not the item resolved (`0x80719d`, `0x8071a2`).
        crate::windows::action::signals::cooldown_site(
            &mut l.ui,
            false,
            crate::windows::action::signals::Tail::Bags,
        );
    }
}

fn on_channel(In(ev): In<SessionEvent>, mut l: Lifecycle) {
    match ev {
        SessionEvent::ChannelStart {
            caster,
            spell_id,
            duration_ms,
        } => {
            let own = l.self_guid.0 == Some(caster);
            let streamed = l.index.0.contains_key(&caster);
            channel_start(
                caster,
                own,
                streamed,
                spell_id,
                duration_ms,
                &mut l.channel,
                &mut l.ui,
            );
        }
        SessionEvent::ChannelUpdate {
            caster,
            remaining_ms,
        } => {
            let own = l.self_guid.0 == Some(caster);
            channel_update(caster, own, remaining_ms, &mut l.channel, &mut l.ui);
        }
        _ => {}
    }
}

/// `SMSG_RESUME_CAST_BAR` (`0x8020c0`): a cast or channel already running on a streamed unit,
/// into the cast-bar feed with its back-dated window.
fn on_resume_cast_bar(In(ev): In<SessionEvent>, mut l: Lifecycle) {
    if let SessionEvent::ResumeCastBar(r) = ev {
        debug!(
            "net: resume cast bar — spell {} on {:#x}, {} of {} ms left",
            r.spell_id, r.caster, r.remaining_ms, r.total_ms
        );
        // The caster must be a streamed unit (`0x802150`).
        if l.index.0.contains_key(&r.caster) {
            l.ui.cast_edge(CastBarEdge::Resume {
                caster: r.caster,
                target: (r.target != 0).then_some(r.target),
                spell_id: r.spell_id,
                remaining_ms: r.remaining_ms,
                total_ms: r.total_ms,
            });
        }
    }
}

fn on_reset_ranged_combat_timer(In(ev): In<SessionEvent>, mut l: Lifecycle) {
    if let SessionEvent::ResetRangedCombatTimer { time_ms } = ev {
        let added = reset_ranged_combat_timer(
            time_ms,
            &l.actions,
            l.spells.as_deref(),
            &l.summons.0,
            &mut l.cooldowns,
        );
        // The spellbook's cooldown signals after each record, inside the loop (`0x807364`).
        for _ in 0..added {
            crate::windows::action::signals::spellbook(&mut l.ui);
        }
    }
}

/// `SMSG_RESET_RANGED_COMBAT_TIMER` (`0x8071c0`): every book spell with Attributes `0x2`, without
/// AttributesEx2 `0x20000` and AttributesEx4 `0x10000000`, adds a record starting now with
/// `time_ms` as its recovery and no category (`0x80734f`). Answers how many it added.
fn reset_ranged_combat_timer(
    time_ms: u32,
    actions: &PlayerActions,
    spells: Option<&Spells>,
    summons: &benilla_formats::SummonPropertiesCatalog,
    cooldowns: &mut Cooldowns,
) -> usize {
    debug!("net: reset ranged combat timer — {time_ms} ms");
    let Some(spells) = spells else {
        return 0;
    };
    let now = Instant::now();
    let mut added = 0;
    for &id in &actions.spells {
        let Some(d) = spells.catalog.get(id) else {
            continue;
        };
        if d.in_spellbook(summons)
            && d.ranged_speed_cooldown()
            && d.attributes_ex4 & 0x1000_0000 == 0
        {
            cooldowns.start_recovery(id, time_ms, now);
            added += 1;
        }
    }
    added
}

/// `SMSG_SPELL_FAILURE`'s own legs (`0x809c70`), on a streamed caster with a `Spell.dbc` row: the
/// school's fizzle sound on the caster (`0x809d45`), and for our own cast failing for ammo
/// (wire `0x34`-`0x36`, NEED_AMMO, NEED_AMMO_POUCH, NEED_EXOTIC_AMMO) the local auto-repeat
/// cancel with its send (`0x809d5b`-`0x809d69`).
fn spell_failure(
    caster: u64,
    spell_id: u32,
    reason: u8,
    spells: Option<&Spells>,
    index: &GuidIndex,
    self_guid: &SelfGuid,
    auto_repeat: &mut AutoRepeatActive,
    commands: &mut Commands,
    net: &benilla_session::net::NetCommands,
    sounds: &mut MessageWriter<benilla_session::net::ServerSoundMessage>,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) {
    let Some(spells) = spells else {
        return;
    };
    let (Some(d), Some(&e)) = (spells.catalog.get(spell_id), index.0.get(&caster)) else {
        return;
    };
    if let Some(sound_id) = spells.catalog.fizzle_sound(d) {
        debug!("net: spell failure {spell_id} on {caster:#x} fizzles sound {sound_id}");
        sounds.write(benilla_session::net::ServerSoundMessage {
            kind: benilla_session::net::ServerSoundKind::ObjectSound { pushed: false },
            sound_id,
            source: Some(e),
        });
    }
    // The shared numbering of wire 0x34-0x36.
    if self_guid.0 == Some(caster) && matches!(reason, 0x2f..=0x31) {
        crate::units::creature_anim::cancel_auto_repeat_local(
            Some(e),
            auto_repeat,
            commands,
            net,
            sink,
        );
    }
}

fn on_spell_modifier(In(ev): In<SessionEvent>, mut l: Lifecycle) {
    if let SessionEvent::SpellModifier {
        flat,
        mask_bit,
        op,
        value,
    } = ev
    {
        set_spell_modifier(flat, mask_bit, op, value, &mut l.spell_mods);
    }
}

/// Which cooldown store `SMSG_SPELL_COOLDOWN` (`0x80704d`) and `SMSG_COOLDOWN_CHEAT` (`0x804110`)
/// address: ours or our pet's (the server sends a pet's cooldowns on the pet's guid). Any other
/// guid is dropped, as the reference drops it.
fn addressed_store<'a>(
    caster: u64,
    self_guid: &SelfGuid,
    player: &'a mut crate::spell::Cooldowns,
    pet: &'a mut crate::windows::pet::PetBar,
) -> Option<&'a mut crate::spell::Cooldowns> {
    if self_guid.0 == Some(caster) {
        Some(player)
    } else if pet.has_bar() && pet.spells.pet_guid == caster {
        Some(&mut pet.cooldowns)
    } else {
        None
    }
}

/// The store `SMSG_COOLDOWN_EVENT`, `SMSG_CLEAR_COOLDOWN` and `SMSG_MODIFY_COOLDOWN` act on
/// (`0x804010`): the pet's for the pet's guid (`0x804033`), the player's for any other
/// (`0x804050`).
fn pet_or_player_store<'a>(
    caster: u64,
    player: &'a mut crate::spell::Cooldowns,
    pet: &'a mut crate::windows::pet::PetBar,
) -> &'a mut crate::spell::Cooldowns {
    if pet.has_bar() && pet.spells.pet_guid == caster {
        &mut pet.cooldowns
    } else {
        player
    }
}

/// What [`Cooldowns::seed_initial`] reads for each `SMSG_INITIAL_SPELLS` cooldown: the spell's
/// row, the item's template, the op-11 tables and our ranged swing time.
struct InitialCooldownInputs<'a> {
    spells: Option<&'a Spells>,
    items: &'a mut crate::items::Items,
    net: &'a benilla_session::net::NetCommands,
    mods: &'a crate::spell::SpellModifiers,
    ranged_ms: u32,
}

/// `SMSG_INITIAL_SPELLS`: the book into the action store, and the active cooldowns, whose wire
/// value is remaining ms, into the cooldown store ([`Cooldowns::seed_initial`]).
fn spell_book(
    spell_ids: Vec<u32>,
    initial_cooldowns: Vec<SpellCooldown>,
    actions: &mut PlayerActions,
    cooldowns: &mut Cooldowns,
    inputs: InitialCooldownInputs,
) {
    debug!(
        "net: spell book — {} spells, {} active cooldown(s)",
        spell_ids.len(),
        initial_cooldowns.len()
    );
    actions.spells = spell_ids.into_iter().collect();
    actions.dirty = true;
    let now = Instant::now();
    for cd in &initial_cooldowns {
        debug!(
            "net: initial cooldown — spell {} item {} category {}: {} / {:#x} ms left",
            cd.spell_id, cd.item_id, cd.category, cd.spell_cd_ms, cd.category_cd_ms
        );
        let spell = inputs.spells.and_then(|s| s.catalog.get(cd.spell_id));
        // The item's slot naming the spell (`0x805b9b`); a template not cached falls back to the
        // spell, as the reference's cache miss does.
        let use_spell = (cd.item_id != 0)
            .then(|| {
                inputs
                    .items
                    .template(u32::from(cd.item_id), 0, inputs.net)
                    .and_then(|t| t.use_spell)
            })
            .flatten();
        let ranged_ms = spell
            .filter(|d| d.ranged_speed_cooldown())
            .map_or(0, |_| inputs.ranged_ms);
        cooldowns.seed_initial(cd, spell, use_spell.as_ref(), inputs.mods, ranged_ms, now);
    }
}

/// `SMSG_ACTION_BUTTONS` (`0x6d8750`). State 2 locks the bar of a streamed player (`0x6d8798`).
/// States 0 and 1 store the table; state 1 also unlocks and puts it on a streamed player's bar
/// (`0x6d87e8`): a slot that [`slot_stands`] is set without a send or a signal (`0x6d883c`), every
/// other slot of the 144, an empty one included, is removed with its `CMSG_SET_ACTION_BUTTON` clear
/// and its signal (`0x6d882c` -> `0x5aab02`), each slot's usable bytes recomputed in slot order;
/// then the whole bar signals, 0 (`0x6d885b`). Otherwise the player's init puts the table on
/// ([`put_action_table`]).
fn action_buttons(
    state: u8,
    buttons: Vec<ActionButton>,
    player: bool,
    (book, actions): (&PlayerActions, &mut crate::windows::action::ActionSlots),
    net: &NetCommands,
    ui: &mut crate::ui_host::script::live::UiEvents,
) {
    debug!(
        "net: action bar — state {state}, {} occupied slots",
        buttons.len()
    );
    if state == ACTION_BUTTONS_LOCK {
        actions.locked |= player;
        return;
    }
    if state > ACTION_BUTTONS_SET {
        return;
    }
    actions.table = Some(buttons.clone());
    if state != ACTION_BUTTONS_SET || !player {
        return;
    }
    actions.locked = false;
    let table: std::collections::HashMap<u8, ActionButton> =
        buttons.into_iter().map(|b| (b.slot, b)).collect();
    for slot in 0..benilla_protocol::messages::ACTION_BUTTON_SLOTS as u8 {
        match table.get(&slot).filter(|b| slot_stands(b, book, true)) {
            Some(&b) => {
                actions.buttons.insert(slot, b);
                actions.dirty = true;
                ui.world(move |world| {
                    crate::windows::action::slots::slot_set_silently(world, slot)
                });
            }
            None => {
                if actions.write_slot(slot, 0, net) {
                    crate::windows::action::slots::changed_in_turn(ui, slot);
                }
            }
        }
    }
    ui.world(crate::windows::action::slots::bar_changed);
}

/// Whether a table slot goes on the bar: a spell word (kind nibble 0) only if the spell is known,
/// tested on the whole word (`0x6d8805`); with `sets`, an equipment set only if a listed set has
/// its id (`0x6d881f`).
fn slot_stands(b: &ActionButton, actions: &PlayerActions, sets: bool) -> bool {
    let word = b.action | (u32::from(b.kind) << 24);
    if b.kind & 0xF0 == 0 {
        return actions.spells.contains(&word);
    }
    !sets
        || b.kind != ACTION_KIND_EQUIPMENT_SET
        || actions.equipment_sets.iter().any(|s| s.id == b.action)
}

/// The player's init (`0x6e8000`-`0x6e8046`): the stored table's slots go on the bar without a
/// send or a signal, a spell slot only if known, each slot's usable bytes recomputed; nothing is
/// removed; then the whole bar signals, 0 (`0x6e8046`).
pub(crate) fn put_action_table(world: &mut World) {
    let slots = world
        .get_resource::<PlayerActions>()
        .zip(world.get_resource::<crate::windows::action::ActionSlots>())
        .map(|(book, bar)| put_table(book, bar.table.as_deref()))
        .unwrap_or_default();
    if let Some(mut bar) = world.get_resource_mut::<crate::windows::action::ActionSlots>() {
        for &b in &slots {
            bar.buttons.insert(b.slot, b);
        }
        bar.dirty = true;
    }
    let slots: Vec<u8> = slots.into_iter().map(|b| b.slot).collect();
    for slot in slots {
        crate::windows::action::slots::slot_set_silently(world, slot);
    }
    crate::windows::action::slots::bar_changed(world);
}

/// The table's slots that go on the bar, in slot order.
fn put_table(book: &PlayerActions, table: Option<&[ActionButton]>) -> Vec<ActionButton> {
    let mut set: Vec<ActionButton> = table
        .unwrap_or_default()
        .iter()
        .filter(|b| slot_stands(b, book, false))
        .copied()
        .collect();
    set.sort_unstable_by_key(|b| b.slot);
    set
}

/// `SMSG_LEARNED_SPELL` (`0x6e7d60`): the rank replace (`0x5aafd0`), then the live registrar (`0x542030`); before our player streams, book-only (`0x6dec70`, `0x6e7fc5`).
///
/// Hidden, recipe, companion (#263) and unbooked learns skip tab and bar (`0x54265c`-`0x542856`).
fn learned_spell(
    spell_id: u32,
    (actions, bar): (&mut PlayerActions, &mut crate::windows::action::ActionSlots),
    spells: Option<&Spells>,
    errors: &mut dyn LearnOut,
    tab_flash: &mut LearnedInTab,
    learner: Option<Learner>,
    net: &NetCommands,
    summons: &benilla_formats::SummonPropertiesCatalog,
) -> Option<u8> {
    debug!("net: learned spell {spell_id}");
    if actions.spells.insert(spell_id) {
        actions.dirty = true;
    }
    let Some(learner) = learner else {
        debug!("net: learned spell {spell_id} before the player: book only");
        return None;
    };
    let packed = spell_id | (u32::from(ACTION_KIND_SPELL) << 24);
    let display = spells.and_then(|s| s.catalog.get(spell_id));
    if let (Some(spells), Some(display)) = (spells, display) {
        for slot in learn_place::lower_rank_slots(bar, &spells.catalog, display) {
            info!("net: bar slot {slot} rank-replaced by learned spell {spell_id}");
            if bar.write_slot(slot, packed, net) {
                errors.slot_changed(slot);
            }
        }
    }
    // The registrar's language case right after the book bitmask (`0x54208a`, `0x5420ec`), ahead of its line.
    crate::windows::unit::player::language_learned(&mut *errors, spells, spell_id);
    let recipe =
        display.is_some_and(|d| d.attributes & benilla_formats::SPELL_ATTR_IS_TRADESKILL != 0);
    if let Some(d) = display {
        if d.attributes & ATTR_DO_NOT_DISPLAY != 0 {
            return None;
        }
        if recipe {
            announce_learn(spell_id, spells, errors);
            return None;
        }
        if d.is_companion(summons) {
            return None;
        }
    }
    announce_learn(spell_id, spells, errors);
    if display.is_some_and(|d| d.attributes_ex4 & ATTR_EX4_NOT_IN_SPELLBOOK != 0) {
        return None;
    }
    tab_flash.0.push(spell_id);
    let (spells, display) = (spells?, display?);
    learn_place::auto_place_allowed(display, learner.level)
        .then(|| learn_place::auto_place_page(display, learner, &spells.forms))
}

/// Where a learn's writes signal, in its order: a bar slot it wrote (`0x5aae80`) and its line.
trait LearnOut: crate::windows::action::signals::SignalSink {
    fn slot_changed(&mut self, slot: u8);
}

impl LearnOut for crate::ui_host::script::live::UiEvents {
    fn slot_changed(&mut self, slot: u8) {
        crate::windows::action::slots::changed_in_turn(self, slot);
    }
}

/// A test's record of the lines; the slots are read off the bar.
#[cfg(test)]
impl LearnOut for crate::windows::action::signals::LinesSeen {
    fn slot_changed(&mut self, _: u8) {}
}

/// `Attributes & 0x80`: the registrar's first exit (`0x54265c`).
const ATTR_DO_NOT_DISPLAY: u32 = 0x80;
/// `AttributesEx4 & 0x8000`: kept out of the spellbook, so off the tab and the bar (`0x542856`).
const ATTR_EX4_NOT_IN_SPELLBOOK: u32 = 0x8000;

/// The `ERR_LEARN_*` chat line the registrar prints for a spell learned mid-session; which line,
/// and whether it carries the rank, is [`benilla_formats::SpellDisplay::learn_announcement`]'s. Ids
/// `0x37`/`0x38`/`0x39` are chat type 10 rows, so all three land on the system channel. An unknown
/// id says nothing, the registrar's bail.
fn announce_learn(
    spell_id: u32,
    spells: Option<&Spells>,
    errors: &mut dyn crate::windows::action::signals::SignalSink,
) {
    let Some(display) = spells.and_then(|s| s.catalog.get(spell_id)) else {
        return;
    };
    let Some(kind) = display.learn_announcement() else {
        return;
    };
    let (key, arg) = match kind {
        LearnAnnouncement::Spell => ("ERR_LEARN_SPELL_S", display.ranked_name()),
        LearnAnnouncement::Ability => ("ERR_LEARN_ABILITY_S", display.ranked_name()),
        // The recipe arm pushes the bare name: it returns before the rank composer.
        LearnAnnouncement::Recipe => ("ERR_LEARN_RECIPE_S", display.name.clone()),
    };
    errors.line(UiError::s(key, arg));
}

/// `SMSG_REMOVED_SPELL`: the spell leaves the book (`0x6e7361` -> `0x53fad0`); `spell_removed`
/// then clears every action bar slot holding it (`0x6e7367` -> `0x5aab90`) and drops it from the
/// cursor (`0x6e738d`-`0x6e7396`).
///
/// It announces "You have unlearned %s." under
/// [`benilla_formats::SpellDisplay::announces_unlearn`]'s gates: the client's spell-removal block,
/// a branch target past its `ret 0x8`, is reached from this packet's arm with the flag set.
fn removed_spell(
    spell_id: u32,
    actions: &mut PlayerActions,
    spells: Option<&Spells>,
    errors: &mut dyn LearnOut,
) {
    debug!("net: removed spell {spell_id}");
    if actions.spells.remove(&spell_id) {
        actions.dirty = true;
    }
    announce_unlearn(spell_id, spells, errors);
}

/// `ERR_SPELL_UNLEARNED_S` with the bare name: the reference pushes `SpellRec+0x1e0` and this path
/// has no rank composer. Which spells say it is
/// [`benilla_formats::SpellDisplay::announces_unlearn`]'s.
fn announce_unlearn(
    spell_id: u32,
    spells: Option<&Spells>,
    errors: &mut dyn crate::windows::action::signals::SignalSink,
) {
    let Some(display) = spells.and_then(|s| s.catalog.get(spell_id)) else {
        return;
    };
    if !display.announces_unlearn() {
        return;
    }
    errors.line(UiError::s("ERR_SPELL_UNLEARNED_S", display.name.clone()));
}

/// `SMSG_SUPERCEDED_SPELL`: the new rank replaces the old in the book. The bar follows from the
/// book in `windows::action::ranks`, not from here: vmangos sends no fresh `SMSG_ACTION_BUTTONS`
/// (`Player::learnSpell`), and suppresses this packet while the character loads (`IsInWorld()`).
fn superceded_spell(
    old_spell_id: u32,
    new_spell_id: u32,
    actions: &mut PlayerActions,
    spells: Option<&Spells>,
    errors: &mut dyn crate::windows::action::signals::SignalSink,
    tab_flash: &mut LearnedInTab,
) {
    debug!("net: superceded spell {old_spell_id} -> {new_spell_id}");
    actions.spells.remove(&old_spell_id);
    actions.spells.insert(new_spell_id);
    actions.dirty = true;
    // A rank-up announces once, like a first learn: the supersede pair calls the unlearn, which
    // prints nothing, then the registrar with `edx = 1`.
    announce_learn(new_spell_id, spells, errors);
    // The same flag flashes the tab of the new rank.
    tab_flash.0.push(new_spell_id);
}

/// `0x80838c`-`0x8083ea`: whether a `SMSG_CAST_FAILED` for the running auto-repeat spell cancels
/// it (`0x807560`), on the raw 12340 wire reason the handler passes (`0x809af0` -> `0x808200`).
/// Wire `0x1b` (`DONT_REPORT`) never cancels (`0x808396`); when the spell is also the auto-ranged
/// spell (`0xd397cc`), only the reasons the `0x808bf8` table sends to the cancel do
/// (`0x8083aa`-`0x8083b9`): `BAD_IMPLICIT_TARGETS`, `BAD_TARGETS`, `CASTER_DEAD`, the four
/// `EQUIPPED_ITEM*`, `NEED_AMMO`, `OUT_OF_RANGE`, `TOO_CLOSE` and `UNIT_NOT_INFRONT`.
fn should_cancel_repeat_on_failure(
    auto_repeat: &AutoRepeatActive,
    spell_id: u32,
    wire_reason: u8,
) -> bool {
    if auto_repeat.ranged() == Some(spell_id) {
        return matches!(
            wire_reason,
            0x0b | 0x0c | 0x17 | 0x1c..=0x1f | 0x34 | 0x61 | 0x80 | 0x86
        );
    }
    wire_reason != 0x1b
}

/// The verdict on our cast: a refusal (`SMSG_CAST_FAILED`, benilla's `SMSG_CAST_RESULT`); the finish, with its `modalNextSpell` chain, is [`finish_ours`].
fn cast_result(
    (spell_id, cast_count, wire_reason): (u32, u8, u8),
    success: bool,
    reason: Option<u8>,
    commands: &mut Commands,
    self_guid: &SelfGuid,
    index: &GuidIndex,
    casting: &Query<&Casting>,
    cast_events: &mut MessageWriter<CastEvent>,
    pending: &mut PendingCast,
    queued_melee: &mut QueuedMeleeSpell,
    cooldowns: &mut Cooldowns,
    auto_repeat: &mut AutoRepeatActive,
    spells: Option<&Spells>,
    net: &benilla_session::net::NetCommands,
    seq: u64,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
    release: bool,
    cancel_repeat: bool,
) {
    debug!("net: cast result — spell {spell_id} success={success} reason={reason:?}");
    if !success {
        // The cast-failed handler clears the GCD armed at send, and the bit-25 revert below drops a
        // parked record; the spell's own recovery starts at SPELL_GO, which a failed cast never
        // reaches. A failing cached auto-repeat spell with reason ≠ 0x17 runs the full local cancel
        // (the `SMSG_CANCEL_AUTO_REPEAT` routine). A deselect arrives as this failure (vmangos
        // `HandleSetSelectionOpcode` → `Spell::cancel` → `SendCastResult(INTERRUPTED)`); target
        // death arrives as [`cancel_auto_repeat`].
        let now = Instant::now();
        // Reason 0x17 DONT_REPORT exits before the GCD clear and the display. The in-flight clear
        // below still runs, as the reference's does once the cast-failed handler returns: vmangos
        // sends 0x17 for real aborts.
        let dont_report = reason == Some(0x17);
        if !dont_report {
            cooldowns.clear_gcd(spell_id, now);
        }
        // The bit-25 revert, past the failure routine and so for DONT_REPORT too: a non-0x3c
        // failure of a cooldown-on-event spell removes its parked record, a failed Feign Death or
        // Stealth (`0x809bd5`-`0x809bf6`).
        if reason != Some(0x3c)
            && spells
                .and_then(|s| s.catalog.get(spell_id))
                .is_some_and(|d| d.cooldown_on_event())
        {
            cooldowns.clear_spell(spell_id);
        }
        let self_e = self_guid.0.and_then(|g| index.0.get(&g)).copied();
        // `0x80838c`-`0x8083ea`: cancel auto-repeat on failure of the repeating spell, read on
        // the wire reason: never on `DONT_REPORT`, and for the auto-ranged spell only on the
        // fatal reasons of the `0x808bf8` table.
        if cancel_repeat
            && auto_repeat.0 == Some(spell_id)
            && should_cancel_repeat_on_failure(auto_repeat, spell_id, wire_reason)
        {
            crate::units::creature_anim::cancel_auto_repeat_local(
                self_e,
                auto_repeat,
                commands,
                net,
                sink,
            );
        }
        // Only the failure of the cast the bar shows (keyed to our `Casting`) red-fades it: a
        // pre-start rejection opened no bar, and a proc's failure names another spell.
        let fails_our_cast = self_e.is_some_and(|e| {
            casting
                .get(e)
                .is_ok_and(|c| c.ended_by(spell_id, cast_count))
        });
        if *benilla_session::net::CAST_TRACE {
            info!("cast-trace: RECV CAST_RESULT failure — spell {spell_id} reason={reason:?}; fails_bar={fails_our_cast}");
        }
        // A caller without the finish's step releases here; a queued on-next-swing strike dies with the record (the melee-slot interrupt arrives as a failure).
        if release {
            pending.release(spell_id, cast_count);
            queued_melee.clear_if(spell_id);
        }
        // Our cast died (vmangos never sends `SMSG_SPELL_FAILURE`): end the self avatar's cast
        // state and precast hold, keyed by spell id.
        if let Some(e) = self_e {
            if fails_our_cast {
                commands.entity(e).remove::<Casting>();
            }
            cast_events.write(CastEvent {
                entity: e,
                spell_id,
                kind: CastEventKind::Fail {
                    interrupt: false,
                    wire_reason,
                    ends_cast: fails_our_cast,
                },
                cast_count,
                seq,
            });
        }
    }
}

/// `SMSG_SPELL_START`: a unit began a non-triggered cast, instants included (`cast_time_ms == 0`).
#[allow(clippy::too_many_arguments)]
fn spell_start(
    caster: u64,
    cast_count: u8,
    spell_id: u32,
    cast_flags: u32,
    cast_time_ms: u32,
    target: Option<u64>,
    target_mask: u32,
    ammo_display_id: Option<u32>,
    immunities: Option<(u32, u32)>,
    commands: &mut Commands,
    index: &GuidIndex,
    casting: &Query<&Casting>,
    cast_events: &mut MessageWriter<CastEvent>,
    self_guid: &SelfGuid,
    controlled_pet: bool,
    ui: &mut crate::ui_host::script::live::UiEvents,
    spells: Option<&crate::windows::action::Spells>,
    local_trajectory: Option<&crate::units::vehicle::LocalTrajectoryGos>,
    seq: u64,
) {
    debug!(
        "net: spell start {spell_id} by {caster:#x} ({cast_time_ms}ms, flags \
         {cast_flags:#x}, target {target:?}, ammo {ammo_display_id:?})"
    );
    // The nocked-ammo refresh (gated on `SpellRec+0x20 & 0x20` or `+0x18 & 0x2`, for any caster): a
    // ranged START attaches the wire's ammo display id, or detaches without one. The model persists
    // through Load/Hold and the fire clip.
    if spells
        .and_then(|s| s.catalog.get(spell_id))
        .is_some_and(|d| d.ranged_attack())
    {
        if let Some(&e) = index.0.get(&caster) {
            match ammo_display_id.filter(|id| *id != 0) {
                Some(display_id) => {
                    commands
                        .entity(e)
                        .insert(crate::units::creature_anim::NockedAmmo { display_id });
                }
                None => {
                    commands
                        .entity(e)
                        .remove::<crate::units::creature_anim::NockedAmmo>();
                }
            }
        }
    }
    // A ranged-slot spell (`Attributes & 2`) never opens a bar ([`crate::windows::cast`]'s gate);
    // the trace says so here.
    let ranged_slot = spells
        .and_then(|s| s.catalog.get(spell_id))
        .is_some_and(|d| d.ranged_slot());
    if *benilla_session::net::CAST_TRACE && self_guid.0 == Some(caster) {
        info!(
            "cast-trace: RECV SPELL_START — spell {spell_id} cast_time={cast_time_ms}ms \
             (bar {})",
            if ranged_slot {
                "suppressed: ranged"
            } else {
                "opens"
            }
        );
    }
    // A hidden start (`castFlags & 1`) skips the cast state, precast and UI start (`0x80694e`).
    let hidden = cast_flags & 0x1 != 0;
    // Every caster's start reaches the unit-cast feed, which applies the event gate.
    ui.cast_edge(CastBarEdge::Start {
        caster,
        spell_id,
        cast_count,
        cast_time_ms,
        target,
        immunities,
        hidden,
    });
    // Our cast's or controlled pet/vehicle's start visuals end in the selection update
    // (`0x806961`, `0x805330` at `0x8054c0`-`0x8054e5`, checking `0x7fe8d0`).
    if (self_guid.0 == Some(caster) || controlled_pet) && cast_count != 0 && !hidden {
        crate::windows::action::signals::selection(ui);
    }
    // The combat log's start entry, behind the start's visuals (`0x8069e0`).
    crate::spell::combat_log::queue_cast_start(ui, caster, spell_id, cast_flags);
    if let Some(&e) = index.0.get(&caster).filter(|_| !hidden) {
        let fresh = Casting {
            spell_id,
            cast_count,
            until: (cast_time_ms > 0)
                .then(|| Instant::now() + Duration::from_millis(u64::from(cast_time_ms))),
            listed: true,
            hidden: false,
        };
        let shows_bar = cast_time_ms > 0
            && spells
                .and_then(|s| s.catalog.get(spell_id))
                .is_none_or(|d| {
                    crate::windows::cast::raises_events(d, self_guid.0 == Some(caster), false)
                });
        // Our sent trajectory cast takes no free state and plays no precast at its start (`0x8053d6`):
        // its visuals played at the press.
        let trajectory = local_trajectory.is_some_and(|l| l.has(e, spell_id));
        let mut replaced = false;
        let mut state = casting.get(e).ok().copied();
        match state {
            // Our sent state is this start's own pending cast by count and spell (`0x8051a9`,
            // `0x8051ae`), no longer hidden (`0x805344`): it keeps the state and plays nothing again.
            Some(held)
                if held.hidden && held.cast_count == cast_count && held.spell_id == spell_id =>
            {
                state = Some(fresh)
            }
            // Another sent cast's is cleared (`0x8051a9`), a trajectory cast's start too (`0x80537d`-`0x805392`).
            Some(held) if held.hidden => {
                replaced = true;
                state = None;
            }
            // A same-spell restart keeps the held count; its new pending cast is listed.
            Some(held) if held.spell_id == spell_id => {
                state = Some(Casting {
                    listed: true,
                    ..held
                });
            }
            _ => {}
        }
        // Whether this start sets the state, and with it plays the precast.
        let mut visuals = false;
        // Set when none is held (`0x8053cd`-`0x8053f8`).
        if state.is_none() && !trajectory {
            state = Some(fresh);
            visuals = true;
        }
        // A timed start with a shown bar takes the state of any other spell, or a free one, whatever
        // its trajectory mark (`0x805409`-`0x80547d`).
        if shows_bar && state.is_none_or(|held| held.spell_id != spell_id) {
            replaced = true;
            state = Some(fresh);
            visuals = true;
        }
        match state {
            Some(state) => commands.entity(e).insert(state),
            None => commands.entity(e).remove::<Casting>(),
        };
        if replaced {
            cast_events.write(CastEvent {
                entity: e,
                spell_id,
                kind: CastEventKind::Replaced,
                cast_count,
                seq,
            });
            if self_guid.0 == Some(caster) {
                let held = casting.get(e).map_or(0, |c| c.spell_id);
                ui.world(move |world| crate::player::cast_track::cast_ended(world, held));
            }
        }
        if benilla_assets::trace::enabled_for("use") {
            benilla_assets::trace::line(
                "use",
                &format!(
                    "SPELL_START spell={spell_id} caster={caster:#x} count={cast_count} visuals={visuals}"
                ),
            );
        }
        // The start edge, instants included: their GO follows at once and reaps the hold.
        cast_events.write(CastEvent {
            entity: e,
            spell_id,
            kind: CastEventKind::Start { visuals },
            cast_count,
            seq,
        });
    }
    const TARGET_FLAG_UNIT: u32 = 0x2;
    // Our start of a tracking spell, hidden or not, arms the tracking (`0x806a10`-`0x806a55`).
    let tracks = spells
        .and_then(|s| s.catalog.get(spell_id))
        .is_some_and(|d| d.attributes & crate::player::cast_track::ATTR_TRACK_TARGET != 0);
    if tracks && self_guid.0 == Some(caster) {
        let unit = target.filter(|&g| target_mask & TARGET_FLAG_UNIT != 0 && g != 0);
        ui.world(move |world| crate::player::cast_track::start(world, unit));
    }
    // `0x806a6c`-`0x806abb`: another unit starting a cast targeting us with `TARGET_FLAG_UNIT`
    // (`0x2`), hidden or not, selects the caster via `0x755020` when it cannot assist us
    // (`0x7293d0`, caster toward player) and we hold no target.
    let has_spell_row = spells.is_none_or(|s| s.catalog.get(spell_id).is_some());
    if has_spell_row
        && target_mask & TARGET_FLAG_UNIT != 0
        && self_guid
            .0
            .is_some_and(|me| me != 0 && caster != me && target == Some(me))
    {
        ui.world(move |world| select_hostile_cast_starter(world, caster));
    }
}

/// The `SMSG_SPELL_START` self-defence select (`0x806a8d`-`0x806abb`): when both the active player
/// and the casting unit exist and the caster cannot assist our player (`0x7293d0`, caster toward
/// player), select the caster through `0x755020` when no target is held.
fn select_hostile_cast_starter(world: &mut World, caster: u64) {
    let should_select = world
        .run_system_cached_with(
            |In(caster): In<u64>,
             index: Res<GuidIndex>,
             self_guid: Res<SelfGuid>,
             stores: Query<&ObjectStore>,
             factions: Option<Res<crate::target::ring::Factions>>,
             reputations: Res<benilla_session::net::Reputations>,
             group: Option<Res<crate::windows::party::GroupState>>,
             names: Option<Res<crate::units::names::NameCache>>| {
                let Some(me_guid) = self_guid.0.filter(|&g| g != 0 && g != caster) else {
                    return false;
                };
                let Some(me_store) = index.0.get(&me_guid).and_then(|&e| stores.get(e).ok()) else {
                    return false;
                };
                let Some(caster_store) = index
                    .0
                    .get(&caster)
                    .and_then(|&e| stores.get(e).ok())
                    .filter(|s| s.0.is_unit())
                else {
                    return false;
                };
                !crate::target::can_assist_dir(
                    crate::target::Assist::UnitToPlayer,
                    Some(caster_store),
                    factions.as_deref(),
                    &reputations,
                    crate::target::party_of(group.as_deref()),
                    Some(me_store),
                    names.as_deref(),
                )
            },
            caster,
        )
        .unwrap_or(false);
    if should_select {
        crate::target::select_round_attacker(world, caster);
    }
}

/// `GAMEOBJECT_TYPE_ID` 3, `CHEST`: the only GameObject type whose `OPEN_LOCK` cast arms the
/// loot-target latch.
const GO_TYPE_CHEST: i32 = 3;

/// Our open of a chest arms the loot latch and kneels our base in the go's turn (`0x6d654b`).
fn arm_chest_loot(
    guid: u64,
    store: Option<&ObjectStore>,
    latch: &mut crate::windows::loot::LootLatch,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) {
    if store.is_some_and(|s| s.0.gameobject_type_id() == GO_TYPE_CHEST) {
        debug!("net: spell go — chest {guid:#x} becomes the loot target (kneel arm)");
        latch.0 = Some(guid);
        sink.loot_repicks();
    }
}

/// A target point's world place and, on a transport, the transport and the point in its frame.
type PlacedPoint = (Vec3, Option<(Entity, Vec3)>);

/// The item templates, and the enchants a worn copy may carry.
type ItemTables<'a> = (
    &'a mut crate::items::Items,
    Option<&'a crate::items::Enchants>,
);

/// The targets' mask, source and dest points, extra points, and whether every transport the
/// source and dest name is here.
type GoPoints = (
    u32,
    Option<PlacedPoint>,
    Option<PlacedPoint>,
    Vec<crate::units::entities::DeckPoint>,
    bool,
);

/// A wire point (raw WoW) placed through its transport, the world place at the GO
/// (`0x9ab810`); `None` when the transport is not here (`0x7fd830`).
fn resolve_point(
    raw: [f32; 3],
    transport: u64,
    deck: impl Fn(u64) -> Option<(Entity, GlobalTransform)>,
) -> Option<PlacedPoint> {
    let at = benilla_assets::coords::wow_to_bevy(raw);
    if transport == 0 {
        return Some((at, None));
    }
    let (e, g) = deck(transport)?;
    Some((crate::units::entities::deck_place(at, &g), Some((e, at))))
}

/// What an item's launched use `spell_id` records (`0x80fa8b`-`0x80fadc`): nothing unless it is the
/// item's own use spell; a use enchant's as its Spell row has it, else the template's on-use block.
fn item_go_cooldown(
    spell_id: u32,
    fields: &benilla_protocol::ObjectFields,
    template: &benilla_protocol::messages::ItemInfo,
    enchants: Option<&crate::items::Enchants>,
    display: Option<&benilla_formats::SpellDisplay>,
) -> Option<benilla_protocol::messages::ItemUseSpell> {
    if crate::items::object_use_spell(fields, Some(template), enchants) != spell_id {
        return None;
    }
    let enchanted = crate::items::use_enchant(fields, enchants).and(display);
    enchanted.map_or(template.use_spell, |d| {
        Some(benilla_protocol::messages::ItemUseSpell {
            spell_id,
            cooldown_ms: d.recovery_ms as i32,
            category: d.category,
            category_cooldown_ms: d.category_recovery_ms as i32,
        })
    })
}

/// `SMSG_SPELL_GO`: the cast launched. The server schedules damage off `Spell.dbc` Speed; the
/// packet carries the hit and miss lists and the ammo display id, and the flight is rebuilt from
/// the same Speed column ([`SpellGoTargets`]).
fn spell_go(
    caster: u64,
    cast_count: u8,
    spell_id: u32,
    cast_flags: u32,
    server_time: u32,
    hits: Vec<u64>,
    misses: Vec<(u64, u8)>,
    reflects: Vec<(u64, u8)>,
    target: Option<u64>,
    go_target: Option<u64>,
    // The targets' mask with their source, dest and extra points.
    (target_mask, src, dest, points, transports_here): GoPoints,
    ammo: Option<crate::units::creature_anim::ItemModel>,
    item_caster: Option<u64>,
    trajectory: Option<(f32, u32)>,
    commands: &mut Commands,
    index: &GuidIndex,
    casting: &Query<&Casting>,
    cast_events: &mut MessageWriter<CastEvent>,
    go_targets: &mut MessageWriter<SpellGoTargets>,
    self_guid: &SelfGuid,
    stores: &Query<&mut ObjectStore>,
    ui: &mut crate::ui_host::script::live::UiEvents,
    pending: &mut PendingCast,
    queued_melee: &mut QueuedMeleeSpell,
    // The loot-target latch, armed here for a chest.
    loot_latch: &mut crate::windows::loot::LootLatch,
    // The cooldown store and what it reads; the last member is the pet's, the second bank this
    // handler inserts into ([`pet_go_cooldown`]).
    cooldown_ctx: (
        &mut Cooldowns,
        Option<&Spells>,
        ItemTables,
        &benilla_session::net::NetCommands,
        &mut crate::windows::pet::PetBar,
        &crate::spell::SpellModifiers,
    ),
    // The GO-deferred auto-attack start's writes, the attack-target test it gates on (`0x80f812`,
    // the attack-sent guid `[+0xa20]`) and our flags.
    attack_ctx: (
        &mut crate::spell::AutoRepeatActive,
        &mut MessageWriter<crate::units::creature_anim::SheathRequest>,
        (bool, crate::units::creature_anim::SwingFlags),
    ),
    seq: u64,
) {
    debug!(
        "net: spell go {spell_id} by {caster:#x} ({} hit(s), {} miss(es), flags \
         {cast_flags:#x}, target {target:?}, go_target {go_target:?}, dest {dest:?}, \
         ammo {ammo:?})",
        hits.len(),
        misses.len()
    );
    // A source or dest on a transport not here ends the GO at the pending cast's release: no
    // feed edge, cooldown, swing, latch or visual (`0x80e647`-`0x80e686`).
    let (cooldowns, spells, (items, enchants), net_commands, pet_bar, spell_mods) = cooldown_ctx;
    // Ours or our controlled pet/vehicle (`0x7fe8d0`) ends in the finish (chain, release,
    // selection), a hidden go in the release alone (`0x80e650`-`0x80e686`, `0x80fe86`-`0x80fea9`).
    // Any other caster's go releases that caster's own record there too (`0x8055a2`, `0x805100`).
    let ours = self_guid.0 == Some(caster);
    let owned = ours || is_controlled_unit(caster, self_guid, index, stores);
    let finish = |ui: &mut crate::ui_host::script::live::UiEvents,
                  pending: &mut PendingCast,
                  queued_melee: &mut QueuedMeleeSpell| {
        if !owned {
            pending.release_of(spell_id, cast_count, caster);
        } else if cast_flags & 1 != 0 {
            pending.release(spell_id, cast_count);
            if ours {
                queued_melee.clear_if(spell_id);
            }
        } else {
            let unit = (!ours).then_some(caster);
            finish_ours(ui, spell_id, cast_count, cast_count != 0, unit);
        }
    };
    if !transports_here {
        finish(ui, pending, queued_melee);
        // The caster's cast state stays; the next start or end clears it (`0x805330`, `0x7fecc0`).
        if let Some(&e) = index.0.get(&caster) {
            if let Ok(&held) = casting.get(e) {
                if held.ended_by(spell_id, cast_count) {
                    commands.entity(e).insert(Casting {
                        listed: false,
                        ..held
                    });
                }
            }
        }
        return;
    }
    // Our running cast's end, ahead of its event; a hidden go passes it by (`0x80e747`).
    if cast_flags & 1 == 0 {
        end_our_tracking(
            ui,
            (caster, spell_id, cast_count),
            self_guid,
            index,
            casting,
            false,
        );
    }
    // Every caster's launch reaches the unit-cast feed (`0x80e763`).
    ui.cast_edge(CastBarEdge::Go {
        caster,
        spell_id,
        cast_count,
        cast_flags,
    });
    // The combat log's cast or proc entry and the misses, behind the end (`0x80e9f3`).
    crate::spell::combat_log::queue_spell_go(
        ui,
        crate::spell::combat_log::SpellGoLog {
            caster,
            item_caster,
            spell_id,
            cast_flags,
            object: target.or(go_target).unwrap_or(0),
            misses: misses.clone(),
            reflects: reflects.clone(),
        },
    );
    // The `use` trace's third link, after `target::click`: a caster we never streamed drops every
    // visual below. A SPELLCASTER GameObject (type 22) is its own caster; vmangos writes that guid
    // as 0 and the decode resolves it (`benilla_protocol::events`' `spell_caster`).
    if benilla_assets::trace::enabled_for("use") {
        benilla_assets::trace::line(
            "use",
            &format!(
                "SPELL_GO spell={spell_id} caster={caster:#x} caster_indexed={} hits={} misses={}",
                index.0.contains_key(&caster),
                hits.len(),
                misses.len()
            ),
        );
    }
    let (auto_repeat, sheath, (attacking, seen)) = attack_ctx;
    let now = Instant::now();
    let display = spells.and_then(|s| s.catalog.get(spell_id));
    // Our own OPEN_LOCK cast on a chest latches it here (the loot open's call, `0x80f6a0`).
    if self_guid.0 == Some(caster) {
        if let Some(go_guid) = go_target {
            let store = index.0.get(&go_guid).and_then(|&e| stores.get(e).ok());
            if display.is_some_and(|d| d.open_lock.is_some()) {
                arm_chest_loot(go_guid, store, loot_latch, ui);
            }
        }
    }
    // Our own launch completes the bar and opens the in-flight guard, both keyed by spell id.
    if self_guid.0 == Some(caster) {
        // Only the cast the bar shows completes it: a proc landing mid-cast (Chilled, 6136) is our
        // own cast too, and must not finish the running bar.
        let completes_our_cast = index.0.get(&caster).is_some_and(|&e| {
            casting
                .get(e)
                .is_ok_and(|c| c.ended_by(spell_id, cast_count))
        });
        if *benilla_session::net::CAST_TRACE {
            info!("cast-trace: RECV SPELL_GO — spell {spell_id} (self); completes_bar={completes_our_cast}");
        }

        // The GO-deferred auto-attack start, the complement of [`crate::spell::cast_send`]'s
        // send-time tail: an `AttributesEx2 & 0x100000` spell (the stealth openers and Judgement,
        // 36 rows) starts the swing once the server confirms it. The target is `hits[0]`, else the
        // null pair, which the reference resolves to the selection or else the nearest hostile.
        // Deviation: the fallback is the packet's target guid, never the nearest-hostile acquire,
        // because that would attack something the player never named. Gated on the attack-sent
        // guid `[+0xa20]` (`0x80f812`).
        if display.is_some_and(|d| d.initiates_auto_attack_at_go()) && !attacking {
            if let (Some(&me), Some(guid)) =
                (index.0.get(&caster), hits.first().copied().or(target))
            {
                debug!("net: spell go {spell_id} — deferred auto-attack start at {guid:#x}");
                let channel = stores.get(me).map_or(0, |s| s.0.unit_channel_spell());
                let read = crate::units::creature_anim::MeleeRead {
                    attacking,
                    seen,
                    cast_skip: crate::spell::cast_interrupted_by_combat(
                        Some(&*pending),
                        channel,
                        spells,
                    ),
                    ranged_cast: crate::spell::ranged_cast_pending(Some(&*pending), spells),
                };
                crate::units::creature_anim::start_attack_local(
                    me,
                    guid,
                    read,
                    None,
                    None,
                    false,
                    auto_repeat,
                    sheath,
                    commands,
                    net_commands,
                    ui,
                );
            }
        }

        // Our launch starts the cast's cooldown here, at the GO receive time. The self-insert forks
        // on itemCaster == caster: the spell leg (Category, CategoryRecoveryTime, on-hold from
        // Attributes bit 25) or the item leg (per-slot values with SpellRec fallbacks; a
        // non-resident row pends). `SMSG_SPELL_COOLDOWN` is the server's override; vmangos sends
        // none for a plain cast. A ranged-slot cast folds `UNIT_FIELD_RANGEDATTACKTIME` into the
        // category recovery.
        let ranged_ms = display
            .filter(|d| d.ranged_speed_cooldown())
            .and_then(|_| {
                let e = index.0.get(&caster)?;
                stores.get(*e).ok()?.0.unit_ranged_attack_time()
            })
            .unwrap_or(0);
        // The item's entry, off its own store.
        let item = item_caster
            .and_then(|g| stores.get(*index.0.get(&g)?).ok())
            .and_then(|s| Some((s.0.object_entry()?, &s.0)));
        match item {
            Some((entry, fields)) => {
                match items.template(entry, 0, net_commands) {
                    // A spell that is not the item's own use spell inserts nothing (`0x80fa93`).
                    Some(t) => {
                        if let Some(u) = item_go_cooldown(spell_id, fields, t, enchants, display) {
                            cooldowns.start_item(entry, &u, display, now);
                        }
                    }
                    // Template not streamed: the spell-keyed record, unmodified, as the item leg
                    // never applies op 11.
                    None => {
                        if let Some(d) = display {
                            cooldowns.start_spell(spell_id, d, ranged_ms, now, None);
                        }
                    }
                }
            }
            None => {
                if let Some(d) = display {
                    cooldowns.start_spell(spell_id, d, ranged_ms, now, Some(spell_mods));
                }
            }
        }
        // The insert's signals, the usable update for an on-hold one (`0x80fa30`-`0x80fa40`,
        // `0x80fc32`-`0x80fc42`).
        crate::windows::action::signals::cooldown_site(
            ui,
            display.is_some_and(|d| d.cooldown_on_event()),
            crate::windows::action::signals::Tail::Bags,
        );
        if benilla_assets::trace::enabled() {
            if let Some(d) = display {
                let (recovery_ms, category_ms) = spell_mods.spell_cooldowns(d, ranged_ms);
                benilla_assets::trace::line(
                    "cd",
                    &format!(
                        "arm spell={spell_id} rec={}ms cat={}:{}ms (GO self-insert)",
                        recovery_ms, d.category, category_ms
                    ),
                );
            }
        }
    }
    if let Some(d) = display.filter(|_| pet_go_cooldown(caster, self_guid, index, stores)) {
        // No weapon or ranged leg: those are the self leg's. Op 11 still applies off the player's
        // tables, which gate on the spell's family and never the caster.
        let pet = index.0.get(&caster).and_then(|&e| stores.get(e).ok());
        let speed = crate::spell::cast_speed(pet.map(|s| &s.0));
        let gcd_ms = pet_bar
            .cooldowns
            .start_pet_spell(spell_id, d, cast_flags, speed, now, spell_mods);
        // The pet's insert signals the same way, then the pet bar's (`0x80fe3b`-`0x80fe4b`), and
        // no `PET_BAR_UPDATE`.
        crate::windows::action::signals::cooldown_site(
            ui,
            d.cooldown_on_event(),
            crate::windows::action::signals::Tail::Pet,
        );
        if benilla_assets::trace::enabled() {
            let (recovery_ms, category_ms) = spell_mods.pet_cooldowns(d);
            benilla_assets::trace::line(
                "cd",
                &format!(
                    "arm spell={spell_id} rec={}ms cat={}:{}ms gcd={}:{gcd_ms}ms (GO pet-insert)",
                    recovery_ms, d.category, category_ms, d.start_recovery_category
                ),
            );
        }
    }
    // After the inserts and their flush, the go collects both lists every 120 s
    // (`0x80fe50`-`0x80fe81`).
    if (self_guid.0 == Some(caster) || pet_go_cooldown(caster, self_guid, index, stores))
        && cooldowns.collect_due(now)
    {
        cooldowns.collect(now);
        pet_bar.cooldowns.collect(now);
    }
    // Our cast's finish is the go's last call, after the inserts and the collect (`0x80fe9d`).
    finish(ui, pending, queued_melee);
    // The end clears the held state of this spell and count alone (`0x7fed81`).
    if let Some(&e) = index.0.get(&caster) {
        // A hidden go (`castFlags & 1`) passes the end by (`0x80e741`-`0x80e747`).
        let hidden = cast_flags & 0x1 != 0;
        let ends_cast = !hidden
            && casting
                .get(e)
                .is_ok_and(|c| c.ended_by(spell_id, cast_count));
        if ends_cast {
            commands.entity(e).remove::<Casting>();
        } else if !hidden {
            cast_events.write(CastEvent {
                entity: e,
                spell_id,
                kind: CastEventKind::OtherEnd,
                cast_count,
                seq,
            });
        }
        // The GO's one target list: hits then misses, swapped by flag 0x400 (`0x80ec10`,
        // `0x8001ee`), a hit with outcome 0, a reflect with the outcome it sends back.
        let reflect_of = |g: u64| reflects.iter().find(|r| r.0 == g).map_or(0, |r| r.1);
        let hit_codes = hits.iter().map(|&g| (g, 0, 0));
        let miss_codes = misses.iter().map(|&(g, code)| (g, code, reflect_of(g)));
        let list: Vec<(u64, u8, u8)> = if cast_flags & 0x400 != 0 {
            miss_codes.chain(hit_codes).collect()
        } else {
            hit_codes.chain(miss_codes).collect()
        };
        cast_events.write(CastEvent {
            entity: e,
            spell_id,
            kind: CastEventKind::Go { ends_cast },
            cast_count,
            seq,
        });
        // Targets not streamed to us drop out. The miss code picks the victim's dodge or block
        // clip on the missile's arrival.
        let hits: Vec<Entity> = hits
            .iter()
            .filter_map(|g| index.0.get(g).copied())
            .collect();
        let misses: Vec<(Entity, u8)> = misses
            .iter()
            .filter_map(|&(g, code)| index.0.get(&g).map(|&e| (e, code)))
            .collect();
        // A pure dest cast (ground AoE, empty lists) rides the same message: the point is a target.
        let (dest, dest_deck) = dest.map_or((None, None), |(p, d)| (Some(p), d));
        let (src, src_deck) = src.map_or((None, None), |(p, d)| (Some(p), d));
        if !hits.is_empty()
            || !misses.is_empty()
            || dest.is_some()
            || src.is_some()
            || !points.is_empty()
        {
            go_targets.write(SpellGoTargets {
                caster: e,
                spell_id,
                hits,
                misses,
                list,
                target_mask,
                src,
                src_deck,
                dest,
                dest_deck,
                points,
                ammo,
                seq,
                trajectory: trajectory.map(|(pitch, delay_ms)| {
                    crate::units::creature_anim::Trajectory {
                        pitch,
                        // The cast's own aimed speed (`0x733705`), which a GO does not carry.
                        speed: 0.0,
                        delay: delay_ms as f32 / 1000.0,
                        caster,
                        cast_id: cast_count,
                    }
                }),
                // A reflect with no outcome of its own lands on the caster (`0x80f44b`).
                reflected: reflects.iter().filter(|(_, r)| *r == 0).count() as u8,
                reflects: reflects
                    .iter()
                    .filter_map(|&(g, r)| Some((*index.0.get(&g)?, r)))
                    .collect(),
                caster_guid: caster,
                server_time,
            });
        }
    }
}

/// The end of our running cast, named by its spell and count (`0x7fed81`), for the cast's tracking:
/// `SMSG_SPELL_FAILURE` interrupts it first (`0x809d7c`).
fn end_our_tracking(
    ui: &mut crate::ui_host::script::live::UiEvents,
    (caster, spell_id, cast_count): (u64, u32, u8),
    self_guid: &SelfGuid,
    index: &GuidIndex,
    casting: &Query<&Casting>,
    interrupt: bool,
) {
    let held = index.0.get(&caster).and_then(|&e| casting.get(e).ok());
    if self_guid.0 != Some(caster) || !held.is_some_and(|c| c.ended_by(spell_id, cast_count)) {
        return;
    }
    ui.world(move |world| {
        if interrupt {
            crate::player::cast_track::interrupted(world);
        }
        crate::player::cast_track::cast_ended(world, spell_id);
    });
}

/// `SMSG_SPELL_FAILED_OTHER`: a cast was interrupted; ends the caster's `Casting` as [`spell_go`]
/// does.
fn spell_failed_other(
    other: bool,
    caster: u64,
    (spell_id, cast_count, wire_reason): (u32, u8, u8),
    commands: &mut Commands,
    index: &GuidIndex,
    casting: &Query<&Casting>,
    cast_events: &mut MessageWriter<CastEvent>,
    self_guid: &SelfGuid,
    seq: u64,
) {
    debug!("net: spell failed (other={other}) {spell_id} by {caster:#x}");
    // Only the cast the bar shows turns it red "Interrupted" (keyed to `Casting`).
    if self_guid.0 == Some(caster) && *benilla_session::net::CAST_TRACE {
        let interrupts_our_cast = index.0.get(&caster).is_some_and(|&e| {
            casting
                .get(e)
                .is_ok_and(|c| c.ended_by(spell_id, cast_count))
        });
        info!("cast-trace: RECV SPELL_FAILED_OTHER — spell {spell_id} (self); interrupts_bar={interrupts_our_cast}");
    }
    // The end clears the held state of this spell and count alone (`0x7fed81`).
    if let Some(&e) = index.0.get(&caster) {
        let ends_cast = casting
            .get(e)
            .is_ok_and(|c| c.ended_by(spell_id, cast_count));
        if ends_cast {
            commands.entity(e).remove::<Casting>();
        }
        // `SMSG_SPELL_FAILURE` interrupts the running cast of this spell and count (`0x72ed80`).
        let interrupt = !other && ends_cast;
        cast_events.write(CastEvent {
            entity: e,
            spell_id,
            kind: CastEventKind::Fail {
                interrupt,
                wire_reason,
                ends_cast,
            },
            cast_count,
            seq,
        });
    }
}

/// `SMSG_SPELL_DELAYED`: pushback. Any caster's reaches the unit-cast feed, which slides the cast's window (`UNIT_SPELLCAST_DELAYED`).
fn spell_delayed(
    caster: u64,
    delay_ms: u32,
    self_guid: &SelfGuid,
    ui: &mut crate::ui_host::script::live::UiEvents,
) {
    debug!("net: spell delayed by {caster:#x} (+{delay_ms}ms pushback)");
    ui.cast_edge(CastBarEdge::Delayed { caster, delay_ms });
    if self_guid.0 == Some(caster) && *benilla_session::net::CAST_TRACE {
        info!("cast-trace: RECV SPELL_DELAYED — +{delay_ms}ms pushback (bar extends, does NOT vanish)");
    }
}

/// `SMSG_CANCEL_AUTO_REPEAT` (`0x72d130`), for the unit its guid names, ignored when it is not
/// streamed. For us the auto-repeat cancel runs without its CMSG (`0x72d17d`): the key drops, which
/// the button's checked state reads (`STOP_AUTOREPEAT_SPELL`), and with it the Load/Hold idle.
/// For any unit, ourselves included, the ranged mode ends. Nothing sheathes.
///
/// AzerothCore sends it on every player autorepeat interrupt, target death included, to everyone
/// in range, so a nearby hunter's cancel names that hunter, not us.
fn cancel_auto_repeat(
    guid: u64,
    auto_repeat: &mut AutoRepeatActive,
    self_guid: &SelfGuid,
    index: &GuidIndex,
    commands: &mut Commands,
    sink: &mut dyn crate::windows::action::signals::SignalSink,
) {
    let Some(&e) = index.0.get(&guid) else {
        debug!("net: cancel auto-repeat for {guid:#x}, not streamed — ignored");
        return;
    };
    debug!("net: cancel auto-repeat for {guid:#x}");
    if self_guid.0 == Some(guid) {
        crate::units::creature_anim::clear_auto_repeat(Some(e), auto_repeat, commands, sink);
    }
    crate::units::creature_anim::end_ranged_mode(e, commands);
}

/// Whether `caster` is the active player's currently controlled unit (`0x7fe8d0`:
/// `UNIT_FIELD_CHARM` when non-zero, else `UNIT_FIELD_SUMMON`).
fn is_controlled_unit(
    caster: u64,
    self_guid: &SelfGuid,
    index: &GuidIndex,
    stores: &Query<&mut ObjectStore>,
) -> bool {
    let Some(me) = self_guid.0 else {
        return false;
    };
    index
        .0
        .get(&me)
        .and_then(|&e| stores.get(e).ok())
        .and_then(|s| s.0.unit_pet_guid())
        == Some(caster)
}

/// Whether this `SMSG_SPELL_GO` arms the pet's cooldown bank. The GO handler inserts into two banks
/// (the bank head is the base plus 24 per bank): the self leg bank 0, this leg bank 1, which
/// `SMSG_PET_SPELLS` seeds and `GetPetActionCooldown` reads.
///
/// The gate is the caster's owner off its own descriptor: `charmedBy` when set, else `summonedBy`,
/// compared with the active player's guid. Not the reference's `createdBy` fallback, which would
/// arm it for totems.
///
/// vmangos sends no cooldown packet for a pet's cast: `Creature::AddCooldown`
/// (`Creature.cpp:3259-3282`) sends one only for a charmed non-pet's instant.
fn pet_go_cooldown(
    caster: u64,
    self_guid: &SelfGuid,
    index: &GuidIndex,
    stores: &Query<&mut ObjectStore>,
) -> bool {
    let Some(me) = self_guid.0 else {
        return false;
    };
    index
        .0
        .get(&caster)
        .and_then(|&e| stores.get(e).ok())
        .and_then(|s| s.0.unit_owner(benilla_protocol::OwnerFallback::SummonedBy))
        == Some(me)
}

/// `SMSG_SPELL_COOLDOWN` (`0x806dd0`): server-pushed cooldowns (school lockouts, the pet's list),
/// into the store [`addressed_store`] picked.
fn spell_cooldowns(
    caster: u64,
    flags: u8,
    pairs: Vec<(u32, u32)>,
    spells: Option<&Spells>,
    mods: &crate::spell::SpellModifiers,
    list: CooldownList,
    cooldowns: &mut Cooldowns,
) {
    debug!(
        "net: spell cooldowns for {caster:#x} flags {flags:#x} — {} pair(s)",
        pairs.len()
    );
    let now = Instant::now();
    for (spell_id, cooldown_ms) in pairs {
        let display = spells.and_then(|s| s.catalog.get(spell_id));
        cooldowns.apply_wire_cooldown(spell_id, cooldown_ms, flags, display, mods, list, now);
    }
}

/// `SMSG_ITEM_COOLDOWN`: the fixed 30 s use cooldown, keyed on the item instance's template entry,
/// as the reference resolves it.
fn item_cooldown(
    item_guid: u64,
    spell_id: u32,
    index: &GuidIndex,
    stores: &Query<&mut ObjectStore>,
    cooldowns: &mut Cooldowns,
) {
    debug!("net: item cooldown — item {item_guid:#x} spell {spell_id}");
    let entry = index
        .0
        .get(&item_guid)
        .and_then(|&e| stores.get(e).ok())
        .and_then(|s| s.0.object_entry());
    if let Some(entry) = entry {
        cooldowns.apply_wire_item_cooldown(entry, spell_id, Instant::now());
    }
}

/// `SMSG_COOLDOWN_EVENT` (`(force=0)`): start an on-hold cooldown's parked timers now (Stealth
/// ends, Feign Death drops).
fn cooldown_event(spell_id: u32, caster: u64, cooldowns: &mut Cooldowns) {
    debug!("net: cooldown event — spell {spell_id} on {caster:#x}");
    cooldowns.cooldown_event(spell_id, Instant::now());
}

/// `SMSG_CLEAR_COOLDOWN` (`(force=1)`): remove the spell's record outright.
fn clear_cooldown(spell_id: u32, caster: u64, cooldowns: &mut Cooldowns) {
    debug!("net: clear cooldown — spell {spell_id} on {caster:#x}");
    cooldowns.clear_spell(spell_id);
}

/// `SMSG_COOLDOWN_CHEAT`: the GM reset wipes the self or pet list the guid names.
fn cooldown_cheat(caster: u64, cooldowns: &mut Cooldowns) {
    debug!("net: cooldown cheat (wipe) for {caster:#x}");
    cooldowns.wipe();
}

/// `MSG_CHANNEL_START` (`0x801c90`): a streamed caster's channel reaches the unit-cast feed; our
/// own also arms [`ActiveChannel`]. A duration not above 0 as a signed value (`0x801cc4`), so an
/// infinite one too, or an unstreamed caster (`0x801d5e`), does nothing. The channel animation
/// rides the unit-field pair instead.
fn channel_start(
    caster: u64,
    own: bool,
    streamed: bool,
    spell_id: u32,
    duration_ms: u32,
    channel: &mut ActiveChannel,
    ui: &mut crate::ui_host::script::live::UiEvents,
) {
    if duration_ms as i32 <= 0 || !streamed {
        debug!("net: channel start {spell_id} on {caster:#x} for {duration_ms} ms dropped");
        return;
    }
    if own {
        channel.start(spell_id, duration_ms, Instant::now());
    }
    ui.cast_edge(CastBarEdge::ChannelStart {
        caster,
        spell_id,
        duration_ms,
    });
}

/// `MSG_CHANNEL_UPDATE` (`0x801db0`): a channel's remaining time (`0` is its stop edge).
fn channel_update(
    caster: u64,
    own: bool,
    remaining_ms: u32,
    channel: &mut ActiveChannel,
    ui: &mut crate::ui_host::script::live::UiEvents,
) {
    if own {
        channel.update(remaining_ms, Instant::now());
    }
    ui.cast_edge(CastBarEdge::ChannelUpdate {
        caster,
        remaining_ms,
    });
}

/// `SMSG_SET_FLAT_SPELL_MODIFIER` / `SMSG_SET_PCT_SPELL_MODIFIER`: one store of the absolute value
/// for a `(family bit, op)` pair, never a delta. The out-of-range refusal is
/// [`crate::spell::SpellModifiers::set`]'s.
fn set_spell_modifier(
    flat: bool,
    mask_bit: u8,
    op: u8,
    value: i32,
    mods: &mut crate::spell::SpellModifiers,
) {
    mods.set(flat, mask_bit, op, value);
}

/// `SMSG_SPELL_UPDATE_CHAIN_TARGETS`: the hop list a beam runs through, parked on the caster
/// (`unit+0xd44`: capacity `+0xd44`, count `+0xd48`, data `+0xd4c`, quantum `+0xd50`) and consumed
/// once by the next chain proc. vmangos sends it only for channelled spells
/// (`Spell::SendChannelStart`); other chain spells fill from the GO.
fn spell_chain_targets(
    caster: u64,
    spell_id: u32,
    targets: Vec<u64>,
    commands: &mut Commands,
    index: &GuidIndex,
) {
    debug!(
        "net: chain targets for spell {spell_id} by {caster:#x} — {} hop(s)",
        targets.len()
    );
    // The caster's own guid and unstreamed targets drop out; the GO's beam fill is the spawner's.
    if let Some(&e) = index.0.get(&caster) {
        let hops: Vec<Entity> = targets
            .iter()
            .filter(|&&g| g != caster)
            .filter_map(|g| index.0.get(g).copied())
            .collect();
        commands
            .entity(e)
            .try_insert(crate::units::entities::ChainHops { spell_id, hops });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spell::learn_place::Learner;

    /// Both of our finishes reach the `modalNextSpell` chain's send through the client's own handlers, with no client data: `SMSG_CAST_FAILED` (`0x808b7f` -> `0x80559a`) and our `SMSG_SPELL_GO` (`0x80fe9d` -> `0x80559a`).
    #[test]
    fn the_cast_failure_and_our_go_send_the_chained_spell() {
        const ME: u64 = 0x10;
        const BOLT: u32 = 133;
        const NOVA: u32 = 122;
        let chained = |ev: fn(u8) -> SessionEvent| {
            let mut app = crate::game_plugins::schedule_tests::headless_client();
            let world = app.world_mut();
            let (tx, rx) = crossbeam_channel::unbounded();
            world.insert_resource(NetCommands(tx));
            world.insert_resource(SelfGuid(Some(ME)));
            let mut spells = Spells::empty_for_tests();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [
                    (
                        BOLT,
                        benilla_formats::SpellDisplay {
                            modal_next_spell: NOVA,
                            ..Default::default()
                        },
                    ),
                    (NOVA, benilla_formats::SpellDisplay::default()),
                ]
                .into_iter()
                .collect(),
            );
            world.insert_resource(spells);
            world
                .resource_mut::<PendingCast>()
                .file(crate::spell::PendingRecord::player(BOLT, 5, ME));
            crate::net::handlers::dispatch(world, vec![ev(5)]);
            rx.try_iter().any(|c| {
                matches!(
                    c,
                    benilla_session::net::ClientCommand::CastSpell { spell_id: NOVA, .. }
                )
            })
        };
        assert!(
            chained(|count| SessionEvent::CastResult {
                cast_count: count,
                spell_id: BOLT,
                success: false,
                reason: Some(0x28),
                arg: None,
                arg2: None,
                wire_reason: Some(0x28),
            }),
            "the failure's finish chains"
        );
        assert!(
            chained(|count| SessionEvent::SpellGo {
                caster: ME,
                cast_count: count,
                spell_id: BOLT,
                cast_flags: 0,
                server_time: 0,
                hits: vec![],
                misses: vec![],
                reflects: vec![],
                target: None,
                go_target: None,
                target_mask: 0,
                src: None,
                dest: None,
                power: None,
                ammo: None,
                item_caster: None,
                trajectory: None,
                dest_counter: 0,
                points: vec![],
            }),
            "our go's finish chains"
        );
    }

    /// `0x805587`-`0x805595`: the chain goes to the held record's target guid, not the selection,
    /// for the server's answers too (`0x808b7f` cast failed and `0x80fe9d` our go).
    #[test]
    fn the_servers_finish_chains_at_the_records_target() {
        const ME: u64 = 0x10;
        const BOLT: u32 = 133;
        const NOVA: u32 = 122;
        const TARGET: u64 = 0xF130_0000_0000_00F1;
        const SELECTED: u64 = 0xF130_0000_0000_00F2;
        let chained_target = |ev: SessionEvent| {
            let mut app = crate::game_plugins::schedule_tests::headless_client();
            let world = app.world_mut();
            let (tx, rx) = crossbeam_channel::unbounded();
            world.insert_resource(NetCommands(tx));
            world.insert_resource(SelfGuid(Some(ME)));
            let mut spells = Spells::empty_for_tests();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [
                    (
                        BOLT,
                        benilla_formats::SpellDisplay {
                            targets: 0x2,
                            modal_next_spell: NOVA,
                            ..Default::default()
                        },
                    ),
                    (
                        NOVA,
                        benilla_formats::SpellDisplay {
                            targets: 0x2,
                            ..Default::default()
                        },
                    ),
                ]
                .into_iter()
                .collect(),
            );
            world.insert_resource(spells);
            world.resource_mut::<crate::target::Selection>().guid = Some(SELECTED);
            world
                .resource_mut::<PendingCast>()
                .file(crate::spell::PendingRecord {
                    target: TARGET,
                    ..crate::spell::PendingRecord::player(BOLT, 5, ME)
                });
            crate::net::handlers::dispatch(world, vec![ev]);
            rx.try_iter().find_map(|c| match c {
                benilla_session::net::ClientCommand::CastSpell {
                    spell_id, target, ..
                } if spell_id == NOVA => Some(target),
                _ => None,
            })
        };
        assert_eq!(
            chained_target(SessionEvent::CastResult {
                cast_count: 5,
                spell_id: BOLT,
                success: false,
                reason: Some(0x28),
                arg: None,
                arg2: None,
                wire_reason: Some(0x28),
            }),
            Some(Some(TARGET)),
            "the cast-failed finish chains at the record's target"
        );
        assert_eq!(
            chained_target(SessionEvent::SpellGo {
                caster: ME,
                cast_count: 5,
                spell_id: BOLT,
                cast_flags: 0,
                server_time: 0,
                hits: vec![],
                misses: vec![],
                reflects: vec![],
                target: None,
                go_target: None,
                target_mask: 0,
                src: None,
                dest: None,
                power: None,
                ammo: None,
                item_caster: None,
                trajectory: None,
                dest_counter: 0,
                points: vec![],
            }),
            Some(Some(TARGET)),
            "our go's finish chains at the record's target"
        );
    }

    /// A controlled unit's finish chains with that unit as caster (`0x8054f0` passes its casting
    /// unit to the cast entry at `0x805599`): our vehicle's go sends the chained spell as
    /// `CMSG_PET_CAST_SPELL` for the vehicle, never as the player's `CMSG_CAST_SPELL`.
    #[test]
    fn a_controlled_units_go_chains_with_that_unit_as_caster() {
        const ME: u64 = 0x10;
        const VEHICLE: u64 = 0xF150_0081_2604_0277;
        const BOLT: u32 = 133;
        const NOVA: u32 = 122;
        let mut app = crate::game_plugins::schedule_tests::headless_client();
        let world = app.world_mut();
        let (tx, rx) = crossbeam_channel::unbounded();
        world.insert_resource(NetCommands(tx));
        world.insert_resource(SelfGuid(Some(ME)));
        let charm = benilla_protocol::field::FIELD_UNIT_CHARM;
        let me_e = world
            .spawn((
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (charm, VEHICLE as u32),
                    (charm + 1, (VEHICLE >> 32) as u32),
                ])),
                benilla_session::net::SelfPlayer,
            ))
            .id();
        let alive = benilla_protocol::field::FIELD_UNIT_HEALTH;
        let veh_e = world
            .spawn(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (alive, 100),
            ])))
            .id();
        {
            let mut index = world.resource_mut::<GuidIndex>();
            index.0.insert(ME, me_e);
            index.0.insert(VEHICLE, veh_e);
        }
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (
                    BOLT,
                    benilla_formats::SpellDisplay {
                        modal_next_spell: NOVA,
                        ..Default::default()
                    },
                ),
                (NOVA, benilla_formats::SpellDisplay::default()),
            ]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        world
            .resource_mut::<PendingCast>()
            .file(crate::spell::PendingRecord {
                pet: true,
                ..crate::spell::PendingRecord::player(BOLT, 5, VEHICLE)
            });
        crate::net::handlers::dispatch(
            world,
            vec![SessionEvent::SpellGo {
                caster: VEHICLE,
                cast_count: 5,
                spell_id: BOLT,
                cast_flags: 0,
                server_time: 0,
                hits: vec![],
                misses: vec![],
                reflects: vec![],
                target: None,
                go_target: None,
                target_mask: 0,
                src: None,
                dest: None,
                power: None,
                ammo: None,
                item_caster: None,
                trajectory: None,
                dest_counter: 0,
                points: vec![],
            }],
        );
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            sent.iter().any(|c| matches!(
                c,
                benilla_session::net::ClientCommand::PetCastSpell {
                    pet_guid: VEHICLE,
                    spell_id: NOVA,
                    ..
                }
            )),
            "the vehicle casts the chained spell: {sent:?}"
        );
        assert!(
            !sent.iter().any(|c| matches!(
                c,
                benilla_session::net::ClientCommand::CastSpell { spell_id: NOVA, .. }
            )),
            "the player never casts it: {sent:?}"
        );
    }

    /// Another unit's go releases that unit's own record alone (`0x805180` matches the caster,
    /// `0x8055a2` -> `0x805100`): our record of the same spell and count stays.
    #[test]
    fn another_units_go_releases_its_own_record_alone() {
        const ME: u64 = 0x10;
        const OTHER: u64 = 0xF130_0000_0000_0099;
        const BOLT: u32 = 133;
        let mut app = crate::game_plugins::schedule_tests::headless_client();
        let world = app.world_mut();
        world.insert_resource(SelfGuid(Some(ME)));
        let other_e = world.spawn_empty().id();
        world.resource_mut::<GuidIndex>().0.insert(OTHER, other_e);
        {
            let mut pending = world.resource_mut::<PendingCast>();
            pending.file(crate::spell::PendingRecord::player(BOLT, 5, ME));
            pending.file(crate::spell::PendingRecord {
                pet: true,
                ..crate::spell::PendingRecord::player(BOLT, 5, OTHER)
            });
        }
        crate::net::handlers::dispatch(
            world,
            vec![SessionEvent::SpellGo {
                caster: OTHER,
                cast_count: 5,
                spell_id: BOLT,
                cast_flags: 0,
                server_time: 0,
                hits: vec![],
                misses: vec![],
                reflects: vec![],
                target: None,
                go_target: None,
                target_mask: 0,
                src: None,
                dest: None,
                power: None,
                ammo: None,
                item_caster: None,
                trajectory: None,
                dest_counter: 0,
                points: vec![],
            }],
        );
        let pending = world.resource::<PendingCast>();
        let left: Vec<_> = pending.records().iter().map(|r| r.caster).collect();
        assert_eq!(left, [ME], "ours stays, the other unit's goes");
    }

    /// The finish's release unlinks the failed record alone (`0x8055a2` -> `0x805100`): a strike a failure listener queued again, under a new count, stays queued.
    #[test]
    fn the_release_keeps_a_strike_a_listener_queued_again() {
        use bevy::ecs::system::RunSystemOnce;
        const HEROIC_STRIKE: u32 = 78;
        let mut world = World::new();
        let mut pending = PendingCast::default();
        pending.file(crate::spell::PendingRecord::player(HEROIC_STRIKE, 1, 0));
        pending.file(crate::spell::PendingRecord::player(HEROIC_STRIKE, 2, 0));
        world.insert_resource(pending);
        let mut queued = QueuedMeleeSpell::default();
        queued.arm(HEROIC_STRIKE, 2);
        world.insert_resource(queued);
        world
            .run_system_once_with(release_ours, (HEROIC_STRIKE, 1))
            .unwrap();
        assert_eq!(world.resource::<QueuedMeleeSpell>().count(), Some(2));
        assert!(world
            .resource::<PendingCast>()
            .find(HEROIC_STRIKE, 2)
            .is_some());
        world
            .run_system_once_with(release_ours, (HEROIC_STRIKE, 2))
            .unwrap();
        assert_eq!(world.resource::<QueuedMeleeSpell>().current(), None);
    }

    /// A point with no transport is its own world place; one on a transport here is placed
    /// through it and keeps its local point; one on a transport not here resolves to nothing
    /// (`0x9ab810`, `0x7fd830`).
    #[test]
    fn a_target_point_is_placed_through_its_transport() {
        use std::f32::consts::FRAC_PI_2;
        const BOAT: u64 = 0x1FC0_0000_0000_0010;
        let deck = Entity::from_raw_u32(7).expect("valid entity id");
        let pose = GlobalTransform::from(
            Transform::from_xyz(100.0, 0.0, 0.0).with_rotation(Quat::from_rotation_y(FRAC_PI_2)),
        );
        let here = |g: u64| (g == BOAT).then_some((deck, pose));
        let raw = [3.0, 0.0, 1.0];
        let local = benilla_assets::coords::wow_to_bevy(raw);
        assert_eq!(resolve_point(raw, 0, here), Some((local, None)));
        let (world, on) = resolve_point(raw, BOAT, here).unwrap();
        assert_eq!(on, Some((deck, local)));
        let want = Vec3::new(100.0, 0.0, 0.0) + Quat::from_rotation_y(FRAC_PI_2) * local;
        assert!(world.distance(want) < 1e-4, "{world} vs {want}");
        assert_eq!(resolve_point(raw, BOAT + 1, here), None);
    }

    /// Another unit's cancel ends only its ranged mode; ours clears our auto-repeat, sending
    /// nothing back.
    #[test]
    fn a_cancel_acts_on_the_unit_its_guid_names() {
        use crate::units::creature_anim::{AutoRepeatArmed, NockLatch, NockedAmmo};
        use bevy::ecs::system::RunSystemOnce;

        let mut world = World::new();
        let ranged = || (AutoRepeatArmed, NockedAmmo { display_id: 5 }, NockLatch);
        let me = world.spawn(ranged()).id();
        let other = world.spawn(ranged()).id();
        world.insert_resource(GuidIndex([(1, me), (2, other)].into_iter().collect()));
        world.insert_resource(SelfGuid(Some(1)));
        world.insert_resource(AutoRepeatActive(Some(75), None, None));
        let cancel = |world: &mut World, guid: u64| {
            world
                .run_system_once(
                    move |mut auto_repeat: ResMut<AutoRepeatActive>,
                          self_guid: Res<SelfGuid>,
                          index: Res<GuidIndex>,
                          mut commands: Commands| {
                        cancel_auto_repeat(
                            guid,
                            &mut auto_repeat,
                            &self_guid,
                            &index,
                            &mut commands,
                            &mut Vec::new(),
                        );
                    },
                )
                .unwrap();
        };

        cancel(&mut world, 2);
        assert_eq!(
            world.resource::<AutoRepeatActive>().0,
            Some(75),
            "ours runs on"
        );
        assert!(world.entity(me).contains::<AutoRepeatArmed>());
        assert!(!world.entity(other).contains::<NockedAmmo>());
        assert!(!world.entity(other).contains::<NockLatch>());
        assert!(!world.entity(other).contains::<AutoRepeatArmed>());

        cancel(&mut world, 3);
        assert_eq!(
            world.resource::<AutoRepeatActive>().0,
            Some(75),
            "unknown guid"
        );

        cancel(&mut world, 1);
        assert_eq!(world.resource::<AutoRepeatActive>().0, None);
        assert!(!world.entity(me).contains::<AutoRepeatArmed>());
        assert!(!world.entity(me).contains::<NockedAmmo>());
    }

    /// A streamed level-1 mage, so the registrar runs its live arms.
    fn live() -> Option<Learner> {
        Some(Learner {
            level: 1,
            class: 8,
            form: 0,
        })
    }

    /// A sender nobody reads: these tests judge the book and the chat line.
    fn no_bar() -> NetCommands {
        NetCommands(crossbeam_channel::unbounded().0)
    }

    /// A catalog holding one row, so the announce tests can name a real `Attributes` value.
    fn catalog_with(id: u32, display: benilla_formats::SpellDisplay) -> Spells {
        let mut spells = Spells::empty_for_tests();
        spells.catalog =
            benilla_formats::SpellCatalog::from_displays([(id, display)].into_iter().collect());
        spells
    }

    /// A learn's slot writes and its line, in the order they were raised.
    #[derive(Default)]
    struct LearnOrder(Vec<String>);

    impl crate::windows::action::signals::SignalSink for LearnOrder {
        fn signal(&mut self, _: &'static str) {}

        fn fire(&mut self, event: &'static str, _: Vec<benilla_ui::script::ScriptValue>) {
            self.0.push(event.to_string());
        }

        fn unlock_item(&mut self, _: u64) {}

        fn ready_game_object(&mut self, _: u64) {}

        fn line(&mut self, line: UiError) {
            self.0.push(line.key.to_string());
        }
    }

    impl LearnOut for LearnOrder {
        fn slot_changed(&mut self, slot: u8) {
            self.0.push(format!("slot {slot}"));
        }
    }

    /// The rank below leaves its button for the new rank (`0x5aafd0`) before the registrar
    /// announces the learn (`0x542030`), so the slot's signal comes ahead of the line.
    #[test]
    fn a_rank_up_signals_its_button_before_the_line() {
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(133, "Rank 1"), (143, "Rank 2")]
                .into_iter()
                .map(|(id, rank)| {
                    (
                        id,
                        benilla_formats::SpellDisplay {
                            id,
                            name: "Fireball".to_string(),
                            rank: Some(rank.to_string()),
                            attributes: 0x10000,
                            ..Default::default()
                        },
                    )
                })
                .collect(),
        );
        let mut bar = crate::windows::action::ActionSlots::default();
        bar.buttons.insert(
            0,
            ActionButton {
                slot: 0,
                action: 133,
                kind: ACTION_KIND_SPELL,
            },
        );
        let mut order = LearnOrder::default();
        learned_spell(
            143,
            (&mut PlayerActions::default(), &mut bar),
            Some(&spells),
            &mut order,
            &mut LearnedInTab::default(),
            live(),
            &no_bar(),
            &Default::default(),
        );
        assert_eq!(bar.buttons[&0].action, 143, "the rank replaced in place");
        assert_eq!(order.0, ["slot 0", "ERR_LEARN_SPELL_S"]);
    }

    /// The registrar's language case follows the book bitmask (`0x54208a`, `0x5420ec`), so a
    /// language that announces signals before its line (`0x54284e`); a hidden one signals alone
    /// (`0x54265c`).
    #[test]
    fn a_learned_language_signals_before_its_line() {
        for (attributes, expect) in [
            (0, &["LANGUAGE_LIST_CHANGED", "ERR_LEARN_SPELL_S"][..]),
            (ATTR_DO_NOT_DISPLAY, &["LANGUAGE_LIST_CHANGED"][..]),
        ] {
            let mut spells = catalog_with(
                668,
                benilla_formats::SpellDisplay {
                    id: 668,
                    name: "Language Common".to_string(),
                    attributes,
                    ..Default::default()
                },
            );
            spells.catalog = spells
                .catalog
                .with_declared_languages([(668, 7)].into_iter().collect());
            let mut order = LearnOrder::default();
            learned_spell(
                668,
                (
                    &mut PlayerActions::default(),
                    &mut crate::windows::action::ActionSlots::default(),
                ),
                Some(&spells),
                &mut order,
                &mut LearnedInTab::default(),
                live(),
                &no_bar(),
                &Default::default(),
            );
            assert_eq!(order.0, expect, "attributes {attributes:#x}");
        }
    }

    /// The registrar (`0x6e7b52` -> `0x542030`) announces a learned recipe (`0x542679`) and skips a
    /// hidden one (`0x54265c`); the list's rebuild is the handler's later step (`0x6e7c1a`).
    #[test]
    fn a_learned_recipe_announces_unless_hidden() {
        for (attributes, expect) in [
            (
                benilla_formats::SPELL_ATTR_IS_TRADESKILL,
                &["ERR_LEARN_RECIPE_S"][..],
            ),
            (
                benilla_formats::SPELL_ATTR_IS_TRADESKILL | ATTR_DO_NOT_DISPLAY,
                &[][..],
            ),
        ] {
            let spells = catalog_with(
                3275,
                benilla_formats::SpellDisplay {
                    name: "Linen Bandage".to_string(),
                    attributes,
                    ..Default::default()
                },
            );
            let mut order = LearnOrder::default();
            learned_spell(
                3275,
                (
                    &mut PlayerActions::default(),
                    &mut crate::windows::action::ActionSlots::default(),
                ),
                Some(&spells),
                &mut order,
                &mut LearnedInTab::default(),
                live(),
                &no_bar(),
                &Default::default(),
            );
            assert_eq!(order.0, expect, "attributes {attributes:#x}");
        }
    }

    /// Heroic Strike carries `SPELL_ATTR_ABILITY`, so the reference lands on `0x38`, the ability
    /// wording, with the argText `"%s (%s)"`.
    #[test]
    fn a_learned_ability_announces_the_ability_line_with_its_rank() {
        let spells = catalog_with(
            78,
            benilla_formats::SpellDisplay {
                name: "Heroic Strike".to_string(),
                rank: Some("Rank 1".to_string()),
                attributes: 0x10,
                ..Default::default()
            },
        );
        let mut actions = PlayerActions::default();
        let mut bar = crate::windows::action::ActionSlots::default();
        let mut errors = crate::windows::action::signals::LinesSeen::default();
        let mut flash = LearnedInTab::default();
        learned_spell(
            78,
            (&mut actions, &mut bar),
            Some(&spells),
            &mut errors,
            &mut flash,
            live(),
            &no_bar(),
            &Default::default(),
        );

        assert_eq!(errors.0.len(), 1, "one line, once");
        assert_eq!(errors.0[0].key, "ERR_LEARN_ABILITY_S");
        assert_eq!(errors.0[0].arg_s(), Some("Heroic Strike (Rank 1)"));
        // The same live-learn flag gates the tab flash.
        assert_eq!(flash.0, vec![78], "queued for LEARNED_SPELL_IN_TAB");
    }

    /// A plain row is a spell; a tradeskill row is a recipe whose argText drops the rank.
    #[test]
    fn the_spell_and_recipe_arms_pick_their_own_key_and_argument() {
        let spells = catalog_with(
            133,
            benilla_formats::SpellDisplay {
                name: "Fireball".to_string(),
                rank: Some("Rank 1".to_string()),
                attributes: 0x10000,
                ..Default::default()
            },
        );
        let mut errors = crate::windows::action::signals::LinesSeen::default();
        learned_spell(
            133,
            (
                &mut PlayerActions::default(),
                &mut crate::windows::action::ActionSlots::default(),
            ),
            Some(&spells),
            &mut errors,
            &mut LearnedInTab::default(),
            live(),
            &no_bar(),
            &Default::default(),
        );
        assert_eq!(errors.0[0].key, "ERR_LEARN_SPELL_S");
        assert_eq!(errors.0[0].arg_s(), Some("Fireball (Rank 1)"));

        let spells = catalog_with(
            2550,
            benilla_formats::SpellDisplay {
                name: "Cooking".to_string(),
                rank: Some("Apprentice".to_string()),
                attributes: 0x20,
                ..Default::default()
            },
        );
        let mut errors = crate::windows::action::signals::LinesSeen::default();
        learned_spell(
            2550,
            (
                &mut PlayerActions::default(),
                &mut crate::windows::action::ActionSlots::default(),
            ),
            Some(&spells),
            &mut errors,
            &mut LearnedInTab::default(),
            live(),
            &no_bar(),
            &Default::default(),
        );
        assert_eq!(errors.0[0].key, "ERR_LEARN_RECIPE_S");
        assert_eq!(
            errors.0[0].arg_s(),
            Some("Cooking"),
            "the recipe arm pushes the bare name"
        );
    }

    /// The supersede pair reaches the registrar with `edx = 1`: one line, naming the new rank.
    #[test]
    fn a_rank_up_announces_the_new_rank_once() {
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (
                    78,
                    benilla_formats::SpellDisplay {
                        name: "Heroic Strike".to_string(),
                        rank: Some("Rank 1".to_string()),
                        attributes: 0x10,
                        ..Default::default()
                    },
                ),
                (
                    284,
                    benilla_formats::SpellDisplay {
                        name: "Heroic Strike".to_string(),
                        rank: Some("Rank 2".to_string()),
                        attributes: 0x10,
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        let mut actions = PlayerActions::default();
        actions.spells.insert(78);
        let mut errors = crate::windows::action::signals::LinesSeen::default();
        let mut flash = LearnedInTab::default();
        superceded_spell(
            78,
            284,
            &mut actions,
            Some(&spells),
            &mut errors,
            &mut flash,
        );

        assert_eq!(errors.0.len(), 1, "one line for a rank-up, not two");
        assert_eq!(
            flash.0,
            vec![284],
            "the NEW rank's tab flashes, not the old one's"
        );
        assert_eq!(errors.0[0].key, "ERR_LEARN_ABILITY_S");
        assert_eq!(errors.0[0].arg_s(), Some("Heroic Strike (Rank 2)"));
    }

    /// A `DO_NOT_DISPLAY` row (languages, weapon proficiencies) and an unknown id are silent.
    #[test]
    fn a_do_not_display_spell_and_an_unknown_id_announce_nothing() {
        let spells = catalog_with(
            668,
            benilla_formats::SpellDisplay {
                name: "Language: Common".to_string(),
                attributes: 0xC0,
                ..Default::default()
            },
        );
        let mut errors = crate::windows::action::signals::LinesSeen::default();
        learned_spell(
            668,
            (
                &mut PlayerActions::default(),
                &mut crate::windows::action::ActionSlots::default(),
            ),
            Some(&spells),
            &mut errors,
            &mut LearnedInTab::default(),
            live(),
            &no_bar(),
            &Default::default(),
        );
        learned_spell(
            99999,
            (
                &mut PlayerActions::default(),
                &mut crate::windows::action::ActionSlots::default(),
            ),
            Some(&spells),
            &mut errors,
            &mut LearnedInTab::default(),
            live(),
            &no_bar(),
            &Default::default(),
        );
        assert!(
            errors.0.is_empty(),
            "PASSIVE|DO_NOT_DISPLAY is silent, and so is an id with no record"
        );
    }

    #[test]
    fn learned_spell_adds_to_the_book_once() {
        let mut actions = PlayerActions::default();
        let mut bar = crate::windows::action::ActionSlots::default();
        let mut errors = crate::windows::action::signals::LinesSeen::default();
        learned_spell(
            6603,
            (&mut actions, &mut bar),
            None,
            &mut errors,
            &mut LearnedInTab::default(),
            live(),
            &no_bar(),
            &Default::default(),
        );
        assert!(actions.spells.contains(&6603));
        assert!(actions.dirty, "a new spell dirties the feed");

        actions.dirty = false;
        learned_spell(
            6603,
            (&mut actions, &mut bar),
            None,
            &mut errors,
            &mut LearnedInTab::default(),
            live(),
            &no_bar(),
            &Default::default(),
        );
        assert!(
            !actions.dirty,
            "re-learning a known spell is a no-op (insert returns false)"
        );
    }

    /// [`learned_spell`] then its first-rank slot write, for the registrar's gates and page.
    #[allow(clippy::too_many_arguments)]
    fn learn_and_place(
        spell_id: u32,
        (actions, bar): (&mut PlayerActions, &mut crate::windows::action::ActionSlots),
        spells: Option<&Spells>,
        errors: &mut crate::windows::action::signals::LinesSeen,
        tab_flash: &mut LearnedInTab,
        learner: Option<Learner>,
        net: &NetCommands,
        summons: &benilla_formats::SummonPropertiesCatalog,
    ) {
        let page = learned_spell(
            spell_id,
            (actions, &mut *bar),
            spells,
            errors,
            tab_flash,
            learner,
            net,
            summons,
        );
        // The bar's side of the step's drop; the cursor's is the VM's.
        if let Some(slot) = page.and_then(|p| learn_place::first_empty_slot(bar, p)) {
            bar.write_slot(slot, spell_id, net);
        }
    }

    /// What the sender saw, as `(wire slot, packed)`.
    fn sent(
        rx: &crossbeam_channel::Receiver<benilla_session::net::ClientCommand>,
    ) -> Vec<(u8, u32)> {
        rx.try_iter()
            .map(|c| match c {
                benilla_session::net::ClientCommand::SetActionButton { button, packed } => {
                    (button, packed)
                }
                other => panic!("a learn sends nothing but SetActionButton: {other:?}"),
            })
            .collect()
    }

    /// The registrar's auto-place (`0x542d44`..`0x542dcf`): a first rank at level 1 lands on the
    /// first empty main-bar button through the `PlaceAction` tail, so one
    /// `CMSG_SET_ACTION_BUTTON` leaves for that slot; a second learn of a second rank replaces it
    /// in place (`0x5aafd0`) and places nothing new.
    #[test]
    fn a_first_rank_is_placed_on_the_first_empty_button_and_sent() {
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (133, "Rank 1", 0x10000),
                (143, "Rank 2", 0x10000),
                (168, "Rank 1", 0x40), // Frost Armor: passive
            ]
            .into_iter()
            .map(|(id, rank, attributes)| {
                (
                    id,
                    benilla_formats::SpellDisplay {
                        id,
                        name: if id == 168 { "Frost Armor" } else { "Fireball" }.to_string(),
                        rank: Some(rank.to_string()),
                        attributes,
                        ..Default::default()
                    },
                )
            })
            .collect(),
        );
        let (tx, rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut actions = PlayerActions::default();
        let mut bar = crate::windows::action::ActionSlots::default();
        bar.buttons.insert(
            0,
            ActionButton {
                slot: 0,
                action: 6603,
                kind: ACTION_KIND_SPELL,
            },
        );
        let mut errors = crate::windows::action::signals::LinesSeen::default();
        let mut flash = LearnedInTab::default();

        learn_and_place(
            133,
            (&mut actions, &mut bar),
            Some(&spells),
            &mut errors,
            &mut flash,
            live(),
            &net,
            &Default::default(),
        );
        assert_eq!(bar.buttons[&1].action, 133, "slot 1 is the first empty");
        assert_eq!(
            sent(&rx),
            vec![(1, 133)],
            "the write leaves as a player drop would"
        );
        assert_eq!(errors.0.len(), 1, "announced");
        assert_eq!(flash.0, vec![133]);

        // The passive gate: nothing placed, nothing sent.
        actions.dirty = false;
        learn_and_place(
            168,
            (&mut actions, &mut bar),
            Some(&spells),
            &mut errors,
            &mut flash,
            live(),
            &net,
            &Default::default(),
        );
        assert!(!bar.buttons.contains_key(&2));
        assert!(sent(&rx).is_empty());

        // Rank 2: the rank-1 button becomes rank 2 (`0x5aafd0` runs before the registrar), and
        // the rank gate (`< 2`) places nothing more.
        learn_and_place(
            143,
            (&mut actions, &mut bar),
            Some(&spells),
            &mut errors,
            &mut flash,
            live(),
            &net,
            &Default::default(),
        );
        assert_eq!(bar.buttons[&1].action, 143);
        assert!(!bar.buttons.contains_key(&2));
        assert_eq!(sent(&rx), vec![(1, 143)]);

        // At level 11 the level gate closes: the book grows, the bar does not.
        actions.spells.clear();
        bar.buttons.remove(&1);
        learn_and_place(
            133,
            (&mut actions, &mut bar),
            Some(&spells),
            &mut errors,
            &mut flash,
            Some(Learner {
                level: 11,
                class: 8,
                form: 0,
            }),
            &net,
            &Default::default(),
        );
        assert!(actions.spells.contains(&133));
        assert!(!bar.buttons.contains_key(&1));
        assert!(sent(&rx).is_empty());
    }

    /// Each early exit still joins the book; only the plain spell is flashed and placed.
    #[test]
    fn hidden_recipe_companion_mount_and_unbooked_learns_stay_off_the_tab_and_bar() {
        use benilla_formats::{SpellDisplay, SummonPropertiesCatalog};
        let row = |id: u32, d: SpellDisplay| {
            (
                id,
                SpellDisplay {
                    id,
                    name: format!("Spell {id}"),
                    rank: Some("Rank 1".into()),
                    ..d
                },
            )
        };
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                row(
                    1001,
                    SpellDisplay {
                        attributes: 0x80,
                        ..Default::default()
                    },
                ),
                row(
                    1002,
                    SpellDisplay {
                        attributes: 0x20,
                        ..Default::default()
                    },
                ),
                row(
                    1003,
                    SpellDisplay {
                        effects: [28, 0, 0],
                        effect_misc_value_b: [41, 0, 0],
                        ..Default::default()
                    },
                ),
                row(
                    1004,
                    SpellDisplay {
                        effect_apply_aura: [78, 0, 0],
                        ..Default::default()
                    },
                ),
                row(
                    1005,
                    SpellDisplay {
                        attributes_ex4: 0x8000,
                        ..Default::default()
                    },
                ),
                row(1006, SpellDisplay::default()),
            ]
            .into_iter()
            .collect(),
        );
        let summons = SummonPropertiesCatalog::from_slots([(41, 5)]);
        // (spell, says a line, flashed and placed)
        for (id, line, shown) in [
            (1001, None, false),
            (1002, Some("ERR_LEARN_RECIPE_S"), false),
            (1003, None, false),
            (1004, None, false),
            (1005, Some("ERR_LEARN_SPELL_S"), false),
            (1006, Some("ERR_LEARN_SPELL_S"), true),
        ] {
            let mut actions = PlayerActions::default();
            let mut bar = crate::windows::action::ActionSlots::default();
            let mut errors = crate::windows::action::signals::LinesSeen::default();
            let mut flash = LearnedInTab::default();
            learn_and_place(
                id,
                (&mut actions, &mut bar),
                Some(&spells),
                &mut errors,
                &mut flash,
                live(),
                &no_bar(),
                &summons,
            );
            assert!(actions.spells.contains(&id), "{id} joins the book");
            assert_eq!(errors.0.first().map(|e| e.key), line, "{id}'s line");
            assert_eq!(!flash.0.is_empty(), shown, "{id}'s tab flash");
            assert_eq!(bar.buttons.contains_key(&0), shown, "{id}'s button");
        }
    }

    /// Before our player streams, the pair is buffered and replayed with the live flag clear (`0x6e7fc5`): the book only.
    #[test]
    fn a_learn_before_the_player_is_book_only() {
        let spells = catalog_with(
            133,
            benilla_formats::SpellDisplay {
                name: "Fireball".to_string(),
                rank: Some("Rank 1".to_string()),
                ..Default::default()
            },
        );
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut actions = PlayerActions::default();
        let mut bar = crate::windows::action::ActionSlots::default();
        let mut errors = crate::windows::action::signals::LinesSeen::default();
        let mut flash = LearnedInTab::default();
        learned_spell(
            133,
            (&mut actions, &mut bar),
            Some(&spells),
            &mut errors,
            &mut flash,
            None,
            &NetCommands(tx),
            &Default::default(),
        );
        assert!(actions.spells.contains(&133));
        assert!(bar.buttons.is_empty(), "no button");
        assert!(sent(&rx).is_empty());
        assert!(errors.0.is_empty(), "no line");
        assert!(flash.0.is_empty(), "no flash");
    }

    /// A rank-up moves the book and marks the store dirty; the bar follows in
    /// `windows::action::ranks`.
    #[test]
    fn superceded_spell_swaps_the_book_and_leaves_the_bar_to_the_rank_pass() {
        let mut actions = PlayerActions::default();
        let mut bar = crate::windows::action::ActionSlots::default();
        actions.spells.insert(78); // Heroic Strike rank 1, known
        bar.buttons.insert(
            0,
            ActionButton {
                slot: 0,
                action: 78,
                kind: ACTION_KIND_SPELL,
            },
        );

        superceded_spell(
            78,
            284,
            &mut actions,
            None,
            &mut crate::windows::action::signals::LinesSeen::default(),
            &mut LearnedInTab::default(),
        );

        assert!(
            !actions.spells.contains(&78),
            "the old rank leaves the book"
        );
        assert!(
            actions.spells.contains(&284),
            "the new rank enters the book"
        );
        assert_eq!(
            bar.buttons[&0].action, 78,
            "the bar follows from the book, not from here"
        );
        assert!(actions.dirty, "…and `dirty` is what makes it follow");
    }

    /// A proc landing mid-cast (Chilled, 6136) is our own cast, but its GO must not finish the
    /// running Fireball bar: the edge is keyed to our `Casting`.
    #[test]
    fn every_go_reaches_the_unit_cast_feed() {
        use crate::units::combat_text::CombatTextSpawn;
        use crate::units::creature_anim::Casting;
        use benilla_session::net::{Guid, SelfPlayer};
        use bevy::ecs::system::RunSystemOnce;

        let mut app = App::new();
        app.add_message::<CastEvent>()
            .add_message::<SpellGoTargets>()
            .add_message::<CombatTextSpawn>()
            .add_message::<crate::units::creature_anim::SheathRequest>()
            .add_message::<crate::player::StandStateRequest>()
            .init_resource::<GuidIndex>()
            .init_resource::<SelfGuid>()
            .init_resource::<crate::ui_host::script::live::UiEvents>()
            .init_resource::<PendingCast>()
            .init_resource::<QueuedMeleeSpell>()
            .init_resource::<Cooldowns>()
            .init_resource::<crate::spell::SpellModifiers>()
            .init_resource::<crate::windows::pet::PetBar>()
            .init_resource::<AutoRepeatActive>()
            .init_resource::<crate::items::Items>();

        // The self player mid-cast on Fireball (133): the bar is up, `Casting{133}` marks it.
        let self_e = app
            .world_mut()
            .spawn((
                Guid(10),
                SelfPlayer,
                Casting {
                    spell_id: 133,
                    cast_count: 0,
                    until: None,
                    listed: true,
                    hidden: false,
                },
                ObjectStore::default(),
            ))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(10, self_e);
        app.world_mut().resource_mut::<SelfGuid>().0 = Some(10);

        // One `spell_go` call, parameterized by the completing spell id.
        let fire_go = |app: &mut App, go_spell: u32, here: bool, flags: u32| {
            let (tx, _rx) = crossbeam_channel::unbounded();
            app.world_mut()
                .run_system_once(
                    move |mut commands: Commands,
                          index: Res<GuidIndex>,
                          casting: Query<&Casting>,
                          mut cast_events: MessageWriter<CastEvent>,
                          mut go_targets: MessageWriter<SpellGoTargets>,
                          self_guid: Res<SelfGuid>,
                          stores: Query<&mut ObjectStore>,
                          mut cast_bar: ResMut<crate::ui_host::script::live::UiEvents>,
                          mut pending: ResMut<PendingCast>,
                          mut queued_melee: ResMut<QueuedMeleeSpell>,
                          mut cooldowns: ResMut<Cooldowns>,
                          mut pet_bar: ResMut<crate::windows::pet::PetBar>,
                          mut items: ResMut<crate::items::Items>,
                          mut sheath: MessageWriter<crate::units::creature_anim::SheathRequest>| {
                        let net_commands = benilla_session::net::NetCommands(tx.clone());
                        spell_go(
                            10,
                            0,
                            go_spell,
                            flags,
                            0,
                            vec![],
                            vec![],
                            Vec::new(),
                            None,
                            None,
                            (0, None, None, Vec::new(), here),
                            None,
                            None,
                            None,
                            &mut commands,
                            &index,
                            &casting,
                            &mut cast_events,
                            &mut go_targets,
                            &self_guid,
                            &stores,
                            &mut cast_bar,
                            &mut pending,
                            &mut queued_melee,
                            &mut crate::windows::loot::LootLatch::default(),
                            (
                                &mut cooldowns,
                                None,
                                (&mut items, None),
                                &net_commands,
                                &mut pet_bar,
                                &crate::spell::SpellModifiers::default(),
                            ),
                            (
                                &mut crate::spell::AutoRepeatActive::default(),
                                &mut sheath,
                                (false, Default::default()),
                            ),
                            1,
                        );
                    },
                )
                .unwrap();
        };

        // Every GO reaches the feed, a proc's (6136) too; the feed ends only the running cast,
        // keyed by spell and castCount (`0x7fee38`).
        fire_go(&mut app, 6136, true, 0);
        let kinds = |app: &mut App| -> Vec<CastEventKind> {
            app.world_mut()
                .resource_mut::<Messages<CastEvent>>()
                .drain()
                .map(|e| e.kind)
                .collect()
        };
        let foreign = [
            CastEventKind::OtherEnd,
            CastEventKind::Go { ends_cast: false },
        ];
        assert_eq!(kinds(&mut app), foreign, "another cast's end leaves ours");
        // A hidden go passes the end by, our own spell's too (`0x80e741`-`0x80e747`).
        fire_go(&mut app, 133, true, 1);
        assert_eq!(kinds(&mut app), [CastEventKind::Go { ends_cast: false }]);
        assert!(app.world().get::<Casting>(self_e).is_some());
        fire_go(&mut app, 133, true, 0);
        assert_eq!(kinds(&mut app), [CastEventKind::Go { ends_cast: true }]);
        assert!(app.world().get::<Casting>(self_e).is_none());
        let go = |spell_id, cast_flags| CastBarEdge::Go {
            caster: 10,
            spell_id,
            cast_count: 0,
            cast_flags,
        };
        assert_eq!(
            app.world()
                .resource::<crate::ui_host::script::live::UiEvents>()
                .cast_edges(),
            vec![go(6136, 0), go(133, 1), go(133, 0)]
        );

        // A dest on a transport not here (`0x80e647`): the finish releases the pending cast (`0x80e666`), the cast state stays, and no feed edge.
        app.world_mut().entity_mut(self_e).insert(Casting {
            spell_id: 10,
            cast_count: 0,
            until: None,
            listed: true,
            hidden: false,
        });
        app.world_mut().resource_mut::<PendingCast>().arm(10, 0);
        fire_go(&mut app, 10, false, 0);
        assert_eq!(
            app.world()
                .resource::<crate::ui_host::script::live::UiEvents>()
                .cast_edges()
                .len(),
            3
        );
        assert_eq!(app.world().resource::<PendingCast>().committed(), Some(10));
        crate::ui_host::script::live::fire_handler_events(app.world_mut());
        assert_eq!(app.world().resource::<PendingCast>().committed(), None);
        // Held, but its pending cast is no longer listed (`0x805f30`).
        assert_eq!(
            app.world()
                .get::<Casting>(self_e)
                .map(|c| (c.spell_id, c.listed)),
            Some((10, false))
        );

        // One `spell_start` call: (count, spell, cast time).
        let start = |app: &mut App, count: u8, spell: u32, cast_ms: u32, flags: u32| {
            app.world_mut()
                .run_system_once(
                    move |mut commands: Commands,
                          index: Res<GuidIndex>,
                          casting: Query<&Casting>,
                          mut cast_events: MessageWriter<CastEvent>,
                          self_guid: Res<SelfGuid>,
                          mut cast_bar: ResMut<crate::ui_host::script::live::UiEvents>| {
                        spell_start(
                            10,
                            count,
                            spell,
                            flags,
                            cast_ms,
                            None,
                            0,
                            None,
                            None,
                            &mut commands,
                            &index,
                            &casting,
                            &mut cast_events,
                            &self_guid,
                            false,
                            &mut cast_bar,
                            None,
                            None,
                            2,
                        );
                    },
                )
                .unwrap();
        };
        let held = |app: &App| {
            app.world()
                .get::<Casting>(self_e)
                .map(|c| (c.spell_id, c.cast_count, c.listed))
        };

        // An instant leaves another spell's held state (`0x8053cd`).
        start(&mut app, 1, 6136, 0, 0);
        assert_eq!(held(&app), Some((10, 0, false)));
        // A timed start of another spell replaces it (`0x80544e`).
        start(&mut app, 1, 133, 2500, 0);
        assert_eq!(held(&app), Some((133, 1, true)));
        // A same-spell restart keeps the held count.
        start(&mut app, 2, 133, 2500, 0);
        assert_eq!(held(&app), Some((133, 1, true)));
        // The end of another count leaves it; its own count clears it (`0x7fed81`).
        fire_go(&mut app, 133, true, 0);
        assert_eq!(held(&app), Some((133, 1, true)));
        app.world_mut().entity_mut(self_e).insert(Casting {
            spell_id: 133,
            cast_count: 0,
            until: None,
            listed: true,
            hidden: false,
        });
        fire_go(&mut app, 133, true, 0);
        assert_eq!(held(&app), None);
        // With none held, an instant sets it.
        start(&mut app, 3, 6136, 0, 0);
        assert_eq!(held(&app), Some((6136, 3, true)));
        // A hidden start (`castFlags & 1`) leaves it, with no precast edge (`0x80694e`).
        app.world_mut()
            .resource_mut::<Messages<CastEvent>>()
            .clear();
        start(&mut app, 4, 133, 2500, 0x1);
        assert_eq!(held(&app), Some((6136, 3, true)));
        assert!(app.world().resource::<Messages<CastEvent>>().is_empty());
    }

    /// Our sent trajectory cast's start sets no cast state and plays no precast (`0x8053cd`
    /// skips a trajectory-marked cast): the Glaive Thrower's precast LoadThrown cut its throw
    /// short. The same start on a caster with no local trajectory cast sets both.
    #[test]
    fn our_trajectory_cast_s_start_sets_no_state_and_plays_no_precast() {
        use crate::units::creature_anim::Casting;
        use bevy::ecs::system::RunSystemOnce;
        const THROW: u32 = 66456;
        const VEHICLE: u64 = 0x2A;

        let mut app = App::new();
        app.add_message::<CastEvent>()
            .init_resource::<GuidIndex>()
            .init_resource::<SelfGuid>()
            .init_resource::<crate::ui_host::script::live::UiEvents>()
            .init_resource::<crate::units::vehicle::LocalTrajectoryGos>();
        let vehicle = app
            .world_mut()
            .spawn(benilla_session::net::Guid(VEHICLE))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(VEHICLE, vehicle);
        app.world_mut().resource_mut::<SelfGuid>().0 = Some(10);
        let start = |app: &mut App| {
            app.world_mut()
                .run_system_once(
                    move |mut commands: Commands,
                          index: Res<GuidIndex>,
                          casting: Query<&Casting>,
                          mut cast_events: MessageWriter<CastEvent>,
                          self_guid: Res<SelfGuid>,
                          mut cast_bar: ResMut<crate::ui_host::script::live::UiEvents>,
                          local: Res<crate::units::vehicle::LocalTrajectoryGos>| {
                        spell_start(
                            VEHICLE,
                            3,
                            THROW,
                            0,
                            0,
                            None,
                            0,
                            None,
                            None,
                            &mut commands,
                            &index,
                            &casting,
                            &mut cast_events,
                            &self_guid,
                            false,
                            &mut cast_bar,
                            None,
                            Some(&local),
                            2,
                        );
                    },
                )
                .unwrap();
            let edges: Vec<CastEventKind> = app
                .world_mut()
                .resource_mut::<Messages<CastEvent>>()
                .drain()
                .map(|e| e.kind)
                .collect();
            (app.world().get::<Casting>(vehicle).is_some(), edges)
        };

        app.world_mut()
            .resource_mut::<crate::units::vehicle::LocalTrajectoryGos>()
            .record(vehicle, THROW, 0.0, 0);
        assert_eq!(
            start(&mut app),
            (false, vec![CastEventKind::Start { visuals: false }]),
            "our sent throw"
        );
        app.world_mut()
            .resource_mut::<crate::units::vehicle::LocalTrajectoryGos>()
            .take(vehicle, THROW);
        assert_eq!(
            start(&mut app),
            (true, vec![CastEventKind::Start { visuals: true }]),
            "a start with no local trajectory cast"
        );
    }

    /// The send's hidden state against the server: its own start, by count and spell (`0x8051a9`),
    /// takes it over and plays no precast again (`0x805344`); another cast's start clears it and sets its
    /// own, with the precast (`0x805392`); a failure before any start clears it by spell, the
    /// send's count being the writer's (`0x7fed81`). A start that sets no state plays none.
    #[test]
    fn a_sent_state_gives_way_to_the_servers_start_or_failure() {
        use crate::units::creature_anim::Casting;
        use benilla_session::net::{Guid, SelfPlayer};
        use bevy::ecs::system::RunSystemOnce;

        let mut app = App::new();
        app.add_message::<CastEvent>()
            .init_resource::<GuidIndex>()
            .init_resource::<SelfGuid>()
            .init_resource::<crate::windows::action::RefusalsSeen>()
            .init_resource::<crate::ui_host::script::live::UiEvents>()
            .init_resource::<PendingCast>()
            .init_resource::<QueuedMeleeSpell>()
            .init_resource::<Cooldowns>()
            .init_resource::<AutoRepeatActive>();
        let self_e = app.world_mut().spawn((Guid(10), SelfPlayer)).id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(10, self_e);
        app.world_mut().resource_mut::<SelfGuid>().0 = Some(10);
        let hold = |app: &mut App, spell_id: u32, cast_count: u8, hidden: bool| {
            app.world_mut().entity_mut(self_e).insert(Casting {
                spell_id,
                cast_count,
                until: None,
                listed: true,
                hidden,
            });
        };
        let start = |app: &mut App, count: u8, spell: u32, cast_ms: u32| {
            app.world_mut()
                .run_system_once(
                    move |mut commands: Commands,
                          index: Res<GuidIndex>,
                          casting: Query<&Casting>,
                          mut cast_events: MessageWriter<CastEvent>,
                          self_guid: Res<SelfGuid>,
                          mut cast_bar: ResMut<crate::ui_host::script::live::UiEvents>| {
                        spell_start(
                            10,
                            count,
                            spell,
                            0,
                            cast_ms,
                            None,
                            0,
                            None,
                            None,
                            &mut commands,
                            &index,
                            &casting,
                            &mut cast_events,
                            &self_guid,
                            false,
                            &mut cast_bar,
                            None,
                            None,
                            2,
                        );
                    },
                )
                .unwrap();
        };
        let (tx, _rx) = crossbeam_channel::unbounded();
        let fail = |app: &mut App, count: u8, spell: u32| {
            let tx = tx.clone();
            app.world_mut()
                .run_system_once(
                    move |mut commands: Commands,
                          self_guid: Res<SelfGuid>,
                          index: Res<GuidIndex>,
                          casting: Query<&Casting>,
                          mut cast_events: MessageWriter<CastEvent>,
                          mut pending: ResMut<PendingCast>,
                          mut queued_melee: ResMut<QueuedMeleeSpell>,
                          mut cooldowns: ResMut<Cooldowns>,
                          mut auto_repeat: ResMut<AutoRepeatActive>| {
                        cast_result(
                            (spell, count, 0x1e),
                            false,
                            Some(0x1e),
                            &mut commands,
                            &self_guid,
                            &index,
                            &casting,
                            &mut cast_events,
                            &mut pending,
                            &mut queued_melee,
                            &mut cooldowns,
                            &mut auto_repeat,
                            None,
                            &benilla_session::net::NetCommands(tx.clone()),
                            1,
                            &mut Vec::new(),
                            true,
                            true,
                        );
                    },
                )
                .unwrap();
        };
        let held = |app: &App| {
            app.world()
                .get::<Casting>(self_e)
                .map(|c| (c.spell_id, c.cast_count, c.hidden))
        };
        let edges = |app: &mut App| -> Vec<CastEventKind> {
            app.world_mut()
                .resource_mut::<Messages<CastEvent>>()
                .drain()
                .map(|e| e.kind)
                .collect()
        };

        // Our own start: its count, no longer hidden, no second precast.
        hold(&mut app, 133, 5, true);
        start(&mut app, 5, 133, 2500);
        assert_eq!(held(&app), Some((133, 5, false)));
        assert_eq!(edges(&mut app), [CastEventKind::Start { visuals: false }]);

        // Another cast's start, an instant too, replaces a sent state with its precast; the same
        // spell under another count is another cast (`0x8051a9`).
        let replaced = [
            CastEventKind::Replaced,
            CastEventKind::Start { visuals: true },
        ];
        for spell in [133, 6136] {
            hold(&mut app, 133, 0, true);
            start(&mut app, 6, spell, 0);
            assert_eq!(held(&app), Some((spell, 6, false)));
            assert_eq!(edges(&mut app), replaced, "{spell}");
        }
        // Over a started state the instant sets nothing and plays no precast.
        start(&mut app, 7, 116, 0);
        assert_eq!(held(&app), Some((6136, 6, false)));
        assert_eq!(edges(&mut app), [CastEventKind::Start { visuals: false }]);

        // A failure before the start ends a sent state by spell.
        hold(&mut app, 133, 0, true);
        fail(&mut app, 9, 133);
        assert_eq!(held(&app), None);
        // A started state wants its own count: a refused re-press ends nothing (`0x7fed91`).
        hold(&mut app, 133, 1, false);
        edges(&mut app);
        fail(&mut app, 9, 133);
        assert_eq!(held(&app), Some((133, 1, false)));
        let refused = CastEventKind::Fail {
            interrupt: false,
            wire_reason: 0x1e,
            ends_cast: false,
        };
        assert_eq!(edges(&mut app), [refused]);
        fail(&mut app, 1, 133);
        assert_eq!(held(&app), None);
    }

    /// A start clears the held cast's state ahead of its own precast in two cases: over a hidden state
    /// of another cast, whatever its own time (`0x805384`-`0x805392`), and over any other spell's when
    /// it is timed and shows a bar (`0x805409`-`0x80545c`); a ranged slot shows none (`0x80541c`).
    #[test]
    fn a_start_clears_the_held_cast_before_its_own_visuals() {
        use crate::units::creature_anim::{CastEventKind, Casting};
        use bevy::ecs::system::RunSystemOnce;
        const HELD: u32 = 133;
        const OTHER: u32 = 116;
        const RANGED: u32 = 75;
        let mut spells = crate::windows::action::Spells::empty_for_tests();
        let display = |attributes| benilla_formats::SpellDisplay {
            attributes,
            ..Default::default()
        };
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (HELD, display(0)),
                (OTHER, display(0)),
                (RANGED, display(2)),
            ]
            .into(),
        );
        let sets = [
            CastEventKind::Replaced,
            CastEventKind::Start { visuals: true },
        ];
        let keeps = [CastEventKind::Start { visuals: false }];
        // The held cast's count is 1.
        for (held, count, spell, cast_ms, want) in [
            (None, 2, OTHER, 2500, &sets[1..]),
            (Some(true), 2, OTHER, 0, &sets[..]),
            (Some(true), 2, OTHER, 2500, &sets[..]),
            (Some(true), 2, RANGED, 500, &sets[..]),
            (Some(false), 2, OTHER, 2500, &sets[..]),
            (Some(false), 2, OTHER, 0, &keeps[..]),
            (Some(false), 2, RANGED, 500, &keeps[..]),
            (Some(false), 2, HELD, 2500, &keeps[..]),
            // The hidden cast's own start, by count and spell (`0x8051a9`, `0x8051ae`).
            (Some(true), 1, HELD, 2500, &keeps[..]),
            (Some(true), 2, HELD, 2500, &sets[..]),
            (Some(true), 2, HELD, 0, &sets[..]),
            (Some(true), 1, OTHER, 0, &sets[..]),
        ] {
            let mut app = App::new();
            app.add_message::<CastEvent>()
                .init_resource::<GuidIndex>()
                .insert_resource(SelfGuid(Some(20)))
                .init_resource::<crate::ui_host::script::live::UiEvents>()
                .insert_resource(spells.clone());
            let caster = app.world_mut().spawn(benilla_session::net::Guid(20)).id();
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(20, caster);
            if let Some(hidden) = held {
                app.world_mut().entity_mut(caster).insert(Casting {
                    spell_id: HELD,
                    cast_count: 1,
                    until: None,
                    listed: true,
                    hidden,
                });
            }
            app.world_mut()
                .run_system_once(
                    move |mut commands: Commands,
                          index: Res<GuidIndex>,
                          casting: Query<&Casting>,
                          mut cast_events: MessageWriter<CastEvent>,
                          self_guid: Res<SelfGuid>,
                          spells: Res<crate::windows::action::Spells>,
                          mut ui: ResMut<crate::ui_host::script::live::UiEvents>| {
                        spell_start(
                            20,
                            count,
                            spell,
                            0,
                            cast_ms,
                            None,
                            0,
                            None,
                            None,
                            &mut commands,
                            &index,
                            &casting,
                            &mut cast_events,
                            &self_guid,
                            false,
                            &mut ui,
                            Some(&spells),
                            None,
                            7,
                        );
                    },
                )
                .unwrap();
            let edges: Vec<CastEvent> = app
                .world_mut()
                .resource_mut::<Messages<CastEvent>>()
                .drain()
                .collect();
            let kinds: Vec<CastEventKind> = edges.iter().map(|e| e.kind).collect();
            let told = format!("{spell} count {count} of {cast_ms} ms over {held:?}");
            assert_eq!(kinds, want, "{told}");
            // The clear reads the new spell's kit (`0x80538c`, `0x805459`).
            assert!(edges.iter().all(|e| (e.spell_id, e.seq) == (spell, 7)));
            let now = app.world().get::<Casting>(caster).map(|c| c.spell_id);
            let set = want.last() == Some(&CastEventKind::Start { visuals: true });
            assert_eq!(now, Some(if set { spell } else { HELD }), "{told}");
        }
    }

    /// Our sent trajectory cast's start clears another hidden state too (`0x805384`-`0x805392`), then
    /// takes no free one (`0x8053d6`) unless it is timed and shows a bar, behind a clear of its own
    /// (`0x805409`-`0x80547d`).
    #[test]
    fn a_trajectory_casts_start_clears_a_hidden_state_and_sets_none() {
        use crate::units::creature_anim::{CastEventKind, Casting};
        use bevy::ecs::system::RunSystemOnce;
        const HELD: u32 = 133;
        const SHOT: u32 = 62306;
        let sets = CastEventKind::Start { visuals: true };
        let none = CastEventKind::Start { visuals: false };
        for (held, cast_ms, want, now) in [
            (None, 0, vec![none], None),
            (Some(true), 0, vec![CastEventKind::Replaced, none], None),
            (Some(false), 0, vec![none], Some(HELD)),
            (None, 1500, vec![CastEventKind::Replaced, sets], Some(SHOT)),
            (
                Some(true),
                1500,
                vec![CastEventKind::Replaced, sets],
                Some(SHOT),
            ),
        ] {
            let mut app = App::new();
            app.add_message::<CastEvent>()
                .init_resource::<GuidIndex>()
                .insert_resource(SelfGuid(Some(20)))
                .init_resource::<crate::ui_host::script::live::UiEvents>();
            let caster = app.world_mut().spawn(benilla_session::net::Guid(20)).id();
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(20, caster);
            if let Some(hidden) = held {
                app.world_mut().entity_mut(caster).insert(Casting {
                    spell_id: HELD,
                    cast_count: 1,
                    until: None,
                    listed: true,
                    hidden,
                });
            }
            let mut sent = crate::units::vehicle::LocalTrajectoryGos::default();
            sent.record(caster, SHOT, 0.0, 1);
            app.insert_resource(sent);
            app.world_mut()
                .run_system_once(
                    move |mut commands: Commands,
                          index: Res<GuidIndex>,
                          casting: Query<&Casting>,
                          mut cast_events: MessageWriter<CastEvent>,
                          self_guid: Res<SelfGuid>,
                          sent: Res<crate::units::vehicle::LocalTrajectoryGos>,
                          mut ui: ResMut<crate::ui_host::script::live::UiEvents>| {
                        spell_start(
                            20,
                            2,
                            SHOT,
                            0,
                            cast_ms,
                            None,
                            0,
                            None,
                            None,
                            &mut commands,
                            &index,
                            &casting,
                            &mut cast_events,
                            &self_guid,
                            false,
                            &mut ui,
                            None,
                            Some(&sent),
                            7,
                        );
                    },
                )
                .unwrap();
            let kinds: Vec<_> = app
                .world_mut()
                .resource_mut::<Messages<CastEvent>>()
                .drain()
                .map(|e| e.kind)
                .collect();
            let told = format!("{cast_ms} ms over {held:?}");
            assert_eq!(kinds, want, "{told}");
            let state = app.world().get::<Casting>(caster).map(|c| c.spell_id);
            assert_eq!(state, now, "{told}");
        }
    }

    /// Our channel's start and its server end (`MSG_CHANNEL_UPDATE(0)`) arm and close
    /// [`ActiveChannel`] and reach the unit-cast feed with our guid; another caster's channel
    /// reaches the feed and leaves our mirror alone.
    #[test]
    fn a_channel_arms_the_mirror_and_feeds_its_edges() {
        const BLIZZARD: u32 = 10;
        let t0 = Instant::now();
        let mut feed = crate::ui_host::script::live::UiEvents::default();
        let mut channel = ActiveChannel::default();
        channel_start(10, true, true, BLIZZARD, 8_000, &mut channel, &mut feed);
        assert_eq!(
            channel.current(t0 + Duration::from_secs(1)),
            Some(BLIZZARD),
            "the mirror is armed while the channel runs"
        );
        channel_update(10, true, 0, &mut channel, &mut feed);
        assert_eq!(
            channel.current(t0 + Duration::from_secs(1)),
            None,
            "update 0 closes the mirror, so the action button unlights"
        );
        channel_start(0x42, false, true, BLIZZARD, 8_000, &mut channel, &mut feed);
        assert_eq!(channel.current(t0 + Duration::from_secs(1)), None);
        assert_eq!(
            feed.cast_edges(),
            vec![
                CastBarEdge::ChannelStart {
                    caster: 10,
                    spell_id: BLIZZARD,
                    duration_ms: 8_000
                },
                CastBarEdge::ChannelUpdate {
                    caster: 10,
                    remaining_ms: 0
                },
                CastBarEdge::ChannelStart {
                    caster: 0x42,
                    spell_id: BLIZZARD,
                    duration_ms: 8_000
                },
            ]
        );
    }

    /// `UNIT_FIELD_CHARMEDBY` / `SUMMONEDBY` / `CREATEDBY`, two dwords each.
    const CHARMEDBY: u16 = benilla_protocol::field::FIELD_UNIT_CHARMEDBY;
    const SUMMONEDBY: u16 = benilla_protocol::field::FIELD_UNIT_SUMMONEDBY;
    const CREATEDBY: u16 = benilla_protocol::field::FIELD_UNIT_CREATEDBY;

    /// A unit store whose `field` pair names `owner`.
    fn owned(field: u16, owner: u64) -> ObjectStore {
        ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
            (field, owner as u32),
            (field + 1, (owner >> 32) as u32),
        ]))
    }

    /// One SPELL_GO of `display` (as spell 2649) by `caster` in a world holding us (guid 10) and,
    /// when given, the casting item; `mods` is the player's table. Returns the player bank's and
    /// the pet bank's armed durations, the pet bar's repaint count and the pet list's generation.
    fn go_cooldowns(
        caster: u64,
        store: ObjectStore,
        item: Option<(u64, ObjectStore)>,
        display: fn() -> benilla_formats::SpellDisplay,
        mods: crate::spell::SpellModifiers,
    ) -> (u32, u32, u32, u64) {
        go_cooldowns_flagged(caster, store, item, display, mods, 0)
    }

    /// [`go_cooldowns`] with the GO's `castFlags`. The list was collected just now, so this GO
    /// sweeps no record.
    fn go_cooldowns_flagged(
        caster: u64,
        store: ObjectStore,
        item: Option<(u64, ObjectStore)>,
        display: impl Fn() -> benilla_formats::SpellDisplay,
        mods: crate::spell::SpellModifiers,
        cast_flags: u32,
    ) -> (u32, u32, u32, u64) {
        use crate::units::combat_text::CombatTextSpawn;
        use crate::units::creature_anim::Casting;
        use benilla_session::net::{Guid, SelfPlayer};
        use bevy::ecs::system::RunSystemOnce;

        const SPELL: u32 = 2649;
        let spells = crate::windows::action::Spells {
            power_displays: Default::default(),
            difficulties: Default::default(),
            instance_difficulty: Default::default(),
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(SPELL, display())].into_iter().collect(),
            ),
            forms: Default::default(),
            ranges: Default::default(),
            cast_times: Default::default(),
            durations: Default::default(),
            radii: Default::default(),
        };
        let mut app = App::new();
        app.add_message::<CastEvent>()
            .add_message::<SpellGoTargets>()
            .add_message::<CombatTextSpawn>()
            .add_message::<crate::units::creature_anim::SheathRequest>()
            .add_message::<crate::player::StandStateRequest>()
            .init_resource::<GuidIndex>()
            .init_resource::<SelfGuid>()
            .init_resource::<crate::ui_host::script::live::UiEvents>()
            .init_resource::<PendingCast>()
            .init_resource::<QueuedMeleeSpell>()
            .init_resource::<Cooldowns>()
            .init_resource::<crate::spell::SpellModifiers>()
            .init_resource::<crate::windows::pet::PetBar>()
            .init_resource::<crate::items::Items>();
        app.world_mut()
            .resource_mut::<Cooldowns>()
            .collect_due(Instant::now());
        let self_e = app
            .world_mut()
            .spawn((Guid(10), SelfPlayer, ObjectStore::default()))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(10, self_e);
        if caster != 10 {
            let caster_e = app.world_mut().spawn((Guid(caster), store)).id();
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(caster, caster_e);
        }
        let item_caster = item.map(|(guid, item_store)| {
            let e = app.world_mut().spawn((Guid(guid), item_store)).id();
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(guid, e);
            guid
        });
        app.world_mut().resource_mut::<SelfGuid>().0 = Some(10);

        let (tx, _rx) = crossbeam_channel::unbounded();
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands,
                      index: Res<GuidIndex>,
                      casting: Query<&Casting>,
                      mut cast_events: MessageWriter<CastEvent>,
                      mut go_targets: MessageWriter<SpellGoTargets>,
                      self_guid: Res<SelfGuid>,
                      stores: Query<&mut ObjectStore>,
                      mut cast_bar: ResMut<crate::ui_host::script::live::UiEvents>,
                      mut pending: ResMut<PendingCast>,
                      mut queued_melee: ResMut<QueuedMeleeSpell>,
                      mut cooldowns: ResMut<Cooldowns>,
                      mut pet_bar: ResMut<crate::windows::pet::PetBar>,
                      mut items: ResMut<crate::items::Items>,
                      mut sheath: MessageWriter<crate::units::creature_anim::SheathRequest>| {
                    let net_commands = benilla_session::net::NetCommands(tx.clone());
                    spell_go(
                        caster,
                        0,
                        SPELL,
                       cast_flags,
                        0,
                        vec![],
                        vec![],
                        Vec::new(),
                        None,
                        None,
                        (0, None, None, Vec::new(), true),
                        None,
                        item_caster.or(Some(caster)),
                        None,
                        &mut commands,
                        &index,
                        &casting,
                        &mut cast_events,
                        &mut go_targets,
                        &self_guid,
                        &stores,
                        &mut cast_bar,
                        &mut pending,
                        &mut queued_melee,
                        &mut crate::windows::loot::LootLatch::default(),
                        (
                            &mut cooldowns,
                            Some(&spells),
                            (&mut items, None),
                            &net_commands,
                            &mut pet_bar,
                            &mods,
                        ),
                        (
                            &mut crate::spell::AutoRepeatActive::default(),
                            &mut sheath,
                            (false, Default::default()),
                        ),
                        1,
                    );
                },
            )
            .unwrap();
        let now = Instant::now();
        let armed = |c: &Cooldowns| c.info(SPELL, 0, Some(&display()), now).duration_ms;
        let world = app.world();
        (
            armed(world.resource::<Cooldowns>()),
            armed(&world.resource::<crate::windows::pet::PetBar>().cooldowns),
            world.resource::<crate::windows::pet::PetBar>().bar_signals,
            world
                .resource::<crate::windows::pet::PetBar>()
                .cooldowns
                .generation,
        )
    }

    /// A chest's open arms the latch and kneels us in its turn (`0x6d654b`), a door's neither.
    #[test]
    fn a_chests_open_kneels_our_base() {
        const DOOR: i32 = 0;
        for (kind, arms) in [(GO_TYPE_CHEST, true), (DOOR, false)] {
            let mut world = World::new();
            world.init_resource::<crate::ui_host::script::live::UiEvents>();
            let me = world.spawn(SelfPlayer).id();
            let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1,
                (kind as u32) << 8,
            )]));
            let mut latch = crate::windows::loot::LootLatch::default();
            let mut ui = world.resource_mut::<crate::ui_host::script::live::UiEvents>();
            arm_chest_loot(9, Some(&store), &mut latch, &mut *ui);
            assert_eq!(latch.0, arms.then_some(9));
            crate::ui_host::script::live::fire_handler_events(&mut world);
            let told = world.get::<crate::units::creature_anim::RepickCue>(me);
            assert_eq!(told.is_some(), arms, "type {kind}");
        }
    }

    /// Growl's shape: a 5 s recovery, no category.
    fn growl() -> benilla_formats::SpellDisplay {
        benilla_formats::SpellDisplay {
            name: "Growl".into(),
            recovery_ms: 5000,
            ..Default::default()
        }
    }

    /// The GO's pet leg arms the pet's bank, never the player's; the owner read falls back to
    /// SUMMONEDBY, not CREATEDBY; a stranger's cast arms neither.
    #[test]
    fn a_pets_own_go_arms_the_pet_bank_and_only_the_pet_bank() {
        let fire = |caster: u64, store: ObjectStore| {
            let (player, pet, signals, generation) = go_cooldowns(
                caster,
                store,
                None,
                growl,
                crate::spell::SpellModifiers::default(),
            );
            (player > 0, pet > 0, signals, generation)
        };

        // Our pet: the PET bank only. The insert moves the list's generation, which is the flush's
        // edge, and signals no `PET_BAR_UPDATE`.
        let (player, pet, signals, generation) = fire(20, owned(SUMMONEDBY, 10));
        assert!(pet, "our pet's GO arms the pet bank");
        assert!(!player, "…and never the player's");
        assert_eq!(generation, 1, "the pet list's flush edge");
        assert_eq!(signals, 0, "the bar's own signal is not the GO's");

        // A charm reads CHARMEDBY first: the same leg, the other field.
        let (_, charmed, _, _) = fire(20, owned(CHARMEDBY, 10));
        assert!(charmed, "a charmed unit's GO arms it too");

        // A totem carries CREATEDBY and no SUMMONEDBY: the reference would accept it, the reference
        // does not.
        let (_, totem, _, _) = fire(30, owned(CREATEDBY, 10));
        assert!(!totem, "CREATEDBY alone is not this leg's owner test");

        // Somebody else's pet: neither bank, no flush.
        let (p2, pet2, _, generation) = fire(40, owned(SUMMONEDBY, 99));
        assert!(!p2 && !pet2, "a stranger's pet arms nothing");
        assert_eq!(generation, 0, "and moves no edge");
    }

    /// The 133/1500 GCD of `ms`, with no recovery.
    fn gcd_spell(ms: u32) -> benilla_formats::SpellDisplay {
        benilla_formats::SpellDisplay {
            spell_family: 9,
            spell_family_flags: 1,
            start_recovery_category: 133,
            start_recovery_ms: ms,
            ..Default::default()
        }
    }

    /// The pet bank's GCD after one GO by our pet, with no press before it.
    fn pet_go_gcd(
        store: ObjectStore,
        ms: u32,
        mods: crate::spell::SpellModifiers,
        cast_flags: u32,
    ) -> u32 {
        go_cooldowns_flagged(20, store, None, || gcd_spell(ms), mods, cast_flags).1
    }

    /// A GO of a unit we charm or summoned arms its GCD with no press; ours and a stranger's pet
    /// arm none, and neither does `castFlags & 0x40000` (`0x80fd31`).
    #[test]
    fn an_autocast_go_arms_the_pets_gcd() {
        let fire = |caster: u64, store: ObjectStore, flags: u32| {
            let (player, pet, ..) = go_cooldowns_flagged(
                caster,
                store,
                None,
                || gcd_spell(1500),
                Default::default(),
                flags,
            );
            (player, pet)
        };
        assert_eq!(fire(20, owned(SUMMONEDBY, 10), 0), (0, 1500));
        assert_eq!(fire(20, owned(CHARMEDBY, 10), 0), (0, 1500));
        assert_eq!(fire(40, owned(SUMMONEDBY, 99), 0), (0, 0), "a stranger's");
        assert_eq!(fire(20, owned(SUMMONEDBY, 10), 0x4_0000), (0, 0));
        assert_eq!(fire(10, ObjectStore::default(), 0), (0, 0), "our own GO");
    }

    /// Every GCD the GO stores is held to 1000..=1500 ms (`0x80fdf4`), a timeless category's too.
    #[test]
    fn the_pet_gos_gcd_is_held_between_1000_and_1500() {
        for (dbc, held) in [(800, 1000), (2000, 1500), (1200, 1200), (0, 1000)] {
            let pet = owned(SUMMONEDBY, 10);
            assert_eq!(pet_go_gcd(pet, dbc, Default::default(), 0), held, "{dbc}");
        }
    }

    /// The pet's cast speed scales the 133/1500 GCD before op 21 (`0x80fd90`, `0x80fdc8`): the
    /// send's order would read (1500 - 100) * 0.8 = 1120.
    #[test]
    fn the_pet_gos_gcd_takes_the_pets_cast_speed_then_op_21() {
        let hasted = || {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (SUMMONEDBY, 10),
                (
                    benilla_protocol::field::FIELD_UNIT_MOD_CAST_SPEED,
                    0.8f32.to_bits(),
                ),
            ]))
        };
        assert_eq!(pet_go_gcd(hasted(), 1500, Default::default(), 0), 1200);
        let mut mods = crate::spell::SpellModifiers::default();
        mods.set_class_family(9);
        mods.set(true, 0, crate::spell::OP_GCD, -100);
        assert_eq!(pet_go_gcd(hasted(), 1500, mods, 0), 1100);
    }

    /// Op 11 on the GO insert: the self leg and the pet leg apply the player's table; the item leg
    /// inserts the DBC values, here through its not-streamed fallback.
    #[test]
    fn op_11_shortens_the_self_and_pet_inserts_and_never_the_item_one() {
        fn display() -> benilla_formats::SpellDisplay {
            benilla_formats::SpellDisplay {
                spell_family: 9,
                spell_family_flags: 1,
                ..growl()
            }
        }
        let mods = || {
            let mut m = crate::spell::SpellModifiers::default();
            m.set_class_family(9);
            m.set(true, 0, crate::spell::OP_COOLDOWN, -2000);
            m
        };
        let own = ObjectStore::default();
        assert_eq!(go_cooldowns(10, own, None, display, mods()).0, 3000);
        let pet = go_cooldowns(20, owned(SUMMONEDBY, 10), None, display, mods());
        assert_eq!(pet.1, 3000, "the pet leg takes the player's op 11");
        let item = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_OBJECT_ENTRY,
            6948,
        )]));
        let used = go_cooldowns(
            10,
            ObjectStore::default(),
            Some((50, item)),
            display,
            mods(),
        );
        assert_eq!(used.0, 5000, "the item leg applies no modifier");
    }

    /// A worn item's use enchant records its spell under the item with the row's cooldowns
    /// (`0x80fa8b`-`0x80fc27`); another spell the item casts records nothing (`0x80fa93`).
    #[test]
    fn a_use_enchants_go_records_its_rows_cooldowns_under_the_item() {
        use benilla_protocol::messages::ItemUseSpell;
        const ROCKET: u32 = 54757;
        let gloves = crate::items::test_template("Gloves");
        let on_use = ItemUseSpell {
            spell_id: 100,
            cooldown_ms: 120_000,
            category: 0,
            category_cooldown_ms: 0,
        };
        let trinket = benilla_protocol::messages::ItemInfo {
            use_spell: Some(on_use),
            ..crate::items::test_template("Trinket")
        };
        let mut effects = [benilla_formats::EnchantEffect::default(); 3];
        effects[0].kind = 7;
        effects[0].arg = ROCKET;
        let rows = benilla_formats::EnchantCatalog::from_rows(
            Default::default(),
            Default::default(),
            Default::default(),
        );
        let enchants = crate::items::Enchants(rows.with_row(3603, 0, effects), Default::default());
        let row = benilla_formats::SpellDisplay {
            category: 1141,
            recovery_ms: 45_000,
            category_recovery_ms: 10_000,
            ..Default::default()
        };
        let plain = benilla_protocol::ObjectFields::default();
        let tinkered = benilla_protocol::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_ITEM_ENCHANTMENT_1_1,
            3603,
        )]);
        let go = |spell, fields, t| item_go_cooldown(spell, fields, t, Some(&enchants), Some(&row));
        assert_eq!(
            go(ROCKET, &tinkered, &gloves),
            Some(ItemUseSpell {
                spell_id: ROCKET,
                cooldown_ms: 45_000,
                category: 1141,
                category_cooldown_ms: 10_000,
            })
        );
        assert_eq!(go(ROCKET, &plain, &gloves), None, "no enchant");
        assert_eq!(go(100, &plain, &trinket), Some(on_use), "the template's");
        assert_eq!(go(ROCKET, &plain, &trinket), None, "another spell");
    }

    /// The GO hands its whole target list to the beam spawner and parks no hops itself; the 816
    /// packet parks its list on the caster under its spell, less the caster's own guid.
    #[test]
    fn the_go_leaves_the_hop_fill_to_the_spawner_and_the_816_packet_tags_its_list() {
        use crate::units::combat_text::CombatTextSpawn;
        use crate::units::creature_anim::Casting;
        use crate::units::entities::ChainHops;
        use benilla_session::net::Guid;
        use bevy::ecs::system::RunSystemOnce;

        let mut app = App::new();
        app.add_message::<CastEvent>()
            .add_message::<SpellGoTargets>()
            .add_message::<CombatTextSpawn>()
            .add_message::<crate::units::creature_anim::SheathRequest>()
            .add_message::<crate::player::StandStateRequest>()
            .init_resource::<GuidIndex>()
            .init_resource::<SelfGuid>()
            .init_resource::<crate::ui_host::script::live::UiEvents>()
            .init_resource::<PendingCast>()
            .init_resource::<QueuedMeleeSpell>()
            .init_resource::<Cooldowns>()
            .init_resource::<crate::spell::SpellModifiers>()
            .init_resource::<crate::windows::pet::PetBar>()
            .init_resource::<crate::items::Items>();

        // A caster and two streamed victims; guid 40 is never streamed to us.
        let mut spawn = |guid: u64| {
            let e = app
                .world_mut()
                .spawn((Guid(guid), ObjectStore::default()))
                .id();
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(guid, e);
            e
        };
        let (caster, _, t2) = (spawn(10), spawn(20), spawn(30));

        let hops = |app: &App| {
            app.world()
                .entity(caster)
                .get::<ChainHops>()
                .map(|h| (h.spell_id, h.hops.clone()))
        };

        // The `SMSG_SPELL_GO` handler: the caster itself (vmangos includes self-hits) and an
        // unstreamed target stay in the list the spawner filters.
        let (tx, _rx) = crossbeam_channel::unbounded();
        app.world_mut()
            .run_system_once(
                move |mut commands: Commands,
                      index: Res<GuidIndex>,
                      casting: Query<&Casting>,
                      mut cast_events: MessageWriter<CastEvent>,
                      mut go_targets: MessageWriter<SpellGoTargets>,
                      self_guid: Res<SelfGuid>,
                      stores: Query<&mut ObjectStore>,
                      mut cast_bar: ResMut<crate::ui_host::script::live::UiEvents>,
                      mut pending: ResMut<PendingCast>,
                      mut queued_melee: ResMut<QueuedMeleeSpell>,
                      mut cooldowns: ResMut<Cooldowns>,
                      mut pet_bar: ResMut<crate::windows::pet::PetBar>,
                      mut items: ResMut<crate::items::Items>,
                      mut sheath: MessageWriter<crate::units::creature_anim::SheathRequest>| {
                    let net_commands = benilla_session::net::NetCommands(tx.clone());
                    spell_go(
                        10,
                        0,
                        421, // Chain Lightning
                       0,
                        0,
                        vec![10, 20, 40, 30],
                        vec![],
                        Vec::new(),
                        None,
                        None,
                        (0, None, None, Vec::new(), true),
                        None,
                        None,
                        None,
                        &mut commands,
                        &index,
                        &casting,
                        &mut cast_events,
                        &mut go_targets,
                        &self_guid,
                        &stores,
                        &mut cast_bar,
                        &mut pending,
                        &mut queued_melee,
                        &mut crate::windows::loot::LootLatch::default(),
                        (
                            &mut cooldowns,
                            None,
                            (&mut items, None),
                            &net_commands,
                            &mut pet_bar,
                            &crate::spell::SpellModifiers::default(),
                        ),
                        (
                            &mut crate::spell::AutoRepeatActive::default(),
                            &mut sheath,
                            (false, Default::default()),
                        ),
                        1,
                    );
                },
            )
            .unwrap();
        assert_eq!(hops(&app), None, "the GO parks no hops on the caster");
        let lists: Vec<Vec<u64>> = app
            .world_mut()
            .resource_mut::<Messages<SpellGoTargets>>()
            .drain()
            .map(|go| go.list.iter().map(|&(g, ..)| g).collect())
            .collect();
        assert_eq!(lists, vec![vec![10, 20, 40, 30]], "the wire list, whole");

        // The 816 packet, vmangos's for a channelled chain.
        app.world_mut()
            .run_system_once(move |mut commands: Commands, index: Res<GuidIndex>| {
                spell_chain_targets(10, 689, vec![30, 10], &mut commands, &index);
            })
            .unwrap();
        assert_eq!(
            hops(&app),
            Some((689, vec![t2])),
            "tagged with its spell, caster dropped"
        );
    }

    /// A deselect during Auto Shot arrives as a `SMSG_CAST_RESULT` failure of the cached repeat
    /// (vmangos `HandleSetSelectionOpcode` → `Spell::cancel`), and the reference's jump into the
    /// reference makes it the full cancel: the key and the shooting idle both drop.
    #[test]
    fn a_cast_result_fail_of_the_cached_auto_repeat_spell_disarms_the_shooting_idle() {
        use crate::units::creature_anim::AutoRepeatArmed;
        use benilla_session::net::{Guid, SelfPlayer};
        use bevy::ecs::system::RunSystemOnce;

        let mut app = App::new();
        app.add_message::<CastEvent>()
            .init_resource::<GuidIndex>()
            .init_resource::<SelfGuid>()
            .init_resource::<crate::windows::action::RefusalsSeen>()
            .init_resource::<crate::ui_host::script::live::UiEvents>()
            .init_resource::<PendingCast>()
            .init_resource::<QueuedMeleeSpell>()
            .init_resource::<Cooldowns>()
            .init_resource::<crate::spell::SpellModifiers>()
            .init_resource::<AutoRepeatActive>();

        let self_e = app
            .world_mut()
            .spawn((
                Guid(10),
                SelfPlayer,
                AutoRepeatArmed,
                crate::units::creature_anim::NockedAmmo { display_id: 5996 },
            ))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(10, self_e);
        app.world_mut().resource_mut::<SelfGuid>().0 = Some(10);
        app.world_mut().resource_mut::<AutoRepeatActive>().0 = Some(75);

        let (tx, rx) = crossbeam_channel::unbounded();
        // A failure as the handler reads it: the shared reason beside the wire byte.
        let fire_fail = |app: &mut App, reason: u8, wire: u8| {
            let tx = tx.clone();
            app.world_mut()
                .run_system_once(
                    move |mut commands: Commands,
                          self_guid: Res<SelfGuid>,
                          index: Res<GuidIndex>,
                          casting: Query<&Casting>,
                          mut cast_events: MessageWriter<CastEvent>,
                          mut pending: ResMut<PendingCast>,
                          mut queued_melee: ResMut<QueuedMeleeSpell>,
                          mut cooldowns: ResMut<Cooldowns>,
                          mut auto_repeat: ResMut<AutoRepeatActive>| {
                        let net = benilla_session::net::NetCommands(tx.clone());
                        cast_result(
                            (75, 0, wire),
                            false,
                            Some(reason),
                            &mut commands,
                            &self_guid,
                            &index,
                            &casting,
                            &mut cast_events,
                            &mut pending,
                            &mut queued_melee,
                            &mut cooldowns,
                            &mut auto_repeat,
                            None,
                            &net,
                            1,
                            &mut Vec::new(),
                            true,
                            true,
                        );
                    },
                )
                .unwrap();
        };

        // DONT_REPORT (wire 0x1b) is the one skip: armed stays armed.
        fire_fail(&mut app, 0x17, 0x1b);
        assert_eq!(app.world().resource::<AutoRepeatActive>().0, Some(75));
        assert!(app
            .world()
            .entity(self_e)
            .get::<AutoRepeatArmed>()
            .is_some());

        // SPELL_FAILED_INTERRUPTED (wire 0x28), the deselect's wire form, runs the full cancel.
        fire_fail(&mut app, 0x23, 0x28);
        assert_eq!(
            app.world().resource::<AutoRepeatActive>().0,
            None,
            "the autorepeat key drops"
        );
        assert!(
            app.world()
                .entity(self_e)
                .get::<AutoRepeatArmed>()
                .is_none(),
            "the shooting-idle gate drops with it — the stuck Load/Hold stance"
        );
        assert!(
            app.world()
                .entity(self_e)
                .get::<crate::units::creature_anim::NockedAmmo>()
                .is_none(),
            "the cancel un-nocks"
        );
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            sent.iter()
                .any(|c| matches!(c, benilla_session::net::ClientCommand::CancelAutoRepeat)),
            "the cancel acks the server (CMSG_CANCEL_AUTO_REPEAT_SPELL)"
        );
    }

    /// `SMSG_REMOVED_SPELL` shrinks the book and dirties the feeds only on a real removal: a talent
    /// wipe sends removals for every rank of the class tree, learned or not.
    #[test]
    fn a_removal_shrinks_the_book_and_dirties_the_feeds() {
        let mut actions = PlayerActions::default();
        actions.spells.extend([14522, 14788, 14789]);

        let mut errors = crate::windows::action::signals::LinesSeen::default();
        removed_spell(14788, &mut actions, None, &mut errors);
        assert!(!actions.spells.contains(&14788));
        assert!(actions.dirty);

        actions.dirty = false;
        removed_spell(14788, &mut actions, None, &mut errors);
        assert!(!actions.dirty, "a spell we never knew is not a repaint");
    }

    /// The unlearn line carries the bare name, with no rank, and each of its gates silences it.
    #[test]
    fn an_unlearn_announces_the_bare_name_and_four_things_silence_it() {
        let row = |attributes: u32, cast_ui: u32| benilla_formats::SpellDisplay {
            name: "Improved Fireball".to_string(),
            rank: Some("Rank 3".to_string()),
            attributes,
            cast_ui,
            ..Default::default()
        };

        let mut errors = crate::windows::action::signals::LinesSeen::default();
        removed_spell(
            11069,
            &mut PlayerActions::default(),
            Some(&catalog_with(11069, row(0, 0))),
            &mut errors,
        );
        assert_eq!(errors.0.len(), 1);
        assert_eq!(errors.0[0].key, "ERR_SPELL_UNLEARNED_S");
        assert_eq!(
            errors.0[0].arg_s(),
            Some("Improved Fireball"),
            "no rank on the unlearn path"
        );

        // …and each gate on its own, every one of them silent.
        for (attributes, cast_ui, why) in [
            (
                0x20,
                0,
                "IS_TRADESKILL — the container join zeroes the flag",
            ),
            (
                0,
                1,
                "castUI > 0 takes the container walk and never reaches",
            ),
            (0x80, 0, "DO_NOT_DISPLAY — the sign test"),
        ] {
            let mut errors = crate::windows::action::signals::LinesSeen::default();
            removed_spell(
                11069,
                &mut PlayerActions::default(),
                Some(&catalog_with(11069, row(attributes, cast_ui))),
                &mut errors,
            );
            assert!(errors.0.is_empty(), "{why}");
        }

        // An unknown id says nothing, like every other display path here.
        let mut errors = crate::windows::action::signals::LinesSeen::default();
        removed_spell(
            99999,
            &mut PlayerActions::default(),
            Some(&catalog_with(11069, row(0, 0))),
            &mut errors,
        );
        assert!(errors.0.is_empty());
    }

    /// `castUI` gates the unlearn line but not the learn line, which reads it only afterwards, for
    /// the book slot.
    #[test]
    fn cast_ui_silences_the_unlearn_but_not_the_learn() {
        let spells = catalog_with(
            1234,
            benilla_formats::SpellDisplay {
                name: "Some Castbar Spell".to_string(),
                cast_ui: 2,
                ..Default::default()
            },
        );

        let mut errors = crate::windows::action::signals::LinesSeen::default();
        learned_spell(
            1234,
            (
                &mut PlayerActions::default(),
                &mut crate::windows::action::ActionSlots::default(),
            ),
            Some(&spells),
            &mut errors,
            &mut LearnedInTab::default(),
            live(),
            &no_bar(),
            &Default::default(),
        );
        assert_eq!(errors.0.len(), 1, "the learn block never reads castUI");
        assert_eq!(errors.0[0].key, "ERR_LEARN_SPELL_S");

        let mut errors = crate::windows::action::signals::LinesSeen::default();
        removed_spell(
            1234,
            &mut PlayerActions::default(),
            Some(&spells),
            &mut errors,
        );
        assert!(errors.0.is_empty(), "…but the unlearn block does");
    }
    /// The GO-deferred auto-attack start:
    /// - an Ex2 bit-20 spell's own GO swings at its first hit target;
    /// - Serpent Sting carries Ex2 bit 17 (`DO_NOT_RESET_COMBAT_TIMERS`), not bit 20: no swing;
    /// - already swinging, nothing;
    /// - another caster's Backstab, nothing.
    #[test]
    fn a_go_deferred_spell_swings_at_its_first_hit_and_the_hunter_shots_do_not() {
        use crate::units::combat_text::CombatTextSpawn;
        use crate::units::creature_anim::{Casting, Engaged};
        use benilla_session::net::{ClientCommand, Guid, SelfPlayer};
        use bevy::ecs::system::RunSystemOnce;

        const BACKSTAB: u32 = 53;
        const SERPENT_STING: u32 = 1978;
        let spell = |name: &str, ex2: u32| benilla_formats::SpellDisplay {
            name: name.into(),
            attributes_ex2: ex2,
            ..Default::default()
        };
        let make_spells = || crate::windows::action::Spells {
            power_displays: Default::default(),
            difficulties: Default::default(),
            instance_difficulty: Default::default(),
            catalog: benilla_formats::SpellCatalog::from_displays(
                [
                    // The 1.12 rows: Backstab Ex2 0x100000, Serpent Sting Ex2 0x20000.
                    (BACKSTAB, spell("Backstab", 0x0010_0000)),
                    (SERPENT_STING, spell("Serpent Sting", 0x0002_0000)),
                ]
                .into_iter()
                .collect(),
            ),
            forms: Default::default(),
            ranges: Default::default(),
            cast_times: Default::default(),
            durations: Default::default(),
            radii: Default::default(),
        };

        // `caster` casts `spell_id`, landing on 20; `engaged` is our mirror of `[+0xa20]`.
        // Returns every command the seam put on the wire.
        let fire = |caster: u64, spell_id: u32, engaged: bool| -> Vec<ClientCommand> {
            let mut app = App::new();
            app.add_message::<CastEvent>()
                .add_message::<SpellGoTargets>()
                .add_message::<CombatTextSpawn>()
                .add_message::<crate::units::creature_anim::SheathRequest>()
                .add_message::<crate::player::StandStateRequest>()
                .init_resource::<GuidIndex>()
                .init_resource::<SelfGuid>()
                .init_resource::<crate::ui_host::script::live::UiEvents>()
                .init_resource::<PendingCast>()
                .init_resource::<QueuedMeleeSpell>()
                .init_resource::<Cooldowns>()
                .init_resource::<crate::spell::SpellModifiers>()
                .init_resource::<crate::windows::pet::PetBar>()
                .init_resource::<crate::items::Items>();
            let self_e = app
                .world_mut()
                .spawn((Guid(10), SelfPlayer, ObjectStore::default()))
                .id();
            if engaged {
                app.world_mut().entity_mut(self_e).insert(Engaged(0));
            }
            let other_e = app
                .world_mut()
                .spawn((Guid(11), ObjectStore::default()))
                .id();
            {
                let mut index = app.world_mut().resource_mut::<GuidIndex>();
                index.0.insert(10, self_e);
                index.0.insert(11, other_e);
            }
            app.world_mut().resource_mut::<SelfGuid>().0 = Some(10);

            let (tx, rx) = crossbeam_channel::unbounded();
            let spells = make_spells();
            app.world_mut()
                .run_system_once(
                    move |mut commands: Commands,
                          index: Res<GuidIndex>,
                          casting: Query<&Casting>,
                          mut cast_events: MessageWriter<CastEvent>,
                          mut go_targets: MessageWriter<SpellGoTargets>,
                          self_guid: Res<SelfGuid>,
                          stores: Query<&mut ObjectStore>,
                          mut cast_bar: ResMut<crate::ui_host::script::live::UiEvents>,
                          mut pending: ResMut<PendingCast>,
                          mut queued_melee: ResMut<QueuedMeleeSpell>,
                          mut cooldowns: ResMut<Cooldowns>,
                          mut pet_bar: ResMut<crate::windows::pet::PetBar>,
                          mut items: ResMut<crate::items::Items>,
                          mut sheath: MessageWriter<crate::units::creature_anim::SheathRequest>| {
                        let net_commands = benilla_session::net::NetCommands(tx.clone());
                        spell_go(
                            caster,
                            0,
                            spell_id,
                           0,
                            0,
                            vec![20],
                            vec![],
                            Vec::new(),
                            // A different guid from `hits[0]`, which the arm must take.
                            Some(99),
                            None,
                            (0, None, None, Vec::new(), true),
                            None,
                            None,
                            None,
                            &mut commands,
                            &index,
                            &casting,
                            &mut cast_events,
                            &mut go_targets,
                            &self_guid,
                            &stores,
                            &mut cast_bar,
                            &mut pending,
                            &mut queued_melee,
                            &mut crate::windows::loot::LootLatch::default(),
                            (
                                &mut cooldowns,
                                Some(&spells),
                                (&mut items, None),
                                &net_commands,
                                &mut pet_bar,
                                &crate::spell::SpellModifiers::default(),
                            ),
                            (
                                &mut crate::spell::AutoRepeatActive::default(),
                                &mut sheath,
                                (engaged, Default::default()),
                            ),
                            1,
                        );
                    },
                )
                .unwrap();
            rx.try_iter().collect()
        };

        let swings = |cmds: &[ClientCommand]| {
            cmds.iter()
                .filter_map(|c| match c {
                    ClientCommand::AttackSwing { guid } => Some(*guid),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        assert_eq!(
            swings(&fire(10, BACKSTAB, false)),
            vec![20],
            "a bit20 spell's own GO starts the swing at its first hit target"
        );
        assert!(
            swings(&fire(10, SERPENT_STING, false)).is_empty(),
            "Serpent Sting carries Ex2 bit 17, not bit 20 — it starts nothing"
        );
        assert!(
            swings(&fire(10, BACKSTAB, true)).is_empty(),
            "already swinging: the reference's attack-lock gate refuses"
        );
        assert!(
            swings(&fire(11, BACKSTAB, false)).is_empty(),
            "somebody else's Backstab is not our attack-start"
        );
    }
    /// The finish's `modalNextSpell` chain (`0x80551e`-`0x80559a`), the same for a go and a failure: a sting chains Auto Shot with its record still held, a running Auto Shot sends nothing, a reply for a spell not in flight chains nothing.
    #[test]
    fn a_hunter_shots_cast_result_chains_auto_shot_exactly_once() {
        const SERPENT_STING: u32 = 1978;
        const AUTO_SHOT: u32 = 75;

        let spells = || crate::windows::action::Spells {
            power_displays: Default::default(),
            difficulties: Default::default(),
            instance_difficulty: Default::default(),
            catalog: benilla_formats::SpellCatalog::from_displays(
                [
                    (
                        SERPENT_STING,
                        benilla_formats::SpellDisplay {
                            name: "Serpent Sting".into(),
                            // The 1.12 row: ranged slot, and column 38 = 75.
                            attributes: 0x0001_0002,
                            attributes_ex2: 0x0002_0000,
                            modal_next_spell: AUTO_SHOT,
                            ..Default::default()
                        },
                    ),
                    (
                        AUTO_SHOT,
                        benilla_formats::SpellDisplay {
                            name: "Auto Shot".into(),
                            attributes: 0x0005_0012,
                            attributes_ex2: 0x20,
                            // Auto Shot's own column 38 is 0: the chain is one hop.
                            modal_next_spell: 0,
                            ..Default::default()
                        },
                    ),
                ]
                .into_iter()
                .collect(),
            ),
            forms: Default::default(),
            ranges: Default::default(),
            cast_times: Default::default(),
            durations: Default::default(),
            radii: Default::default(),
        };

        // The finish's test for `spell_id`'s record, with `in_flight` held and `modal` from `0x6d71e0`.
        let fire = |spell_id: u32, in_flight: Option<u32>, modal: Option<u32>| {
            let mut pending = PendingCast::default();
            if let Some(id) = in_flight {
                // The answer names the record's spell and count 0.
                pending.arm(id, 0);
            }
            let chained = chain_of(&pending, Some(&spells()), modal, spell_id, 0);
            // The chain reads the record still held: its release follows (`0x80559a`, `0x8055a2`).
            (chained, pending.in_flight())
        };

        // Without auto-ranged modal active, Serpent Sting casts Auto Shot directly (`0x805587`).
        assert_eq!(
            fire(SERPENT_STING, Some(SERPENT_STING), None),
            (Some(ChainAction::Cast(AUTO_SHOT)), true),
            "a sting chains Auto Shot while its record is still held"
        );
        // Matching `0x6d71e0`: press the attack icon instead of casting (`0x805536`-`0x805585`).
        assert_eq!(
            fire(SERPENT_STING, Some(SERPENT_STING), Some(AUTO_SHOT)).0,
            Some(ChainAction::AttackIcon),
            "Auto Shot equals modal: routes to the attack icon"
        );
        // Auto Shot's own replies terminate the chain.
        assert_eq!(
            fire(AUTO_SHOT, Some(AUTO_SHOT), Some(AUTO_SHOT)).0,
            None,
            "Auto Shot's own column 38 is 0 — no second hop"
        );
        // Not our in-flight cast (a proc's result, a stale reply): not ours to chain from.
        assert_eq!(
            fire(SERPENT_STING, Some(133), None).0,
            None,
            "a reply for a spell we do not have in flight chains nothing"
        );
    }

    fn slot(slot: u8, action: u32, kind: u8) -> ActionButton {
        ActionButton { slot, action, kind }
    }

    /// State 1 on a streamed player drops an unknown spell and an unlisted set (`0x6d882b`).
    #[test]
    fn a_set_table_bars_known_spells_and_listed_sets_only() {
        let mut actions = PlayerActions::default();
        let mut bar = crate::windows::action::ActionSlots::default();
        actions.spells.insert(133);
        actions
            .equipment_sets
            .push(benilla_protocol::messages::EquipmentSet {
                guid: 1,
                id: 3,
                name: String::new(),
                icon: String::new(),
                items: [0; benilla_protocol::messages::EQUIPMENT_SET_SLOTS],
            });
        bar.locked = true;
        let table = vec![
            slot(0, 133, ACTION_KIND_SPELL),
            slot(1, 116, ACTION_KIND_SPELL),
            slot(2, 3, ACTION_KIND_EQUIPMENT_SET),
            slot(3, 4, ACTION_KIND_EQUIPMENT_SET),
            slot(4, 9, 0x40),
        ];
        let (tx, rx) = crossbeam_channel::unbounded();
        action_buttons(
            ACTION_BUTTONS_SET,
            table.clone(),
            true,
            (&actions, &mut bar),
            &NetCommands(tx),
            &mut crate::ui_host::script::live::UiEvents::default(),
        );
        let mut barred: Vec<u8> = bar.buttons.keys().copied().collect();
        barred.sort_unstable();
        assert_eq!(barred, [0, 2, 4]);
        // Every other slot, empty ones included, is cleared on the server too.
        assert_eq!(rx.try_iter().count(), 144 - 3);
        assert!(!bar.locked, "state 1 unlocks");
        assert_eq!(bar.table, Some(table));
    }

    /// State 2 locks the writers; state 0 stores without barring, and the player's init bars a
    /// known spell and any set (`0x6e8000`).
    #[test]
    fn the_lock_refuses_writes_and_init_bars_the_stored_table() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut actions = PlayerActions::default();
        let mut bar = crate::windows::action::ActionSlots::default();
        action_buttons(
            ACTION_BUTTONS_LOCK,
            Vec::new(),
            false,
            (&actions, &mut bar),
            &net,
            &mut crate::ui_host::script::live::UiEvents::default(),
        );
        assert!(!bar.locked, "no player, no lock");
        action_buttons(
            ACTION_BUTTONS_LOCK,
            Vec::new(),
            true,
            (&actions, &mut bar),
            &net,
            &mut crate::ui_host::script::live::UiEvents::default(),
        );
        bar.write_slot(5, 133, &net);
        assert!(bar.buttons.is_empty() && rx.try_iter().next().is_none());

        actions.spells.insert(133);
        let table = vec![
            slot(0, 133, ACTION_KIND_SPELL),
            slot(1, 4, ACTION_KIND_EQUIPMENT_SET),
            slot(2, 116, ACTION_KIND_SPELL),
        ];
        action_buttons(
            benilla_protocol::messages::ACTION_BUTTONS_INIT,
            table,
            true,
            (&actions, &mut bar),
            &net,
            &mut crate::ui_host::script::live::UiEvents::default(),
        );
        assert!(bar.buttons.is_empty(), "state 0 only stores");

        let mut app = App::new();
        app.insert_resource(actions);
        app.insert_resource(bar);
        put_action_table(app.world_mut());
        let mut barred: Vec<u8> = app
            .world()
            .resource::<crate::windows::action::ActionSlots>()
            .buttons
            .keys()
            .copied()
            .collect();
        barred.sort_unstable();
        assert_eq!(barred, [0, 1]);
    }

    /// A logout and a second character with disjoint slots in one app: the bar is zeroed at the
    /// session end (`0x5a79d0`), so the second init bars its own table alone, and nothing is sent.
    #[test]
    fn a_character_switch_bars_only_the_new_characters_table() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let net = NetCommands(tx);
        let mut app = App::new();
        app.init_resource::<PlayerActions>();
        app.init_resource::<crate::windows::action::ActionSlots>();
        let end = app.world_mut().register_system(on_session_end);
        let enter = |app: &mut App, spells: &[u32], table: Vec<ActionButton>| {
            {
                let world = app.world_mut();
                // AzerothCore's login sends state 1 before our player streams: stored, not barred.
                world.resource_mut::<PlayerActions>().spells = spells.iter().copied().collect();
                world.resource_scope(|world, mut bar: Mut<crate::windows::action::ActionSlots>| {
                    let actions = world.resource::<PlayerActions>();
                    action_buttons(
                        ACTION_BUTTONS_SET,
                        table,
                        false,
                        (actions, &mut bar),
                        &net,
                        &mut crate::ui_host::script::live::UiEvents::default(),
                    );
                });
            }
            put_action_table(app.world_mut());
            let mut barred: Vec<u8> = app
                .world()
                .resource::<crate::windows::action::ActionSlots>()
                .buttons
                .keys()
                .copied()
                .collect();
            barred.sort_unstable();
            barred
        };

        let mage = vec![
            slot(0, 133, ACTION_KIND_SPELL),
            slot(9, 66, ACTION_KIND_SPELL),
        ];
        assert_eq!(enter(&mut app, &[133, 66], mage), [0, 9]);
        app.world_mut()
            .resource_mut::<crate::windows::action::ActionSlots>()
            .dirty = false;

        app.world_mut()
            .run_system_with(
                end,
                SessionEvent::Disconnected {
                    reason: "logged out".into(),
                    end: benilla_protocol::SessionEnd::LoggedOut,
                },
            )
            .unwrap();
        let bar = app
            .world()
            .resource::<crate::windows::action::ActionSlots>();
        assert!(bar.buttons.is_empty() && !bar.locked);
        assert!(bar.dirty, "the rank pass re-reads the emptied slots");

        let warrior = vec![
            slot(72, 78, ACTION_KIND_SPELL),
            slot(84, 2457, ACTION_KIND_SPELL),
        ];
        assert_eq!(enter(&mut app, &[78, 2457], warrior), [72, 84]);
        assert_eq!(rx.try_iter().count(), 0, "no CMSG_SET_ACTION_BUTTON");
    }

    /// `0x801cc4`, `0x801d5e`: a zero, an infinite (`0xFFFFFFFF`) or an unstreamed caster's
    /// channel opens nothing, ours or another's.
    #[test]
    fn a_channel_with_no_positive_duration_or_no_unit_opens_nothing() {
        let t0 = Instant::now();
        let mut feed = crate::ui_host::script::live::UiEvents::default();
        let mut channel = ActiveChannel::default();
        channel_start(10, true, true, 10, 0, &mut channel, &mut feed);
        channel_start(10, true, true, 10, u32::MAX, &mut channel, &mut feed);
        channel_start(0x42, false, false, 10, 8_000, &mut channel, &mut feed);
        assert!(feed.cast_edges().is_empty());
        assert_eq!(channel.current(t0), None);
    }

    /// `0x804010`: the pet's guid picks the pet's list, any other guid the player's; only the
    /// cheat and `SMSG_SPELL_COOLDOWN` drop a stranger.
    #[test]
    fn event_clear_and_modify_route_a_stranger_to_the_player() {
        let mut player = Cooldowns::default();
        let mut pet = crate::windows::pet::PetBar::default();
        let t0 = Instant::now();
        player.start_recovery(1, 10_000, t0);
        pet_or_player_store(0xF140_0000_0000_0001, &mut player, &mut pet).clear_spell(1);
        assert_eq!(
            player.record_count(),
            0,
            "a stranger's clear reaches the player"
        );
        assert!(addressed_store(
            0xF140_0000_0000_0001,
            &SelfGuid(Some(10)),
            &mut player,
            &mut pet
        )
        .is_none());
    }

    /// `0x8071c0`: each book spell with Attributes `0x2`, lacking AttributesEx2 `0x20000` and
    /// AttributesEx4 `0x10000000`, gets a bare recovery; any other spell nothing.
    #[test]
    fn a_ranged_reset_starts_each_ranged_book_spells_recovery() {
        let ranged = |ex2: u32, ex4: u32| benilla_formats::SpellDisplay {
            attributes: 0x2,
            attributes_ex2: ex2,
            attributes_ex4: ex4,
            ..Default::default()
        };
        let spells = crate::windows::action::Spells {
            power_displays: Default::default(),
            difficulties: Default::default(),
            instance_difficulty: Default::default(),
            catalog: benilla_formats::SpellCatalog::from_displays(
                [
                    (75, ranged(0, 0)),
                    (76, ranged(0x2_0000, 0)),
                    (77, ranged(0, 0x1000_0000)),
                    (78, benilla_formats::SpellDisplay::default()),
                ]
                .into_iter()
                .collect(),
            ),
            forms: Default::default(),
            ranges: Default::default(),
            cast_times: Default::default(),
            durations: Default::default(),
            radii: Default::default(),
        };
        let actions = PlayerActions {
            spells: [75, 76, 77, 78].into_iter().collect(),
            ..Default::default()
        };
        let mut cds = Cooldowns::default();
        let summons = benilla_formats::SummonPropertiesCatalog::default();
        reset_ranged_combat_timer(500, &actions, Some(&spells), &summons, &mut cds);
        let now = Instant::now();
        let left =
            |cds: &Cooldowns, id| cds.info(id, 0, spells.catalog.get(id), now).remaining_ms > 0;
        assert_eq!(
            [75, 76, 77, 78].map(|id| left(&cds, id)),
            [true, false, false, false]
        );
        let mut cds = Cooldowns::default();
        reset_ranged_combat_timer(0, &actions, Some(&spells), &summons, &mut cds);
        assert_eq!(cds.record_count(), 0, "a zero time stores nothing");
    }

    /// `0x809bd5`-`0x809bf6`: a DONT_REPORT failure of a cooldown-on-event spell removes its
    /// parked record too; NOT_READY (shared 0x3c) keeps it.
    #[test]
    fn a_dont_report_failure_reverts_a_parked_on_event_record() {
        use bevy::ecs::system::RunSystemOnce;
        const STEALTH: u32 = 1784;
        let spells = crate::windows::action::Spells {
            power_displays: Default::default(),
            difficulties: Default::default(),
            instance_difficulty: Default::default(),
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(
                    STEALTH,
                    benilla_formats::SpellDisplay {
                        recovery_ms: 10_000,
                        attributes: 0x0200_0000,
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            ),
            forms: Default::default(),
            ranges: Default::default(),
            cast_times: Default::default(),
            durations: Default::default(),
            radii: Default::default(),
        };
        let mut app = App::new();
        app.add_message::<CastEvent>()
            .init_resource::<GuidIndex>()
            .init_resource::<SelfGuid>()
            .init_resource::<crate::windows::action::RefusalsSeen>()
            .init_resource::<PendingCast>()
            .init_resource::<QueuedMeleeSpell>()
            .init_resource::<Cooldowns>()
            .init_resource::<AutoRepeatActive>()
            .insert_resource(spells);
        let fail = |app: &mut App, reason: u8| {
            let (tx, _rx) = crossbeam_channel::unbounded();
            let mods = crate::spell::SpellModifiers::default();
            app.world_mut()
                .run_system_once(
                    move |mut commands: Commands,
                          self_guid: Res<SelfGuid>,
                          index: Res<GuidIndex>,
                          casting: Query<&Casting>,
                          mut cast_events: MessageWriter<CastEvent>,
                          mut pending: ResMut<PendingCast>,
                          mut queued_melee: ResMut<QueuedMeleeSpell>,
                          mut cooldowns: ResMut<Cooldowns>,
                          mut auto_repeat: ResMut<AutoRepeatActive>,
                          spells: Res<Spells>| {
                        let row = spells.catalog.get(STEALTH);
                        let list = CooldownList::Player {
                            ranged_attack_time_ms: 0,
                        };
                        cooldowns.apply_wire_cooldown(
                            STEALTH,
                            0,
                            0,
                            row,
                            &mods,
                            list,
                            Instant::now(),
                        );
                        assert!(cooldowns.has_on_hold_record(STEALTH, 0, 0));
                        cast_result(
                            (STEALTH, 0, 0),
                            false,
                            Some(reason),
                            &mut commands,
                            &self_guid,
                            &index,
                            &casting,
                            &mut cast_events,
                            &mut pending,
                            &mut queued_melee,
                            &mut cooldowns,
                            &mut auto_repeat,
                            Some(&spells),
                            &benilla_session::net::NetCommands(tx.clone()),
                            1,
                            &mut Vec::new(),
                            true,
                            true,
                        );
                    },
                )
                .unwrap();
            let parked = app
                .world()
                .resource::<Cooldowns>()
                .has_on_hold_record(STEALTH, 0, 0);
            app.world_mut().resource_mut::<Cooldowns>().wipe();
            parked
        };
        assert!(!fail(&mut app, 0x17), "DONT_REPORT reverts");
        assert!(fail(&mut app, 0x3c), "NOT_READY keeps the parked record");
    }

    /// `0x809c70`: `SMSG_SPELL_FAILURE` plays the first school with a `Resistances.dbc` row's
    /// fizzle on the caster, and our own ammo failure cancels Auto Shot with its send.
    #[test]
    fn a_spell_failure_fizzles_and_an_ammo_failure_cancels_auto_shot() {
        use benilla_session::net::{Guid, SelfPlayer, ServerSoundMessage};
        use bevy::ecs::system::RunSystemOnce;
        const SHOT: u32 = 75;
        let spells = crate::windows::action::Spells {
            power_displays: Default::default(),
            difficulties: Default::default(),
            instance_difficulty: Default::default(),
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(
                    SHOT,
                    benilla_formats::SpellDisplay {
                        // Holy and Fire: Holy (index 1) has no row here.
                        school_mask: 0x2 | 0x4,
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            )
            .with_fizzle_sounds([Some(1), None, Some(1103), None, None, None, None]),
            forms: Default::default(),
            ranges: Default::default(),
            cast_times: Default::default(),
            durations: Default::default(),
            radii: Default::default(),
        };
        let mut app = App::new();
        app.add_message::<ServerSoundMessage>()
            .init_resource::<GuidIndex>()
            .init_resource::<SelfGuid>()
            .init_resource::<AutoRepeatActive>()
            .insert_resource(spells);
        let me = app.world_mut().spawn((Guid(10), SelfPlayer)).id();
        let other = app.world_mut().spawn(Guid(0x42)).id();
        {
            let mut index = app.world_mut().resource_mut::<GuidIndex>();
            index.0.insert(10, me);
            index.0.insert(0x42, other);
        }
        app.world_mut().resource_mut::<SelfGuid>().0 = Some(10);
        app.world_mut().resource_mut::<AutoRepeatActive>().0 = Some(SHOT);
        let (tx, rx) = crossbeam_channel::unbounded();
        let fail = |app: &mut App, caster: u64, reason: u8| {
            let tx = tx.clone();
            app.world_mut()
                .run_system_once(
                    move |mut commands: Commands,
                          spells: Res<Spells>,
                          index: Res<GuidIndex>,
                          self_guid: Res<SelfGuid>,
                          mut auto_repeat: ResMut<AutoRepeatActive>,
                          mut sounds: MessageWriter<ServerSoundMessage>| {
                        spell_failure(
                            caster,
                            SHOT,
                            reason,
                            Some(&spells),
                            &index,
                            &self_guid,
                            &mut auto_repeat,
                            &mut commands,
                            &benilla_session::net::NetCommands(tx.clone()),
                            &mut sounds,
                            &mut Vec::new(),
                        );
                    },
                )
                .unwrap();
            app.world_mut()
                .resource_mut::<Messages<ServerSoundMessage>>()
                .drain()
                .map(|m| (m.sound_id, m.source))
                .collect::<Vec<_>>()
        };
        // Another unit's ammo failure: its fizzle, our Auto Shot untouched.
        assert_eq!(fail(&mut app, 0x42, 0x2f), vec![(1103, Some(other))]);
        assert_eq!(app.world().resource::<AutoRepeatActive>().0, Some(SHOT));
        // Our interrupt: the fizzle alone.
        assert_eq!(fail(&mut app, 10, 0x1e), vec![(1103, Some(me))]);
        assert_eq!(app.world().resource::<AutoRepeatActive>().0, Some(SHOT));
        // Our NEED_AMMO_POUCH: Auto Shot cancels and the server hears it.
        fail(&mut app, 10, 0x30);
        assert_eq!(app.world().resource::<AutoRepeatActive>().0, None);
        assert!(rx
            .try_iter()
            .any(|c| matches!(c, benilla_session::net::ClientCommand::CancelAutoRepeat)));
        // An unstreamed caster: nothing.
        assert!(fail(&mut app, 0x99, 0x2f).is_empty());
    }

    /// `#1867` (`0x806a6c`-`0x806abb`): a hostile unit starting a `TARGET_FLAG_UNIT` cast at our
    /// active player auto-targets the caster when we hold no target, even on a hidden cast; ignored
    /// when a target is held, caster is friendly, target is not us, or `TARGET_FLAG_UNIT` is unset.
    #[test]
    fn hostile_spell_start_at_us_auto_targets_caster_when_idle() {
        use crate::target::Selection;
        use benilla_protocol::{field, ObjectFields};
        use benilla_session::net::{Guid, NetCommands, ObjectStore};
        use bevy::ecs::system::RunSystemOnce;

        const SPELL_ID: u32 = 133;
        const ME: u64 = 10;
        const HOSTILE: u64 = 0x50;
        const FRIENDLY: u64 = 0x60;

        let mut app = App::new();
        app.add_message::<CastEvent>()
            .add_message::<crate::units::creature_anim::SheathRequest>()
            .init_resource::<GuidIndex>()
            .init_resource::<SelfGuid>()
            .init_resource::<Selection>()
            .init_resource::<crate::target::AssistAttack>()
            .init_resource::<crate::windows::loot::LootState>()
            .init_resource::<crate::windows::loot::LootLatch>()
            .init_resource::<crate::ui_host::script::live::UiEvents>()
            .init_resource::<benilla_session::net::Reputations>()
            .init_resource::<crate::windows::party::GroupState>()
            .init_resource::<crate::target::SetterRestHold>()
            .init_resource::<crate::units::creature_anim::SwingFlags>()
            .init_resource::<crate::spell::auto_combat::CombatModeFlags>()
            .init_resource::<AutoRepeatActive>()
            .init_resource::<crate::spell::QueuedMeleeSpell>()
            .init_resource::<crate::spell::PendingCast>()
            .init_resource::<crate::spell::SpellTargeting>()
            .init_resource::<crate::units::creature_anim::PlaySeq>()
            .insert_resource(Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(
                    [(
                        SPELL_ID,
                        benilla_formats::SpellDisplay {
                            id: SPELL_ID,
                            ..Default::default()
                        },
                    )]
                    .into_iter()
                    .collect(),
                ),
                forms: Default::default(),
                ranges: Default::default(),
                cast_times: Default::default(),
                durations: Default::default(),
                radii: Default::default(),
                difficulties: Default::default(),
                instance_difficulty: Default::default(),
                power_displays: Default::default(),
            });
        let (tx, _rx) = crossbeam_channel::unbounded();
        app.insert_resource(NetCommands(tx));

        let me_e = app
            .world_mut()
            .spawn((
                Guid(ME),
                SelfPlayer,
                ObjectStore(ObjectFields::from_pairs(&[
                    (field::FIELD_OBJECT_TYPE, 0x19),
                    (field::FIELD_UNIT_HEALTH, 100),
                    (field::FIELD_UNIT_MAXHEALTH, 100),
                    (field::FIELD_UNIT_FACTIONTEMPLATE, 1),
                    (field::FIELD_UNIT_FLAGS, 1 << 3),
                    (field::FIELD_PLAYER_DUEL_ARBITER, 7),
                    (field::FIELD_PLAYER_DUEL_TEAM, 1),
                ])),
            ))
            .id();
        let hostile_e = app
            .world_mut()
            .spawn((
                Guid(HOSTILE),
                ObjectStore(ObjectFields::from_pairs(&[
                    (field::FIELD_OBJECT_TYPE, 0x19),
                    (field::FIELD_UNIT_HEALTH, 100),
                    (field::FIELD_UNIT_MAXHEALTH, 100),
                    (field::FIELD_UNIT_FACTIONTEMPLATE, 1),
                    (field::FIELD_UNIT_FLAGS, 1 << 3),
                    (field::FIELD_PLAYER_DUEL_ARBITER, 7),
                    (field::FIELD_PLAYER_DUEL_TEAM, 2),
                ])),
            ))
            .id();
        let friendly_e = app
            .world_mut()
            .spawn((
                Guid(FRIENDLY),
                ObjectStore(ObjectFields::from_pairs(&[
                    (field::FIELD_OBJECT_TYPE, 0x19),
                    (field::FIELD_UNIT_HEALTH, 100),
                    (field::FIELD_UNIT_MAXHEALTH, 100),
                    (field::FIELD_UNIT_FACTIONTEMPLATE, 1),
                    (field::FIELD_UNIT_FLAGS, 1 << 3),
                    (field::FIELD_PLAYER_DUEL_ARBITER, 7),
                    (field::FIELD_PLAYER_DUEL_TEAM, 1),
                ])),
            ))
            .id();
        {
            let mut idx = app.world_mut().resource_mut::<GuidIndex>();
            idx.0.insert(ME, me_e);
            idx.0.insert(HOSTILE, hostile_e);
            idx.0.insert(FRIENDLY, friendly_e);
        }
        app.world_mut().resource_mut::<SelfGuid>().0 = Some(ME);

        let fire_start =
            |app: &mut App, caster: u64, target: Option<u64>, mask: u32, hidden: bool| {
                app.world_mut()
                    .run_system_once(
                        move |mut commands: Commands,
                              index: Res<GuidIndex>,
                              casting: Query<&Casting>,
                              self_guid: Res<SelfGuid>,
                              spells: Res<Spells>,
                              mut cast_events: MessageWriter<CastEvent>,
                              mut ui: ResMut<crate::ui_host::script::live::UiEvents>| {
                            spell_start(
                                caster,
                                0,
                                SPELL_ID,
                                if hidden { 0x1 } else { 0 },
                                1500,
                                target,
                                mask,
                                None,
                                None,
                                &mut commands,
                                &index,
                                &casting,
                                &mut cast_events,
                                &self_guid,
                                false,
                                &mut ui,
                                Some(&spells),
                                None,
                                0,
                            );
                        },
                    )
                    .unwrap();
                crate::ui_host::script::live::UiEvents::run_steps(app.world_mut());
            };

        // Missing TARGET_FLAG_UNIT (0x2): ignored.
        fire_start(&mut app, HOSTILE, Some(ME), 0, false);
        assert_eq!(app.world().resource::<Selection>().guid, None);

        // Friendly caster: ignored.
        fire_start(&mut app, FRIENDLY, Some(ME), 0x2, false);
        assert_eq!(app.world().resource::<Selection>().guid, None);

        // Hostile caster targeting someone else: ignored.
        fire_start(&mut app, HOSTILE, Some(FRIENDLY), 0x2, false);
        assert_eq!(app.world().resource::<Selection>().guid, None);

        // Own cast: ignored.
        fire_start(&mut app, ME, Some(ME), 0x2, false);
        assert_eq!(app.world().resource::<Selection>().guid, None);

        // Hidden hostile start targeting us with TARGET_FLAG_UNIT: auto-targets caster.
        fire_start(&mut app, HOSTILE, Some(ME), 0x2, true);
        assert_eq!(app.world().resource::<Selection>().guid, Some(HOSTILE));

        // When a target is already held, another hostile caster does not replace it.
        app.world_mut().resource_mut::<Selection>().guid = Some(FRIENDLY);
        fire_start(&mut app, HOSTILE, Some(ME), 0x2, false);
        assert_eq!(app.world().resource::<Selection>().guid, Some(FRIENDLY));
    }

    /// `#671` (`0x808394`-`0x8083ea`): on the wire reason, an auto-ranged failure cancels the
    /// repeat only on the `0x808bf8` table's fatal reasons (out of range, facing, ammo, targets);
    /// any other repeating spell cancels on every reason but `DONT_REPORT` (wire `0x1b`).
    #[test]
    fn auto_ranged_failure_filter_only_cancels_on_fatal_reasons() {
        const AUTO_SHOT: u32 = 75;
        const SHOOT: u32 = 5019;
        let ranged = AutoRepeatActive(Some(AUTO_SHOT), Some(AUTO_SHOT), None);
        // Wire 0x1b (DONT_REPORT) and every reason outside the table keep it armed.
        for non_fatal in [0x0d, 0x1b, 0x28, 0x2e, 0x39, 0x57, 0x73, 0x85] {
            assert!(
                !should_cancel_repeat_on_failure(&ranged, AUTO_SHOT, non_fatal),
                "wire reason {non_fatal:#x} must not cancel auto-ranged repeat"
            );
        }
        // Wire: 0x0b BAD_IMPLICIT_TARGETS, 0x0c BAD_TARGETS, 0x17 CASTER_DEAD, 0x1c-0x1f
        // EQUIPPED_ITEM*, 0x34 NEED_AMMO, 0x61 OUT_OF_RANGE, 0x80 TOO_CLOSE, 0x86 UNIT_NOT_INFRONT.
        for fatal in [
            0x0b, 0x0c, 0x17, 0x1c, 0x1d, 0x1e, 0x1f, 0x34, 0x61, 0x80, 0x86,
        ] {
            assert!(
                should_cancel_repeat_on_failure(&ranged, AUTO_SHOT, fatal),
                "wire reason {fatal:#x} must cancel auto-ranged repeat"
            );
        }
        // A repeating spell that is not the auto-ranged one: every reason but DONT_REPORT.
        let wand = AutoRepeatActive(Some(SHOOT), None, None);
        assert!(!should_cancel_repeat_on_failure(&wand, SHOOT, 0x1b));
        assert!(should_cancel_repeat_on_failure(&wand, SHOOT, 0x61));
        assert!(should_cancel_repeat_on_failure(&wand, SHOOT, 0x57));
    }

    /// A controlled pet or vehicle's cast (`0x7fe8d0`: `UNIT_FIELD_CHARM` when non-zero, else
    /// `UNIT_FIELD_SUMMON`) finishes through `0x8054f0` on `SMSG_SPELL_GO` (`0x80fe9d`) and
    /// `SMSG_SPELL_FAILURE`/`SMSG_SPELL_FAILED_OTHER` (`0x809dc1`, `0x806bbe`), releasing its
    /// pending record and signalling `ACTIONBAR_UPDATE_STATE` + `CURRENT_SPELL_CAST_CHANGED`
    /// (`0x8055b5` -> `0x53b480`), and signals on non-hidden `SMSG_SPELL_START` (`0x8054c0`).
    #[test]
    fn a_controlled_units_casts_release_and_signal_selection() {
        use bevy::ecs::system::RunSystemOnce;
        const ME: u64 = 0x10;
        const VEHICLE: u64 = 0xF150_0081_2604_0277;
        const OTHER: u64 = 0xF150_0081_2604_0299;
        const GRAB_PYRITE: u32 = 67372;

        let setup = |field: u16, controlled: u64| {
            let mut app = crate::game_plugins::schedule_tests::headless_client();
            let world = app.world_mut();
            let script = benilla_ui::script::UiScript::new().expect("VM");
            script
                .run(
                    r#"SEEN = {}
                    local f = CreateFrame("Frame")
                    f:RegisterEvent("ACTIONBAR_UPDATE_STATE")
                    f:RegisterEvent("CURRENT_SPELL_CAST_CHANGED")
                    f:SetScript("OnEvent", function(_, e) SEEN[#SEEN + 1] = e end)"#,
                )
                .expect("lua");
            world.insert_non_send_resource(script);
            let me_e = world
                .spawn((
                    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                        (field, controlled as u32),
                        (field + 1, (controlled >> 32) as u32),
                    ])),
                    benilla_session::net::SelfPlayer,
                ))
                .id();
            let veh_e = world.spawn_empty().id();
            let other_e = world.spawn_empty().id();
            world.insert_resource(SelfGuid(Some(ME)));
            let mut index = world.resource_mut::<GuidIndex>();
            index.0.insert(ME, me_e);
            index.0.insert(VEHICLE, veh_e);
            index.0.insert(OTHER, other_e);
            app
        };
        let seen = |world: &World| -> Vec<String> {
            world
                .non_send_resource::<benilla_ui::script::UiScript>()
                .eval("return SEEN")
                .expect("eval")
        };

        let spell_go_ev = |caster: u64, cast_count: u8, cast_flags: u32| SessionEvent::SpellGo {
            caster,
            cast_count,
            spell_id: GRAB_PYRITE,
            cast_flags,
            server_time: 0,
            hits: vec![],
            misses: vec![],
            reflects: vec![],
            target: None,
            go_target: None,
            target_mask: 0,
            src: None,
            dest: None,
            power: None,
            ammo: None,
            item_caster: None,
            trajectory: None,
            dest_counter: 0,
            points: vec![],
        };

        // 1. Charmed/summoned vehicle SMSG_SPELL_GO (cast_count != 0, non-hidden): releases
        // pending and fires ACTIONBAR_UPDATE_STATE + CURRENT_SPELL_CAST_CHANGED.
        for field in [
            benilla_protocol::field::FIELD_UNIT_CHARM,
            benilla_protocol::field::FIELD_UNIT_SUMMON,
        ] {
            let mut app = setup(field, VEHICLE);
            let world = app.world_mut();
            world
                .resource_mut::<PendingCast>()
                .file(crate::spell::PendingRecord {
                    pet: true,
                    ..crate::spell::PendingRecord::player(GRAB_PYRITE, 4, VEHICLE)
                });
            world
                .run_system_once_with(on_spell_go, spell_go_ev(VEHICLE, 4, 0x100))
                .unwrap();
            assert!(
                world
                    .resource::<PendingCast>()
                    .find(GRAB_PYRITE, 4)
                    .is_some(),
                "record stays until finish step after cast listeners"
            );
            crate::ui_host::script::live::fire_handler_events(world);
            assert!(world
                .resource::<PendingCast>()
                .find(GRAB_PYRITE, 4)
                .is_none());
            assert_eq!(
                seen(world),
                ["ACTIONBAR_UPDATE_STATE", "CURRENT_SPELL_CAST_CHANGED"],
                "field {field}: expected selection update after vehicle GO"
            );
        }

        // 2. Hidden GO (`cast_flags & 1 != 0`) releases pending without selection update (`0x80fe86`).
        {
            let mut app = setup(benilla_protocol::field::FIELD_UNIT_CHARM, VEHICLE);
            let world = app.world_mut();
            world
                .resource_mut::<PendingCast>()
                .file(crate::spell::PendingRecord {
                    pet: true,
                    ..crate::spell::PendingRecord::player(GRAB_PYRITE, 5, VEHICLE)
                });
            world
                .run_system_once_with(on_spell_go, spell_go_ev(VEHICLE, 5, 0x1))
                .unwrap();
            crate::ui_host::script::live::fire_handler_events(world);
            assert!(world
                .resource::<PendingCast>()
                .find(GRAB_PYRITE, 5)
                .is_none());
            assert!(seen(world).is_empty(), "{:?}", seen(world));
        }

        // 3. `cast_count == 0` GO skips selection update (`0x8055ac`).
        {
            let mut app = setup(benilla_protocol::field::FIELD_UNIT_CHARM, VEHICLE);
            let world = app.world_mut();
            world
                .run_system_once_with(on_spell_go, spell_go_ev(VEHICLE, 0, 0x100))
                .unwrap();
            crate::ui_host::script::live::fire_handler_events(world);
            assert!(seen(world).is_empty(), "{:?}", seen(world));
        }

        // 4. Uncontrolled unit GO skips selection update.
        {
            let mut app = setup(benilla_protocol::field::FIELD_UNIT_CHARM, VEHICLE);
            let world = app.world_mut();
            world
                .run_system_once_with(on_spell_go, spell_go_ev(OTHER, 4, 0x100))
                .unwrap();
            crate::ui_host::script::live::fire_handler_events(world);
            assert!(seen(world).is_empty(), "{:?}", seen(world));
        }

        // 5. Controlled unit SMSG_SPELL_FAILURE / SMSG_SPELL_FAILED_OTHER releases pending and
        // signals selection (`0x809dc1`, `0x806bbe` -> `0x8054f0`).
        for other in [false, true] {
            let mut app = setup(benilla_protocol::field::FIELD_UNIT_CHARM, VEHICLE);
            let world = app.world_mut();
            world
                .resource_mut::<PendingCast>()
                .file(crate::spell::PendingRecord {
                    pet: true,
                    ..crate::spell::PendingRecord::player(GRAB_PYRITE, 6, VEHICLE)
                });
            world
                .run_system_once_with(
                    on_spell_failed,
                    SessionEvent::SpellFailed {
                        other,
                        caster: VEHICLE,
                        cast_count: 6,
                        spell_id: GRAB_PYRITE,
                        reason: 0x0c,
                        wire_reason: 0x0c,
                    },
                )
                .unwrap();
            crate::ui_host::script::live::fire_handler_events(world);
            assert!(world
                .resource::<PendingCast>()
                .find(GRAB_PYRITE, 6)
                .is_none());
            assert_eq!(
                seen(world),
                ["ACTIONBAR_UPDATE_STATE", "CURRENT_SPELL_CAST_CHANGED"],
                "other={other}: expected selection update on vehicle failure"
            );
        }

        // 6. Controlled unit SMSG_SPELL_START signals selection when non-hidden & cast_count != 0
        // (`0x8054c0`-`0x8054e5`).
        for (cast_flags, expect) in [(0u32, true), (0x1u32, false)] {
            let mut app = setup(benilla_protocol::field::FIELD_UNIT_CHARM, VEHICLE);
            let world = app.world_mut();
            world
                .run_system_once_with(
                    on_spell_start,
                    SessionEvent::SpellStart {
                        caster: VEHICLE,
                        cast_count: 7,
                        spell_id: GRAB_PYRITE,
                        cast_flags,
                        cast_time_ms: 0,
                        target: None,
                        target_mask: 0,
                        power: None,
                        ammo_display_id: None,
                        immunities: None,
                    },
                )
                .unwrap();
            crate::ui_host::script::live::fire_handler_events(world);
            let got = seen(world);
            let expected: &[&str] = if expect {
                &["ACTIONBAR_UPDATE_STATE", "CURRENT_SPELL_CAST_CHANGED"]
            } else {
                &[]
            };
            assert_eq!(got, expected, "cast_flags={cast_flags:#x}");
        }
    }
}
