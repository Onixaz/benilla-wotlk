//! The pet's packet handlers: `SMSG_PET_SPELLS` and `SMSG_PET_MODE` write [`PetBar`]; the refusals
//! show in the handler's turn, the tame failure and the pet's sounds go to their queues. The pet's
//! refusals share the player's red line but not its message tables: the reference maps them in
//! their own handlers to say "your pet" where the player's say "you".

use std::time::Instant;

use bevy::prelude::*;

use benilla_protocol::messages::{PetMode, PetSpells};
use benilla_protocol::{SessionEvent, SessionEventKind};
use benilla_ui::names::NameError;

use benilla_assets::coords::wow_to_bevy;

use super::PetBar;
use crate::net::NetHandlerApp;
use crate::windows::action::Spells;
use benilla_session::net::{GuidIndex, PetDismissSoundMessage, PetTalkMessage};
use benilla_ui::frames::action::errors::UiError;

pub(super) fn register(app: &mut App) {
    use SessionEventKind as K;
    app.net_handler(K::PetSpells, on_spells)
        .net_handler(K::PetMode, on_mode)
        .net_handler(K::PetActionFeedback, on_action_feedback)
        .net_handler(K::PetCastFailed, on_cast_failed)
        .net_handler(K::PetTameFailure, on_tame_failure)
        .net_handler(K::PetNameInvalid, on_refusal_line)
        .net_handler(K::PetBroken, on_refusal_line)
        .net_handler(K::PetActionSound, on_action_sound)
        .net_handler(K::PetDismissSound, on_dismiss_sound)
        .net_handler(K::PetLearnedSpell, on_spell_line)
        .net_handler(K::PetUnlearnedSpell, on_spell_line)
        .net_handler(K::PetRenameable, on_renameable)
        .net_handler(K::PetGuids, on_guids)
        .net_handler(K::Disconnected, on_session_end)
        .net_handler(K::LoggedOut, on_left_world);
}

/// Leaving the world drops the possess spell as the world leave's pet part does (`0x5d3360`), and a world entry's pet step not yet run.
fn on_left_world(
    In(ev): In<SessionEvent>,
    mut possess: ResMut<super::possess::PossessSpell>,
    owed: Option<ResMut<super::possess::WorldEntryPetStep>>,
    ui: Option<ResMut<crate::ui_host::script::live::UiEvents>>,
) {
    if let SessionEvent::LoggedOut = ev {
        // The owed entry step is benilla's latch, dropped before the possess zero raises (`0x5d3360`).
        if let Some(mut owed) = owed {
            *owed = Default::default();
        }
        drop_possess(&mut possess, ui);
    }
}

/// A lost socket sends no zero-guid `SMSG_PET_SPELLS`, so the session end resets the bar itself.
fn on_session_end(
    In(_): In<SessionEvent>,
    mut bar: ResMut<PetBar>,
    mut list: ResMut<super::PetList>,
    mut possess: ResMut<super::possess::PossessSpell>,
    owed: Option<ResMut<super::possess::WorldEntryPetStep>>,
    ui: Option<ResMut<crate::ui_host::script::live::UiEvents>>,
) {
    bar.clear();
    list.0.clear();
    if let Some(mut owed) = owed {
        *owed = Default::default();
    }
    drop_possess(&mut possess, ui);
}

/// The world leave's possess zero (`0x5d3360`), firing `UPDATE_BONUS_ACTIONBAR` when one was held.
fn drop_possess(
    possess: &mut super::possess::PossessSpell,
    ui: Option<ResMut<crate::ui_host::script::live::UiEvents>>,
) {
    match ui {
        Some(mut ui) => super::possess::set_possess_spell(possess, 0, &mut ui),
        None => possess.0 = 0,
    }
}

fn on_spells(
    In(ev): In<SessionEvent>,
    catalog: Option<Res<Spells>>,
    mut bar: ResMut<PetBar>,
    mut list: ResMut<super::PetList>,
    mut possess: ResMut<super::possess::PossessSpell>,
    combat: PetCombat,
    player: Query<&benilla_session::net::ObjectStore, With<benilla_session::net::SelfPlayer>>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    mods: Res<crate::spell::SpellModifiers>,
) {
    if let SessionEvent::PetSpells(spells) = ev {
        let changed = pet_spells(*spells, catalog.as_deref(), &mods, &mut bar, &mut list);
        let held = combat.held(bar.spells.pet_guid);
        let dead = player.iter().next().is_some_and(player_dead);
        set_pet_tail(changed, &mut bar, &mut possess, held, dead, &mut ui);
        // The book update with its macro pass, then `SPELLS_CHANGED` on every packet (`0x5d6d6d`, `0x53cea3`, `0x53ceae`).
        ui.world(crate::windows::macros::book_rebind);
        ui.fire("SPELLS_CHANGED", Vec::new());
    }
}

/// The held pet's combat test (`0x71afb0`): `UNIT_FIELD_FLAGS` `0x800`, or an auto-attack running.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct PetCombat<'w, 's> {
    index: Option<Res<'w, GuidIndex>>,
    units: Query<
        'w,
        's,
        (
            &'static benilla_session::net::ObjectStore,
            Option<&'static crate::units::creature_anim::Engaged>,
        ),
    >,
}

/// The held pet as the setter's tail tests it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct HeldPet {
    /// The combat test (`0x71afb0`).
    pub(crate) in_combat: bool,
    /// It can gain experience (`0x71b630`), a hunter's pet.
    pub(crate) can_gain_xp: bool,
}

impl PetCombat<'_, '_> {
    /// `None` when `guid` names no held unit (`0x5d6a6d`), else its two tests.
    pub(crate) fn held(&self, guid: u64) -> Option<HeldPet> {
        let index = self.index.as_ref()?;
        let &e = index.0.get(&guid)?;
        let (store, engaged) = self.units.get(e).ok()?;
        let creator = store
            .0
            .unit_created_by()
            .and_then(|g| index.0.get(&g))
            .and_then(|&c| self.units.get(c).ok())
            .map(|(s, _)| s);
        store.0.is_unit().then(|| HeldPet {
            in_combat: store.0.unit_flags() & super::unit::UNIT_FLAG_PET_IN_COMBAT != 0
                || engaged.is_some(),
            can_gain_xp: super::temp_bar::can_gain_xp(store, creator),
        })
    }
}

/// Our health at or below 0, the setter's dead test on the active player (`0x5d6b55`).
pub(crate) fn player_dead(store: &benilla_session::net::ObjectStore) -> bool {
    store.0.unit_health().is_some_and(|h| h as i32 <= 0)
}

/// The pet setter's tail (`0x5d6a2f`-`0x5d6b80`): on a new guid the latches drop, a held head's tests run, an empty head zeroes the pet's combo points (`0x5d6ab0`), then `UNIT_PET`; every call updates the temporary bar (`0x5d6ad2`); a new guid while we are `dead` fires `RAISED_AS_GHOUL` for a head (`0x5d6b80`), else refreshes the active player (`0x5d6b6f`); the modal test and cancel run after the temporary bar (`0x5d6afb`-`0x5d6b24`).
pub(crate) fn set_pet_tail(
    changed: bool,
    bar: &mut PetBar,
    possess: &mut super::possess::PossessSpell,
    held: Option<HeldPet>,
    dead: bool,
    ui: &mut crate::ui_host::script::live::UiEvents,
) {
    let head = bar.spells.pet_guid != 0;
    if changed {
        // The possess latch and the attacking global drop (`0x5d6a3c`, `0x5d6a42`).
        possess.1 = false;
        bar.attacking = false;
        if !head {
            ui.world(zero_pet_combo);
            // The pet's talent tabs emptied (`0x5d6ab6`).
            ui.world(|world| crate::windows::talent::update_pet_tabs(world, 0));
        } else {
            if let Some(held) = held {
                // The combat test (`0x5d6a80`), then a hunter's pet closes the pet UI (`0x5d6a94`).
                bar.attacking = held.in_combat;
                if held.can_gain_xp {
                    ui.fire("PET_UI_CLOSE", Vec::new());
                }
            }
            // The pet's talent tabs for the family the setter was handed (`0x5d6aa0`).
            let family = u32::from(bar.spells.family);
            ui.world(move |world| crate::windows::talent::update_pet_tabs(world, family));
        }
        // `UNIT_PET` (`0x5d6aca`), whose `"pet"` resolves at the call (`0x60acc3`).
        ui.fire(
            "UNIT_PET",
            vec![benilla_ui::script::ScriptValue::Str("player".into())],
        );
    }
    // The temporary bar, then the modal test and cancel on the guid the setter was handed (`0x5d6ad2`, `0x5d6afb`-`0x5d6b24`).
    let handed = bar.spells.pet_guid;
    ui.world(move |world| {
        super::temp_bar::update_pet_temp_bar_step(world);
        crate::spell::pet_setter_cancel(world, changed, handed);
    });
    if changed && dead {
        if head {
            ui.fire("RAISED_AS_GHOUL", Vec::new());
        } else {
            crate::player::death::refresh_active_player(0, ui);
        }
    }
}

/// The setter's empty arm (`0x5d6ab0`) runs the pet info's combo set (`0x5d34b0`) with zeros: the bank zeroed as a pet combo packet sets it, its signal to the pet info's pet as it stands.
fn zero_pet_combo(world: &mut World) {
    let pet = world
        .get_resource::<PetBar>()
        .map_or(0, crate::spell::combo::pet_info_pet);
    world.try_resource_scope(|world, mut combo: Mut<crate::spell::ComboPoints>| {
        let mut ui = world.resource_mut::<crate::ui_host::script::live::UiEvents>();
        crate::spell::combo::set_pet_combo(&mut combo, Default::default(), pet, &mut ui);
    });
}

fn on_mode(
    In(ev): In<SessionEvent>,
    mut bar: ResMut<PetBar>,
    list: Res<super::PetList>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    if let SessionEvent::PetMode(mode) = ev {
        if pet_mode(mode, list.head().unwrap_or(0), &mut bar) {
            // `PET_BAR_UPDATE` whatever changed (`0x5d3689`).
            ui.fire("PET_BAR_UPDATE", Vec::new());
        }
    }
}

fn on_action_feedback(
    In(ev): In<SessionEvent>,
    catalog: Option<Res<Spells>>,
    mut bar: ResMut<PetBar>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    if let SessionEvent::PetActionFeedback { reason, spell } = ev {
        let helpful = catalog
            .as_deref()
            .and_then(|c| c.catalog.get(spell))
            .is_some_and(|d| d.is_helpful());
        debug!("net: pet action feedback {reason}");
        // The line shows in the handler's turn, ahead of the refund (`0x5d4e3c`, `0x5d4e65`).
        let Some(key) = pet_feedback_key(reason, helpful) else {
            if matches!(reason, 2 | 3) {
                pet_refund_start(&mut bar, spell, &mut ui);
            }
            return;
        };
        crate::windows::action::show_in_turn(&mut ui, "ui_pet", UiError::key(key));
        // A refused target refunds the spell's start cooldown after the line's listeners (`0x5d4e42`, `0x5d4e83`).
        if matches!(reason, 2 | 3) {
            ui.world(move |world| {
                let ran = world.run_system_cached_with(
                    |In(spell): In<u32>,
                     mut bar: ResMut<PetBar>,
                     mut ui: ResMut<crate::ui_host::script::live::UiEvents>| {
                        pet_refund_start(&mut bar, spell, &mut ui);
                    },
                    spell,
                );
                crate::windows::cast::step_ran(ran, "a pet feedback's refund");
            });
        }
    }
}

/// The pet history's start-cooldown refund (`0x804780`): the spellbook's flush when a record matched (`0x80476d`), then the pet bar's (`0x804792`).
fn pet_refund_start(bar: &mut PetBar, spell: u32, ui: &mut crate::ui_host::script::live::UiEvents) {
    if bar.cooldowns.clear_gcd(spell, Instant::now()) {
        crate::windows::action::signals::spellbook(ui);
    }
    ui.fire("PET_BAR_UPDATE_COOLDOWN", Vec::new());
}

/// `SMSG_PET_CAST_FAILED` (`0x806c30`) in 12340's order: the start cooldown's refund, the pet's line (`0x806d60` -> `0x805610`), its cast's end (`0x80584a`), then the finish, whose release of the record the handler found (`0x806d2e`) runs after their listeners (`0x805854` -> `0x8055a2`).
fn on_cast_failed(
    In(ev): In<SessionEvent>,
    mut bar: ResMut<super::PetBar>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    if let SessionEvent::PetCastFailed {
        cast_count,
        spell_id,
        reason,
        arg,
        arg2,
        wire_reason,
    } = ev
    {
        // The start cooldown the press armed refunds on the pet history, then the pet bar's flush (`0x806d41`, `0x806d46`).
        pet_refund_start(&mut bar, spell_id, &mut ui);
        pet_cast_failed(spell_id, reason, arg, arg2, &mut *ui);
        ui.world(move |world| pet_cast_end(world, spell_id, cast_count, reason, wire_reason));
    }
}

/// The pet display's tail after its line's listeners (`0x80581c`): the end on the casting unit alone (`0x80583d`, `0x80584a`), its `UNIT_SPELLCAST_FAILED`, then the finish's release and selection update (`0x805854` -> `0x8054f0`: `0x8055a2`, `0x8055b5`).
fn pet_cast_end(world: &mut World, spell_id: u32, cast_count: u8, reason: u8, wire_reason: u8) {
    let ran = world.run_system_cached_with(
        |In((spell_id, cast_count, wire_reason)): In<(u32, u8, u8)>, mut ends: PetCastEnd| {
            ends.end(spell_id, cast_count, wire_reason)
        },
        (spell_id, cast_count, wire_reason),
    );
    let Some(pet) = crate::ui_host::script_calls::step_ran(ran).flatten() else {
        return;
    };
    let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() else {
        return;
    };
    ui.cast_edge(crate::windows::cast::CastBarEdge::Failed {
        caster: pet,
        spell_id,
        cast_count,
        reason,
    });
    ui.world(move |world| {
        let owned = world
            .run_system_cached_with(
                |In(pet): In<u64>,
                 self_guid: Option<Res<benilla_session::net::SelfGuid>>,
                 player: Query<
                    &benilla_session::net::ObjectStore,
                    With<benilla_session::net::SelfPlayer>,
                >| {
                    self_guid.is_some_and(|g| g.0 == Some(pet))
                        || player
                            .iter()
                            .next()
                            .is_some_and(|s| s.0.unit_pet_guid() == Some(pet))
                },
                pet,
            )
            .unwrap_or(false);
        if let Some(mut pending) = world.get_resource_mut::<crate::spell::PendingCast>() {
            pending.release(spell_id, cast_count);
        }
        if owned && cast_count != 0 {
            if let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>()
            {
                crate::windows::action::signals::selection(&mut ui);
            }
        }
    });
}

/// What the pet's end-cast reaches: the record's caster (`0x80581c`), else the charm, else the summon (`0x806c5b`, `0x80521e`).
#[derive(bevy::ecs::system::SystemParam)]
struct PetCastEnd<'w, 's> {
    commands: Commands<'w, 's>,
    pending: Option<Res<'w, crate::spell::PendingCast>>,
    player: Query<
        'w,
        's,
        &'static benilla_session::net::ObjectStore,
        With<benilla_session::net::SelfPlayer>,
    >,
    index: Res<'w, GuidIndex>,
    casting: Query<'w, 's, &'static crate::units::creature_anim::Casting>,
    cast_events: MessageWriter<'w, crate::units::creature_anim::CastEvent>,
    play_seq: ResMut<'w, crate::units::creature_anim::PlaySeq>,
}

impl PetCastEnd<'_, '_> {
    /// The caster's running cast of this spell and count ends (`0x7fed81`); any other cast's end leaves it. The caster's guid, when it is streamed.
    fn end(&mut self, spell_id: u32, cast_count: u8, wire_reason: u8) -> Option<u64> {
        // The display's tail ends the record's own caster (`0x80581f`-`0x805833`); with no record the handler's stand-in carries the pet (`0x80521e`).
        let recorded = self
            .pending
            .as_deref()
            .and_then(|p| p.find(spell_id, cast_count))
            .map(|r| r.caster)
            .filter(|&c| c != 0);
        let pet =
            recorded.or_else(|| self.player.iter().next().and_then(|s| s.0.unit_pet_guid()))?;
        let &entity = self.index.0.get(&pet)?;
        let seq = self.play_seq.next();
        let running = self
            .casting
            .get(entity)
            .is_ok_and(|c| c.ended_by(spell_id, cast_count));
        if running {
            self.commands
                .entity(entity)
                .remove::<crate::units::creature_anim::Casting>();
        }
        self.cast_events
            .write(crate::units::creature_anim::CastEvent {
                entity,
                spell_id,
                kind: crate::units::creature_anim::CastEventKind::Fail {
                    interrupt: false,
                    wire_reason,
                    ends_cast: running,
                },
                cast_count,
                seq,
            });
        Some(pet)
    }
}

fn on_tame_failure(
    In(ev): In<SessionEvent>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    if let SessionEvent::PetTameFailure { reason } = ev {
        crate::windows::action::show_in_turn(&mut ui, "ui_pet", tame_failure_line(reason));
    }
}

/// `SMSG_PET_NAME_INVALID` (`0x6e2fb1`): the name error (`0x6e2fc0`), then with declined forms `PET_FORCE_NAME_DECLENSION` (`0x6e303d`); `SMSG_PET_BROKEN`'s line.
fn on_refusal_line(
    In(ev): In<SessionEvent>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    use benilla_ui::script::ScriptValue;
    match ev {
        SessionEvent::PetNameInvalid {
            code,
            name,
            declensions: forms,
        } => {
            crate::windows::action::show_in_turn(&mut ui, "ui_pet", pet_name_invalid(code));
            if let Some([a, b, c, d, e]) = forms {
                ui.fire(
                    "PET_FORCE_NAME_DECLENSION",
                    vec![
                        ScriptValue::Str(name),
                        ScriptValue::Str(a),
                        ScriptValue::Str(b),
                        ScriptValue::Str(c),
                        ScriptValue::Str(d),
                        ScriptValue::Str(e),
                    ],
                );
            }
        }
        SessionEvent::PetBroken => {
            debug!("net: pet ran away");
            crate::windows::action::show_in_turn(&mut ui, "ui_pet", UiError::key("ERR_PET_BROKEN"));
        }
        _ => {}
    }
}

fn on_action_sound(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    mut talks: MessageWriter<PetTalkMessage>,
) {
    if let SessionEvent::PetActionSound { pet_guid, talk } = ev {
        pet_action_sound(pet_guid, talk, &index, &mut talks);
    }
}

fn on_dismiss_sound(In(ev): In<SessionEvent>, mut sounds: MessageWriter<PetDismissSoundMessage>) {
    if let SessionEvent::PetDismissSound { model_id, position } = ev {
        pet_dismiss_sound(model_id, position, &mut sounds);
    }
}

fn on_spell_line(
    In(ev): In<SessionEvent>,
    catalog: Option<Res<Spells>>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    let line = match ev {
        SessionEvent::PetLearnedSpell { spell_id } => {
            pet_spell_line(spell_id, true, catalog.as_deref())
        }
        SessionEvent::PetUnlearnedSpell { spell_id } => {
            pet_spell_line(spell_id, false, catalog.as_deref())
        }
        _ => None,
    };
    if let Some(line) = line {
        crate::windows::action::show_in_turn(&mut ui, "ui_pet", line);
    }
}

/// `SMSG_PET_RENAMEABLE` (`0x5d3140`): `PET_RENAMEABLE`, which the stock `PetFrame` answers with the `RENAME_PET` popup (`0x5d3147`).
fn on_renameable(In(ev): In<SessionEvent>, mut ui: ResMut<crate::ui_host::script::live::UiEvents>) {
    if let SessionEvent::PetRenameable = ev {
        debug!("net: pet renameable");
        ui.fire("PET_RENAMEABLE", Vec::new());
    }
}

fn on_guids(In(ev): In<SessionEvent>, mut bar: ResMut<PetBar>, mut list: ResMut<super::PetList>) {
    if let SessionEvent::PetGuids(guids) = ev {
        pet_guids(guids, &mut bar, &mut list);
    }
}

/// `SMSG_PET_SPELLS`: replace the whole bar and reseed the pet's cooldowns from its tail. A zero
/// guid is the teardown (`Player::RemovePetActionBar`), cooldowns included.
fn pet_spells(
    spells: PetSpells,
    catalog: Option<&Spells>,
    mods: &crate::spell::SpellModifiers,
    bar: &mut PetBar,
    list: &mut super::PetList,
) -> bool {
    // The setter compares the guid it caches, then caches the new one (`0x5d690f`, `0x5d6932`).
    let changed = std::mem::replace(&mut bar.cached, spells.pet_guid) != spells.pet_guid;
    if spells.pet_guid == 0 {
        if bar.spells.pet_guid != 0 {
            debug!("net: pet bar torn down");
        }
        // The words, the pet book and the pet's cooldowns empty first (`0x5d6ba0`, `0x5d6be1`), then the setter empties the list and the expiry (`0x5d6943`, `0x5d6a29`).
        bar.spells = PetSpells::default();
        bar.cooldowns.clear_silent();
        bar.expires = None;
        list.0.clear();
        return changed;
    }
    // The pet setter (`0x5d6900`): a listed guid moves to the head, swapping places with it; an
    // unlisted one becomes the whole list.
    match list.0.iter().position(|&g| g == spells.pet_guid) {
        Some(i) => list.0.swap(0, i),
        None => list.0 = vec![spells.pet_guid],
    }
    debug!(
        "net: pet bar for {:#x} — react {} command {} {}, {} known spell(s), {} cooldown(s)",
        spells.pet_guid,
        spells.react_state(),
        spells.command_state(),
        if spells.vehicle() {
            "VEHICLE"
        } else {
            "usable"
        },
        spells.spells.len(),
        spells.cooldowns.len(),
    );
    debug!(
        "net: pet bar slots — {}",
        spells
            .bar
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let what = match e.kind() {
                    benilla_protocol::messages::PET_ACT_COMMAND => format!("cmd {}", e.action()),
                    benilla_protocol::messages::PET_ACT_REACTION => format!("react {}", e.action()),
                    _ if e.is_empty() => "empty".to_string(),
                    _ => match catalog.and_then(|c| c.catalog.get(e.action())) {
                        Some(d) => format!("{} ({})", d.name, e.action()),
                        None => format!("spell {} NOT IN CATALOG", e.action()),
                    },
                };
                format!("{}:{what}/{:#04x}", i + 1, e.kind())
            })
            .collect::<Vec<_>>()
            .join(" ")
    );
    // vmangos sends the pet's passives here too; the book skips `DO_NOT_DISPLAY`.
    debug!(
        "net: pet spellbook — {}",
        spells
            .spells
            .iter()
            .map(|e| {
                match catalog.and_then(|c| c.catalog.get(e.action())) {
                    Some(d) if d.in_pet_book() => format!("{} ({})", d.name, e.action()),
                    Some(d) => format!("{} ({}) DO_NOT_DISPLAY", d.name, e.action()),
                    None => format!("{} NOT IN CATALOG", e.action()),
                }
            })
            .collect::<Vec<_>>()
            .join(" · ")
    );
    let now = Instant::now();
    // The pet setter re-arms the expiry on every packet, and a 0 duration clears it.
    bar.expires = (spells.duration_ms != 0)
        .then(|| now + std::time::Duration::from_millis(u64::from(spells.duration_ms)));
    bar.cooldowns.clear_silent();
    for cd in &spells.cooldowns {
        let display = catalog.and_then(|c| c.catalog.get(cd.spell_id));
        bar.cooldowns.seed_pet(cd, display, mods, now);
    }
    bar.spells = spells;
    changed
}

/// `SMSG_PET_GUIDS` (`0x5d6550`): the list replaced whole, with no event. Every pet verb reads the
/// list's head (`0x5d3390` with index 0), so the head is the bar's guid; an empty list is no pet
/// while the bar's words stay for the next `SMSG_PET_SPELLS`.
fn pet_guids(guids: Vec<u64>, bar: &mut PetBar, list: &mut super::PetList) {
    debug!("net: pet guids {guids:x?}");
    bar.spells.pet_guid = guids.first().copied().unwrap_or(0);
    list.0 = guids;
}

/// `Attributes & 0x10`, which picks `ERR_PET_LEARN_ABILITY_S` over the spell line (`0x5d4d62`).
const ATTR_ABILITY: u32 = 0x10;

/// `SMSG_PET_LEARNED_SPELL` / `SMSG_PET_UNLEARNED_SPELL` (`0x5d4c30`): one system chat line with
/// the name and rank, `"%s (%s)"`; an id `Spell.dbc` lacks says nothing.
fn pet_spell_line(spell_id: u32, learned: bool, catalog: Option<&Spells>) -> Option<UiError> {
    let display = catalog.and_then(|c| c.catalog.get(spell_id))?;
    let key = match (learned, display.attributes & ATTR_ABILITY != 0) {
        (false, _) => "ERR_PET_SPELL_UNLEARNED_S",
        (true, true) => "ERR_PET_LEARN_ABILITY_S",
        (true, false) => "ERR_PET_LEARN_SPELL_S",
    };
    debug!("net: pet spell {spell_id} — {key}");
    Some(UiError::s(key, display.ranked_name()))
}

/// `SMSG_PET_MODE` (`0x5d3630`): the state word alone, applied when the packet's guid is the pet list's `head`, 0 for an empty list (`0x5d366e`, `0x5d3683`); whether it applied.
fn pet_mode(mode: PetMode, head: u64, bar: &mut PetBar) -> bool {
    if mode.pet_guid != head {
        return false;
    }
    debug!("net: pet mode — state {:#010x}", mode.state);
    // The whole dword, as the client stores both packets' state.
    bar.spells.state = mode.state;
    true
}

/// The reference's switch (`0x5d4dc8`): 1 `ERR_PET_SPELL_DEAD` (`0x5d4dcf`), 2
/// `ERR_NO_ATTACK_TARGET` or, for a helpful spell, `ERR_GENERIC_NO_VALID_TARGETS` (`0x5d4e29`,
/// `0x5d4e36`), 3 `ERR_INVALID_ATTACK_TARGET` (`0x5d4e60`), 4 `ERR_PET_SPELL_NOPATH`
/// (`0x5d4e95`); other bytes show nothing.
fn pet_feedback_key(reason: u8, helpful: bool) -> Option<&'static str> {
    Some(match reason {
        1 => "ERR_PET_SPELL_DEAD",
        2 if helpful => "ERR_GENERIC_NO_VALID_TARGETS",
        2 => "ERR_NO_ATTACK_TARGET",
        3 => "ERR_INVALID_ATTACK_TARGET",
        4 => "ERR_PET_SPELL_NOPATH",
        _ => return None,
    })
}

/// `SMSG_PET_TAME_FAILURE`: the reason's `PETTAME_*` string, read through the VM's string lookup,
/// fills `ERR_TAME_FAILED` ("%s.", error id `0xee`), shown in the handler's turn. vmangos also
/// sends it for a summon while a pet or a charmed unit is out (`Spell.cpp:5467`).
pub(crate) fn tame_failure_line(reason: u8) -> UiError {
    let key = benilla_protocol::messages::pet_tame_failure_key(reason);
    debug!("net: pet tame failure {reason} ({key})");
    UiError::args(
        "ERR_TAME_FAILED",
        vec![benilla_ui::frames::action::errors::FillArg::Global(
            key.to_string(),
        )],
    )
}

/// `SMSG_PET_NAME_INVALID`: the server's name code through the name-error display, as the client's
/// own check would show it. No local name was applied, so nothing rolls back.
fn pet_name_invalid(code: u32) -> UiError {
    let key = NameError(code).key();
    debug!("net: pet name refused, code {code} ({key})");
    UiError::key(key)
}

/// `SMSG_PET_ACTION_SOUND`: dropped when the pet is not streamed; the sound layer checks the
/// selector ([`crate::sound::creature`]).
fn pet_action_sound(
    pet_guid: u64,
    talk: u32,
    index: &GuidIndex,
    talks: &mut MessageWriter<PetTalkMessage>,
) {
    debug!("net: pet talk {talk} from {pet_guid:#x}");
    if let Some(&unit) = index.0.get(&pet_guid) {
        talks.write(PetTalkMessage { unit, talk });
    }
}

/// `SMSG_PET_DISMISS_SOUND`: sounded a yard above the wire point (`fadd`), in WoW space, so before
/// the change to Bevy's.
fn pet_dismiss_sound(
    model_id: u32,
    position: [f32; 3],
    sounds: &mut MessageWriter<PetDismissSoundMessage>,
) {
    debug!("net: pet dismissed — model {model_id} at {position:?}");
    sounds.write(PetDismissSoundMessage {
        model_id,
        pos: wow_to_bevy([position[0], position[1], position[2] + 1.0]),
    });
}

/// `SMSG_PET_CAST_FAILED`: shown in the handler's turn as the pet's, so the display uses the
/// reference's pet table. Our cast state is untouched, and unlike the player's it writes no
/// combat-log line and plays no error sound.
fn pet_cast_failed(
    spell_id: u32,
    reason: u8,
    arg: Option<u32>,
    arg2: Option<u32>,
    errors: &mut impl crate::windows::action::CastRefusals,
) {
    debug!("net: pet cast failed — spell {spell_id} reason {reason:#04x} arg {arg:?} {arg2:?}");
    errors.push_pet(spell_id, reason, arg, arg2);
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::{PetActionEntry, PET_ACT_COMMAND, PET_COMMAND_ATTACK};

    fn a_bar(guid: u64) -> PetSpells {
        let mut s = PetSpells {
            pet_guid: guid,
            state: 0x0101, // react Defensive, command Follow
            ..Default::default()
        };
        s.bar[0] = PetActionEntry::from(PET_COMMAND_ATTACK | (u32::from(PET_ACT_COMMAND) << 24));
        s
    }

    /// The server's name code shows the client's own name error.
    #[test]
    fn a_refused_rename_shows_its_name_error() {
        let keys = [
            pet_name_invalid(NameError::TOO_LONG.0).key,
            pet_name_invalid(99).key,
        ];
        assert_eq!(keys, ["ERR_NAME_TOO_LONG", "ERR_NAME_INVALID"]);
    }

    #[test]
    fn a_zero_guid_tears_the_whole_bar_down() {
        let mut bar = PetBar::default();
        let mut list = super::super::PetList::default();
        pet_spells(a_bar(0x2A), None, &Default::default(), &mut bar, &mut list);
        assert_eq!(bar.spells.pet_guid, 0x2A);

        pet_spells(
            PetSpells::default(),
            None,
            &Default::default(),
            &mut bar,
            &mut list,
        );
        assert_eq!(bar.spells, PetSpells::default());
        assert!(!bar.has_bar());
    }

    /// The pet setter: each packet re-arms the expiry from its own duration, 0 clears it, and the
    /// teardown clears it too.
    #[test]
    fn each_pet_packet_rearms_or_clears_the_expiry() {
        let mut bar = PetBar::default();
        let mut list = super::super::PetList::default();
        let mut charm = a_bar(0x2A);
        charm.duration_ms = 60_000;
        let before = Instant::now();
        pet_spells(
            charm.clone(),
            None,
            &Default::default(),
            &mut bar,
            &mut list,
        );
        let left = bar.expires.expect("armed").duration_since(before);
        assert!(
            left >= std::time::Duration::from_secs(60) && left < std::time::Duration::from_secs(61)
        );

        pet_spells(a_bar(0x2A), None, &Default::default(), &mut bar, &mut list);
        assert_eq!(bar.expires, None, "a 0 duration clears it");
        pet_spells(charm, None, &Default::default(), &mut bar, &mut list);
        assert!(bar.expires.is_some());
        pet_spells(
            PetSpells::default(),
            None,
            &Default::default(),
            &mut bar,
            &mut list,
        );
        assert_eq!(bar.expires, None, "the teardown clears it");
    }

    #[test]
    fn pet_mode_only_writes_its_own_bar() {
        let mut bar = PetBar::default();
        let mut list = super::super::PetList::default();
        pet_spells(a_bar(0x2A), None, &Default::default(), &mut bar, &mut list);

        pet_mode(
            PetMode {
                pet_guid: 0x99,
                state: 0x0202,
            },
            list.head().unwrap_or(0),
            &mut bar,
        );
        assert_eq!(bar.spells.react_state(), 1, "a stranger's mode is ignored");

        pet_mode(
            PetMode {
                pet_guid: 0x2A,
                state: 0x0202,
            },
            list.head().unwrap_or(0),
            &mut bar,
        );
        assert_eq!(bar.spells.react_state(), 2);
        assert_eq!(bar.spells.command_state(), 2);
        assert_eq!(bar.spells.bar[0].action(), PET_COMMAND_ATTACK);
    }

    /// The setter's tail writes the attacking global only on a new guid (`0x5d6a42`), then from the new pet's combat test (`0x5d6a80`); every packet runs the temporary bar's update.
    #[test]
    fn the_attack_latch_survives_a_resend_and_dies_on_a_new_pet() {
        let mut bar = PetBar::default();
        let mut list = super::super::PetList::default();
        let mut possess = super::super::possess::PossessSpell::default();
        let mut ui = crate::ui_host::script::live::UiEvents::default();
        let mut set = |bar: &mut PetBar, guid, in_combat: Option<bool>| {
            let changed = pet_spells(a_bar(guid), None, &Default::default(), bar, &mut list);
            let held = in_combat.map(|in_combat| HeldPet {
                in_combat,
                can_gain_xp: false,
            });
            set_pet_tail(changed, bar, &mut possess, held, false, &mut ui);
        };
        set(&mut bar, 0x2A, None);
        bar.attacking = true;

        set(&mut bar, 0x2A, Some(false));
        assert!(bar.attacking, "the same pet re-sending keeps its attack");

        set(&mut bar, 0x99, None);
        assert!(!bar.attacking, "a different pet is not attacking");
        set(&mut bar, 0x2A, Some(true));
        assert!(bar.attacking, "a new pet in combat starts attacking");
    }

    fn catalog() -> Spells {
        let mut spells = Spells::empty_for_tests();
        let row = |name: &str, rank: &str, attributes| benilla_formats::SpellDisplay {
            name: name.to_string(),
            rank: Some(rank.to_string()),
            attributes,
            ..Default::default()
        };
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (17253, row("Bite", "Rank 1", 0x10)),
                (24450, row("Prowl", "", 0)),
            ]
            .into_iter()
            .collect(),
        );
        spells
    }

    /// `0x5d4c30`: `Attributes & 0x10` picks the ability line, the rank rides in parentheses, the
    /// unlearn has one line for both, and an id the table lacks says nothing.
    #[test]
    fn a_pet_learn_or_unlearn_prints_its_system_line() {
        let spells = catalog();
        let errors: Vec<UiError> = [
            pet_spell_line(17253, true, Some(&spells)),
            pet_spell_line(24450, true, Some(&spells)),
            pet_spell_line(17253, false, Some(&spells)),
            pet_spell_line(99999, true, Some(&spells)),
            pet_spell_line(17253, true, None),
        ]
        .into_iter()
        .flatten()
        .collect();
        let lines: Vec<(&str, Option<&str>)> = errors.iter().map(|e| (e.key, e.arg_s())).collect();
        assert_eq!(
            lines,
            [
                ("ERR_PET_LEARN_ABILITY_S", Some("Bite (Rank 1)")),
                ("ERR_PET_LEARN_SPELL_S", Some("Prowl")),
                ("ERR_PET_SPELL_UNLEARNED_S", Some("Bite (Rank 1)")),
            ]
        );
        for (key, _) in lines {
            let row = benilla_ui::messages::by_key(key).expect("a catalog row");
            assert_eq!(row.kind, benilla_ui::messages::MsgKind::Chat, "{key}");
        }
    }

    /// The pet setter moves a listed guid to the head and replaces the list with an unlisted one;
    /// `SMSG_PET_GUIDS` replaces it whole, its head the bar's guid.
    #[test]
    fn the_pet_list_follows_the_setter_and_the_guid_packet() {
        let mut bar = PetBar::default();
        let mut list = super::super::PetList::default();
        pet_spells(a_bar(0x2A), None, &Default::default(), &mut bar, &mut list);
        assert_eq!(list.0, [0x2A]);

        pet_guids(vec![0x2A, 0x99, 0x77], &mut bar, &mut list);
        assert_eq!(bar.spells.pet_guid, 0x2A);
        pet_spells(a_bar(0x77), None, &Default::default(), &mut bar, &mut list);
        assert_eq!(list.0, [0x77, 0x99, 0x2A], "a swap with the head");
        pet_spells(a_bar(0x55), None, &Default::default(), &mut bar, &mut list);
        assert_eq!(list.0, [0x55]);

        pet_guids(vec![0x99], &mut bar, &mut list);
        assert_eq!(bar.spells.pet_guid, 0x99, "the head is the pet");
        pet_guids(Vec::new(), &mut bar, &mut list);
        assert!(!bar.has_bar(), "an empty list is no pet");
        assert!(!bar.spells.bar[0].is_empty(), "the words stay");

        pet_spells(
            PetSpells::default(),
            None,
            &Default::default(),
            &mut bar,
            &mut list,
        );
        assert!(list.0.is_empty());
    }

    /// The setter's change test reads its own cached guid, which `SMSG_PET_GUIDS` never writes (`0x5d6903`, `0x5d6550`).
    #[test]
    fn the_setters_change_test_ignores_the_guid_list() {
        let mut bar = PetBar::default();
        let mut list = super::super::PetList::default();
        assert!(pet_spells(
            a_bar(0x2A),
            None,
            &Default::default(),
            &mut bar,
            &mut list
        ));
        pet_guids(vec![0x99], &mut bar, &mut list);
        assert!(
            pet_spells(a_bar(0x99), None, &Default::default(), &mut bar, &mut list),
            "the cache still holds the old pet"
        );
        pet_guids(Vec::new(), &mut bar, &mut list);
        assert!(
            !pet_spells(a_bar(0x99), None, &Default::default(), &mut bar, &mut list),
            "an emptied list leaves the cache"
        );
        assert!(pet_spells(
            PetSpells::default(),
            None,
            &Default::default(),
            &mut bar,
            &mut list
        ));
        assert_eq!(bar.cached, 0);
    }

    #[test]
    fn the_feedback_map_is_the_switch_at_0x5d4dc8() {
        let mut keys: Vec<&str> = [0u8, 1, 2, 3, 4, 5, 200]
            .into_iter()
            .filter_map(|reason| pet_feedback_key(reason, false))
            .collect();
        // A helpful spell's refusal reads as no valid targets; reason 3 ignores the spell.
        keys.extend(pet_feedback_key(2, true));
        keys.extend(pet_feedback_key(3, true));
        assert_eq!(
            keys,
            [
                "ERR_PET_SPELL_DEAD",
                "ERR_NO_ATTACK_TARGET",
                "ERR_INVALID_ATTACK_TARGET",
                "ERR_PET_SPELL_NOPATH",
                "ERR_GENERIC_NO_VALID_TARGETS",
                "ERR_INVALID_ATTACK_TARGET",
            ]
        );
    }

    /// `SMSG_PET_MODE` signals `PET_BAR_UPDATE` on every packet for the bar's pet (`0x5d3689`).
    #[test]
    fn a_repeated_pet_mode_still_signals_the_bar() {
        let mut bar = PetBar::default();
        bar.spells.pet_guid = 0xF14;
        let mode = |pet_guid| PetMode {
            pet_guid,
            state: 0x0100,
        };
        assert!(pet_mode(mode(0xF14), 0xF14, &mut bar));
        assert!(
            pet_mode(mode(0xF14), 0xF14, &mut bar),
            "the same state signals again"
        );
        assert!(
            !pet_mode(mode(0xABC), 0xF14, &mut bar),
            "another pet's mode is not ours"
        );
    }

    /// The mode handler compares the packet's guid with the list's head, 0 for an empty list, so a zero-guid mode with no pet still writes the word and signals (`0x5d366e`, `0x5d3683`, `0x5d3689`).
    #[test]
    fn a_zero_guid_mode_with_no_pet_writes_and_signals() {
        let mut bar = PetBar::default();
        let mode = |pet_guid| PetMode {
            pet_guid,
            state: 0x0201,
        };
        assert!(
            !pet_mode(mode(0xF14), 0, &mut bar),
            "no head, no pet's mode"
        );
        assert_eq!(bar.spells.state, 0);
        assert!(pet_mode(mode(0), 0, &mut bar));
        assert_eq!(bar.spells.state, 0x0201);
    }

    /// The zero-guid packet empties the words, the book and the cooldowns, and the setter's change test alone drops the attacking global (`0x5d6ba0`, `0x5d6be1`, `0x5d6a42`); a repeated teardown keeps a global it did not change.
    #[test]
    fn a_teardown_drops_the_attack_only_on_a_change() {
        let mut bar = PetBar::default();
        let mut list = super::super::PetList::default();
        let mut possess = super::super::possess::PossessSpell::default();
        let mut ui = crate::ui_host::script::live::UiEvents::default();
        let changed = pet_spells(a_bar(0x2A), None, &Default::default(), &mut bar, &mut list);
        set_pet_tail(changed, &mut bar, &mut possess, None, false, &mut ui);
        bar.attacking = true;
        let changed = pet_spells(
            PetSpells::default(),
            None,
            &Default::default(),
            &mut bar,
            &mut list,
        );
        set_pet_tail(changed, &mut bar, &mut possess, None, false, &mut ui);
        assert!(!bar.attacking);
        assert_eq!(bar.spells, PetSpells::default());
        assert!(list.0.is_empty());
        bar.attacking = true;
        let changed = pet_spells(
            PetSpells::default(),
            None,
            &Default::default(),
            &mut bar,
            &mut list,
        );
        assert!(!changed);
        set_pet_tail(changed, &mut bar, &mut possess, None, false, &mut ui);
        assert!(bar.attacking, "no change, no drop");
    }

    /// The setter's dead arm on a new guid (`0x5d6b55`): a head fires `RAISED_AS_GHOUL` after the temporary bar (`0x5d6b80`), no head refreshes the active player, `PLAYER_DEAD` with a cursor clear (`0x5d6b6f`); the empty arm zeroes the pet's combo points first (`0x5d6ab0`); alive, neither fires.
    #[test]
    fn a_new_pet_while_dead_raises_the_ghoul() {
        let mut bar = PetBar::default();
        let mut list = super::super::PetList::default();
        let mut possess = super::super::possess::PossessSpell::default();
        let mut ui = crate::ui_host::script::live::UiEvents::default();
        let changed = pet_spells(a_bar(0x2A), None, &Default::default(), &mut bar, &mut list);
        set_pet_tail(changed, &mut bar, &mut possess, None, true, &mut ui);
        // The pet's talent tabs follow its family between the combat tests and `UNIT_PET` (`0x5d6aa0`).
        assert_eq!(
            ui.names(),
            ["<world>", "UNIT_PET", "<world>", "RAISED_AS_GHOUL"]
        );
        let mut ui = crate::ui_host::script::live::UiEvents::default();
        let changed = pet_spells(
            PetSpells::default(),
            None,
            &Default::default(),
            &mut bar,
            &mut list,
        );
        set_pet_tail(changed, &mut bar, &mut possess, None, true, &mut ui);
        // The combo zero, then the talent tabs' reset (`0x5d6ab6`).
        assert_eq!(
            ui.names(),
            [
                "<world>",
                "<world>",
                "UNIT_PET",
                "<world>",
                "PLAYER_DEAD",
                "<clear cursor>"
            ]
        );
        let mut ui = crate::ui_host::script::live::UiEvents::default();
        let changed = pet_spells(a_bar(0x2B), None, &Default::default(), &mut bar, &mut list);
        set_pet_tail(changed, &mut bar, &mut possess, None, false, &mut ui);
        assert_eq!(ui.names(), ["<world>", "UNIT_PET", "<world>"]);
    }

    /// `0x806c30`: the refund, the pet's line (`0x806d60`), the pet's cast end (`0x80584a`), then the finish's release of the record after their listeners (`0x805854` -> `0x8055a2`).
    #[test]
    fn a_pets_failure_ends_its_cast_after_the_line_and_releases_its_record_last() {
        use bevy::ecs::system::RunSystemOnce;
        const PET: u64 = 0xF140_0000_0000_0042;
        const GROWL: u32 = 2649;
        let mut world = World::new();
        world.init_resource::<PetBar>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<GuidIndex>();
        world.init_resource::<crate::units::creature_anim::PlaySeq>();
        world.init_resource::<Messages<crate::units::creature_anim::CastEvent>>();
        world.init_resource::<Messages<crate::units::creature_anim::MissileRelease>>();
        world.spawn((
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_SUMMON, PET as u32),
                (
                    benilla_protocol::field::FIELD_UNIT_SUMMON + 1,
                    (PET >> 32) as u32,
                ),
            ])),
            benilla_session::net::SelfPlayer,
        ));
        let pet = world.spawn_empty().id();
        world.resource_mut::<GuidIndex>().0.insert(PET, pet);
        let mut pending = crate::spell::PendingCast::default();
        pending.file(crate::spell::PendingRecord {
            pet: true,
            ..crate::spell::PendingRecord::player(GROWL, 3, PET)
        });
        world.insert_resource(pending);
        let failed = SessionEvent::PetCastFailed {
            cast_count: 3,
            spell_id: GROWL,
            reason: 0x5F,
            arg: None,
            arg2: None,
            wire_reason: 0x5F,
        };
        world.run_system_once_with(on_cast_failed, failed).unwrap();
        assert_eq!(
            world
                .resource::<crate::ui_host::script::live::UiEvents>()
                .names(),
            ["PET_BAR_UPDATE_COOLDOWN", "<cast edge>", "<world>"],
            "the refund, the line, then the display's tail after the line's listeners"
        );
        // The tail: the pet's end edge, then the release, the record standing until then.
        world
            .resource_mut::<crate::ui_host::script::live::UiEvents>()
            .set_aside();
        pet_cast_end(&mut world, GROWL, 3, 0x5F, 0x5F);
        let edges = world
            .resource::<crate::ui_host::script::live::UiEvents>()
            .cast_edges();
        assert!(
            matches!(
                edges.as_slice(),
                [crate::windows::cast::CastBarEdge::Failed {
                    caster: PET,
                    cast_count: 3,
                    ..
                }]
            ),
            "{edges:?}"
        );
        assert!(
            world
                .resource::<crate::spell::PendingCast>()
                .find(GROWL, 3)
                .is_some(),
            "the record stands while the line's and the end's listeners run"
        );
        crate::ui_host::script::live::fire_handler_events(&mut world);
        assert!(world
            .resource::<crate::spell::PendingCast>()
            .find(GROWL, 3)
            .is_none());
    }

    /// The display's tail ends the pending record's own caster (`0x80581f`-`0x805833`), not whatever the player's pet fields name now.
    #[test]
    fn a_pets_failure_ends_the_records_caster() {
        const PET: u64 = 0xF140_0000_0000_0042;
        const CHARMED: u64 = 0xF130_0000_0000_0077;
        const GROWL: u32 = 2649;
        let mut world = World::new();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<GuidIndex>();
        world.init_resource::<crate::units::creature_anim::PlaySeq>();
        world.init_resource::<Messages<crate::units::creature_anim::CastEvent>>();
        world.init_resource::<Messages<crate::units::creature_anim::MissileRelease>>();
        world.spawn((
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_SUMMON, PET as u32),
                (
                    benilla_protocol::field::FIELD_UNIT_SUMMON + 1,
                    (PET >> 32) as u32,
                ),
            ])),
            benilla_session::net::SelfPlayer,
        ));
        for guid in [PET, CHARMED] {
            let e = world.spawn_empty().id();
            world.resource_mut::<GuidIndex>().0.insert(guid, e);
        }
        let mut pending = crate::spell::PendingCast::default();
        pending.file(crate::spell::PendingRecord {
            pet: true,
            ..crate::spell::PendingRecord::player(GROWL, 3, CHARMED)
        });
        world.insert_resource(pending);
        pet_cast_end(&mut world, GROWL, 3, 0x5F, 0x5F);
        let edges = world
            .resource::<crate::ui_host::script::live::UiEvents>()
            .cast_edges();
        assert!(
            matches!(
                edges.as_slice(),
                [crate::windows::cast::CastBarEdge::Failed {
                    caster: CHARMED,
                    ..
                }]
            ),
            "{edges:?}"
        );
    }

    #[test]
    fn every_feedback_arm_is_a_catalog_row() {
        for (reason, helpful) in [(1u8, false), (2, false), (2, true), (3, false), (4, false)] {
            let key = pet_feedback_key(reason, helpful).expect("an arm");
            let row = benilla_ui::messages::by_key(key)
                .unwrap_or_else(|| panic!("{key} is not a message-catalog row"));
            assert_eq!(
                row.kind,
                benilla_ui::messages::MsgKind::Error,
                "{key} is the red line"
            );
        }
    }

    /// The pet's running cast of this spell and count ends through the cast edge; any other drops
    /// only a numbered flag-1 missile's held model of its count (`0x7fed81`, `0x7feeb0`).
    #[test]
    fn the_pet_s_cast_failure_ends_its_running_cast_alone() {
        use crate::units::creature_anim::{CastEvent, CastEventKind, Casting};
        use bevy::ecs::system::RunSystemOnce;
        let mut app = App::new();
        app.add_message::<CastEvent>()
            .init_resource::<crate::units::creature_anim::PlaySeq>();
        let pet = app
            .world_mut()
            .spawn(Casting {
                spell_id: 7,
                cast_count: 3,
                until: None,
                listed: true,
                hidden: false,
            })
            .id();
        app.insert_resource(GuidIndex([(0x2A, pet)].into_iter().collect()));
        app.world_mut().spawn((
            benilla_session::net::SelfPlayer,
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_SUMMON,
                0x2A,
            )])),
        ));
        let end = |app: &mut App, spell_id: u32, cast_count: u8, wire_reason: u8| {
            app.world_mut()
                .run_system_once(move |mut ends: PetCastEnd| {
                    ends.end(spell_id, cast_count, wire_reason);
                })
                .expect("run_system_once");
            let casts: Vec<(u32, u8, u8, bool)> = app
                .world_mut()
                .resource_mut::<Messages<CastEvent>>()
                .drain()
                .map(|e| {
                    let CastEventKind::Fail {
                        interrupt: false,
                        wire_reason,
                        ends_cast,
                    } = e.kind
                    else {
                        panic!("{:?}", e.kind);
                    };
                    (e.spell_id, e.cast_count, wire_reason, ends_cast)
                })
                .collect();
            casts
        };
        // Another count or spell is not the running cast (`0x7fed91`, `0x7fed9c`).
        for (spell, count, reason) in [(7, 4, 0x0c), (7, 0, 0x0c), (7, 4, 187), (8, 3, 0x0c)] {
            assert_eq!(
                end(&mut app, spell, count, reason),
                [(spell, count, reason, false)]
            );
        }
        assert!(app.world().get::<Casting>(pet).is_some());
        assert_eq!(end(&mut app, 7, 3, 0x0c), [(7, 3, 0x0c, true)]);
        assert!(
            app.world().get::<Casting>(pet).is_none(),
            "the running cast ends"
        );
    }

    /// `0x805854` -> `0x8054f0`: `SMSG_PET_CAST_FAILED` releases the pending record and signals
    /// `ACTIONBAR_UPDATE_STATE` + `CURRENT_SPELL_CAST_CHANGED` (`0x8055b5`) when `cast_count != 0`
    /// and the record's caster is still our controlled unit (`0x7fe8d0`).
    #[test]
    fn a_pets_failure_signals_selection_for_our_controlled_unit() {
        const PET: u64 = 0xF140_0000_0000_0042;
        const STALE: u64 = 0xF130_0000_0000_0077;
        const GROWL: u32 = 2649;

        let run = |caster: u64, cast_count: u8| {
            let mut world = World::new();
            world.init_resource::<crate::ui_host::script::live::UiEvents>();
            world.init_resource::<GuidIndex>();
            world.init_resource::<crate::units::creature_anim::PlaySeq>();
            world.init_resource::<Messages<crate::units::creature_anim::CastEvent>>();
            world.init_resource::<Messages<crate::units::creature_anim::MissileRelease>>();
            world.spawn((
                benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_UNIT_CHARM, PET as u32),
                    (
                        benilla_protocol::field::FIELD_UNIT_CHARM + 1,
                        (PET >> 32) as u32,
                    ),
                ])),
                benilla_session::net::SelfPlayer,
            ));
            for guid in [PET, STALE] {
                let e = world.spawn_empty().id();
                world.resource_mut::<GuidIndex>().0.insert(guid, e);
            }
            let mut pending = crate::spell::PendingCast::default();
            pending.file(crate::spell::PendingRecord {
                pet: true,
                ..crate::spell::PendingRecord::player(GROWL, cast_count, caster)
            });
            world.insert_resource(pending);
            pet_cast_end(&mut world, GROWL, cast_count, 0x5F, 0x5F);
            crate::ui_host::script::live::UiEvents::run_steps(&mut world);
            let released = world
                .resource::<crate::spell::PendingCast>()
                .find(GROWL, cast_count)
                .is_none();
            let names = world
                .resource::<crate::ui_host::script::live::UiEvents>()
                .names();
            (released, names)
        };

        let (released, names) = run(PET, 3);
        assert!(released);
        assert!(
            names.contains(&"ACTIONBAR_UPDATE_STATE")
                && names.contains(&"CURRENT_SPELL_CAST_CHANGED"),
            "active controlled pet must signal selection: {names:?}"
        );

        let (released, names) = run(PET, 0);
        assert!(released);
        assert!(
            !names.contains(&"ACTIONBAR_UPDATE_STATE")
                && !names.contains(&"CURRENT_SPELL_CAST_CHANGED"),
            "cast_count == 0 must not signal selection: {names:?}"
        );

        let (released, names) = run(STALE, 3);
        assert!(released);
        assert!(
            !names.contains(&"ACTIONBAR_UPDATE_STATE")
                && !names.contains(&"CURRENT_SPELL_CAST_CHANGED"),
            "stale non-controlled caster must not signal selection: {names:?}"
        );
    }
}
