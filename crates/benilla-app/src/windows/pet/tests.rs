//! The pet system's tests, in one module because they share their fixtures.

use benilla_protocol::messages::{
    PetActionEntry, PetSpells, PET_ACT_COMMAND, PET_ACT_DISABLED, PET_ACT_ENABLED, PET_ACT_PASSIVE,
    PET_ACT_REACTION, PET_COMMAND_ATTACK, PET_COMMAND_DISMISS, PET_COMMAND_FOLLOW,
    PET_COMMAND_STAY, PET_REACT_AGGRESSIVE, PET_REACT_DEFENSIVE, PET_REACT_PASSIVE,
    PET_STATE_VEHICLE,
};
use benilla_ui::script::PetActionView;

use crate::target::UNIT_FLAG_POSSESSED;
use benilla_session::net::{ClientCommand, NetCommands, ObjectStore};

use super::bar::*;
use super::drain::*;
use super::unit::*;
use super::*;

fn packed(action: u32, kind: u8) -> PetActionEntry {
    PetActionEntry::from(action | (u32::from(kind) << 24))
}

/// [`slot_view`] for a slot not showing active.
fn view(
    entry: PetActionEntry,
    bar: &PetSpells,
    spell: Option<&benilla_formats::SpellDisplay>,
    cooldown: Option<(i64, u32, bool)>,
    pet_attacking: bool,
) -> PetActionView {
    slot_view(entry, bar, spell, cooldown, pet_attacking, false)
}

fn spell(name: &str, rank: Option<&str>) -> benilla_formats::SpellDisplay {
    benilla_formats::SpellDisplay {
        name: name.to_string(),
        rank: rank.map(str::to_string),
        icon: Some("Interface\\Icons\\Ability_Druid_Rake".into()),
        ..Default::default()
    }
}

/// The state dword as the server packs it: react in byte 0, command in byte 1.
fn state(command: u32, react: u32) -> PetSpells {
    PetSpells {
        pet_guid: 0x2A,
        state: react | (command << 8),
        ..Default::default()
    }
}

#[test]
fn command_tokens_light_on_the_current_command() {
    let bar = state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE);

    let follow = view(
        packed(PET_COMMAND_FOLLOW, PET_ACT_COMMAND),
        &bar,
        None,
        None,
        false,
    );
    assert_eq!(follow.name.as_deref(), Some("PET_ACTION_FOLLOW"));
    assert_eq!(follow.texture.as_deref(), Some("PET_FOLLOW_TEXTURE"));
    assert!(follow.is_token && follow.active);
    assert!(!follow.attack_active, "Follow is not the attack fork");

    let stay = view(
        packed(PET_COMMAND_STAY, PET_ACT_COMMAND),
        &bar,
        None,
        None,
        false,
    );
    assert!(!stay.active, "only the CURRENT command is lit");
}

#[test]
fn the_attack_latch_lights_attack_whatever_the_command_state_says() {
    let following = state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE);
    let attack = packed(PET_COMMAND_ATTACK, PET_ACT_COMMAND);

    let idle = view(attack, &following, None, None, false);
    assert!(!idle.active && !idle.attack_active);

    let on = view(attack, &following, None, None, true);
    assert!(on.active, "the latch lights it even on a FOLLOW command");
    assert!(on.attack_active, "and the next press calls the pet off");

    let follow = view(
        packed(PET_COMMAND_FOLLOW, PET_ACT_COMMAND),
        &following,
        None,
        None,
        true,
    );
    assert!(!follow.attack_active);
    assert!(follow.active, "…but Follow is still the standing command");
}

#[test]
fn reaction_tokens_use_the_mode_keys_and_light_on_the_current_react() {
    let bar = state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE);
    let def = view(
        packed(PET_REACT_DEFENSIVE, PET_ACT_REACTION),
        &bar,
        None,
        None,
        false,
    );
    assert_eq!(def.name.as_deref(), Some("PET_MODE_DEFENSIVE"));
    assert_eq!(def.texture.as_deref(), Some("PET_DEFENSIVE_TEXTURE"));
    assert!(def.is_token && def.active);
    assert!(
        !view(
            packed(PET_REACT_AGGRESSIVE, PET_ACT_REACTION),
            &bar,
            None,
            None,
            false
        )
        .active
    );
}

#[test]
fn a_vehicle_bar_reads_passive_and_lights_no_command() {
    let mut bar = state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE);
    bar.state |= PET_STATE_VEHICLE;

    let passive = view(
        packed(PET_REACT_PASSIVE, PET_ACT_REACTION),
        &bar,
        None,
        None,
        false,
    );
    assert!(passive.active, "a bar that cannot be ordered reads Passive");
    assert!(
        !view(
            packed(PET_REACT_DEFENSIVE, PET_ACT_REACTION),
            &bar,
            None,
            None,
            false
        )
        .active
    );

    assert!(
        !view(
            packed(PET_COMMAND_FOLLOW, PET_ACT_COMMAND),
            &bar,
            None,
            None,
            false
        )
        .active,
        "the command it IS on goes dark too"
    );
}

#[test]
fn spell_slots_read_their_autocast_off_bits_31_and_30() {
    let bar = state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE);
    let claw = spell("Claw", Some("Rank 3"));

    let on = view(
        packed(3010, PET_ACT_ENABLED),
        &bar,
        Some(&claw),
        None,
        false,
    );
    assert_eq!(on.name.as_deref(), Some("Claw"));
    assert_eq!(on.subtext.as_deref(), Some("Rank 3"));
    assert_eq!(on.spell_id, Some(3010));
    assert!(!on.is_token);
    assert!(on.autocast_allowed && on.autocast_enabled);
    assert!(!on.active, "a SPELL slot never reports isActive");

    let off = view(
        packed(3010, PET_ACT_DISABLED),
        &bar,
        Some(&claw),
        None,
        false,
    );
    assert!(off.autocast_allowed && !off.autocast_enabled);

    let passive = view(
        packed(3010, PET_ACT_PASSIVE),
        &bar,
        Some(&claw),
        None,
        false,
    );
    assert!(!passive.autocast_allowed && !passive.autocast_enabled);
}

/// The client's zero word, and vmangos's `(0, ACT_DISABLED)` filler, which misses the catalog.
#[test]
fn both_kinds_of_empty_slot_draw_nothing() {
    let bar = state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE);

    let zero = PetActionEntry::default();
    assert!(zero.is_empty());
    assert_eq!(
        view(zero, &bar, None, None, false),
        PetActionView::default()
    );

    let filler = packed(0, PET_ACT_DISABLED);
    assert!(!filler.is_empty(), "the WORD is not zero");
    assert_eq!(
        view(filler, &bar, None, None, false),
        PetActionView {
            // The word stays: it is the drag's relocation candidate.
            packed: filler.packed,
            ..Default::default()
        },
        "…but spell id 0 resolves to nothing, so the button is still empty"
    );
}

#[test]
fn an_unresolvable_spell_draws_nothing() {
    let bar = state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE);
    let entry = packed(999, PET_ACT_ENABLED);
    let v = view(entry, &bar, None, None, false);
    assert_eq!(
        v,
        PetActionView {
            packed: entry.packed,
            ..Default::default()
        }
    );
    assert!(!v.autocast_allowed && !v.autocast_enabled);
}

/// A type the switch has no arm for draws empty; the reference falls through and under-pushes
/// there (`0x5d4ec0`).
#[test]
fn an_unknown_type_byte_is_inert() {
    let bar = state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE);
    let claw = spell("Claw", None);
    let entry = packed(3010, 0x33);
    assert_eq!(
        view(entry, &bar, Some(&claw), None, false),
        PetActionView {
            packed: entry.packed,
            ..Default::default()
        }
    );
}

#[test]
fn slot_lookup_is_one_based_and_bounded() {
    let mut bar = PetBar {
        spells: state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE),
        ..Default::default()
    };
    bar.spells.bar[0] = packed(PET_COMMAND_ATTACK, PET_ACT_COMMAND);
    bar.spells.bar[9] = packed(PET_REACT_PASSIVE, PET_ACT_REACTION);

    assert_eq!(slot_entry(&bar, 1).unwrap().action(), PET_COMMAND_ATTACK);
    assert_eq!(slot_entry(&bar, 10).unwrap().action(), PET_REACT_PASSIVE);
    assert!(slot_entry(&bar, 0).is_none());
    assert!(slot_entry(&bar, 11).is_none());
    assert!(slot_entry_mut(&mut bar, 0).is_none());
    assert!(slot_entry_mut(&mut bar, 11).is_none());
}

#[test]
fn a_press_latches_the_state_the_server_never_echoes() {
    let mut bar = PetBar {
        spells: state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE),
        ..Default::default()
    };
    bar.spells.state |= PET_STATE_VEHICLE;

    latch_press(&mut bar, packed(PET_COMMAND_STAY, PET_ACT_COMMAND));
    assert_eq!(bar.spells.command_state() & 0xFF, PET_COMMAND_STAY);
    assert_eq!(bar.spells.react_state(), PET_REACT_DEFENSIVE, "untouched");
    assert!(
        bar.spells.vehicle(),
        "the vehicle bit is the SERVER's — a command press must preserve it"
    );

    latch_press(&mut bar, packed(PET_REACT_AGGRESSIVE, PET_ACT_REACTION));
    assert_eq!(bar.spells.react_state(), PET_REACT_AGGRESSIVE);
    assert_eq!(bar.spells.command_state() & 0xFF, PET_COMMAND_STAY);
    assert!(bar.spells.vehicle());

    latch_press(&mut bar, packed(3010, PET_ACT_DISABLED));
    assert_eq!(bar.spells.command_state() & 0xFF, PET_COMMAND_STAY);
    assert_eq!(bar.spells.react_state(), PET_REACT_AGGRESSIVE);

    latch_press(&mut bar, packed(PET_COMMAND_DISMISS, PET_ACT_COMMAND));
    assert_eq!(
        bar.spells.command_state() & 0xFF,
        PET_COMMAND_STAY,
        "Dismiss ends the pet; it never becomes its standing command"
    );
}

/// `OnClick`'s `SetChecked(0)` unlights every press; the latch relights it by signalling unconditionally.
#[test]
fn every_press_the_reference_signals_forces_a_repaint() {
    let mut bar = PetBar {
        spells: state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE),
        ..Default::default()
    };
    let signals = |b: &PetBar| b.bar_signals;

    // The mode the pet is already in: the state does not move, the signal still fires.
    let before = signals(&bar);
    latch_press(&mut bar, packed(PET_COMMAND_FOLLOW, PET_ACT_COMMAND));
    assert_eq!(bar.spells.command_state(), PET_COMMAND_FOLLOW, "unmoved");
    assert_ne!(signals(&bar), before, "and it repaints anyway");

    let before = signals(&bar);
    latch_press(&mut bar, packed(PET_REACT_DEFENSIVE, PET_ACT_REACTION));
    assert_eq!(bar.spells.react_state(), PET_REACT_DEFENSIVE, "unmoved");
    assert_ne!(signals(&bar), before, "same for the reaction side");

    // The presses the reference leaves silent.
    let before = signals(&bar);
    latch_press(&mut bar, packed(PET_COMMAND_DISMISS, PET_ACT_COMMAND));
    latch_press(&mut bar, packed(3010, PET_ACT_ENABLED));
    assert_eq!(
        signals(&bar),
        before,
        "Dismiss and a spell reach without signalling"
    );

    // Attack's validator pass signals (`0x5d4530`).
    assert!(commit_press(
        &mut bar,
        packed(PET_COMMAND_ATTACK, PET_ACT_COMMAND),
        false
    ));
    assert_ne!(signals(&bar), before);
}

/// Any pet's Attack raises the attacking global once its validator passes (`0x5d4509`); no other press does.
#[test]
fn a_pets_attack_press_raises_the_latch() {
    let mut bar = PetBar {
        spells: state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE),
        ..Default::default()
    };
    let attack = packed(PET_COMMAND_ATTACK, PET_ACT_COMMAND);
    assert!(!bar.attacking);

    assert!(commit_press(&mut bar, attack, false));
    assert!(
        bar.attacking,
        "a hunter's pet raises it as a possessed unit does"
    );

    bar.attacking = false;
    commit_press(
        &mut bar,
        packed(PET_COMMAND_DISMISS, PET_ACT_COMMAND),
        false,
    );
    commit_press(&mut bar, packed(PET_REACT_PASSIVE, PET_ACT_REACTION), false);
    assert!(!bar.attacking, "only ATTACK raises it");
}

/// The spell arm's fork asks for the unit we possess, not the one we own.
#[test]
fn the_cast_fork_is_possession_not_ownership() {
    const FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
    const CHARMEDBY: u16 = benilla_protocol::field::FIELD_UNIT_CHARMEDBY;
    const CREATEDBY: u16 = benilla_protocol::field::FIELD_UNIT_CREATEDBY;
    let unit =
        |pairs: &[(u16, u32)]| ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs));
    let me = Some(0x77u64);

    // An ordinary hunter pet: ours, in combat, not possessed.
    let hunter_pet = unit(&[
        (CREATEDBY, 0x77),
        (CREATEDBY + 1, 0),
        (FLAGS, UNIT_FLAG_PET_IN_COMBAT),
    ]);
    assert!(!possessing(Some(&hunter_pet), me));

    // The same pet under Eyes of the Beast.
    let driven = unit(&[
        (CREATEDBY, 0x77),
        (CREATEDBY + 1, 0),
        (FLAGS, UNIT_FLAG_POSSESSED),
    ]);
    assert!(possessing(Some(&driven), me));

    // A mind-controlled mob: CHARMEDBY comes first, so it needs no CREATEDBY.
    let charmed = unit(&[(CHARMEDBY, 0x77), (CHARMEDBY + 1, 0), (FLAGS, 0x0100_0000)]);
    assert!(possessing(Some(&charmed), me));

    // Another player's possessed unit.
    let theirs = unit(&[
        (CHARMEDBY, 0x99),
        (CHARMEDBY + 1, 0),
        (FLAGS, UNIT_FLAG_POSSESSED),
    ]);
    assert!(!possessing(Some(&theirs), me));

    assert!(!possessing(None, me));
}

/// The latch lights Attack, and the next press calls the pet off; the standing command keeps its own light.
#[test]
fn a_pets_attack_button_lights() {
    let mut bar = PetBar {
        spells: state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE),
        ..Default::default()
    };
    let attack = packed(PET_COMMAND_ATTACK, PET_ACT_COMMAND);
    let follow = packed(PET_COMMAND_FOLLOW, PET_ACT_COMMAND);

    assert!(commit_press(&mut bar, attack, false));
    let lit = view(attack, &bar.spells, None, None, bar.attacking);
    assert!(lit.active && lit.attack_active);
    assert_eq!(
        bar.spells.command_state(),
        PET_COMMAND_FOLLOW,
        "an attack order leaves the standing command alone"
    );
    assert!(view(follow, &bar.spells, None, None, bar.attacking).active);

    // `PetStopAttack` lowers the latch, the only thing lighting Attack.
    bar.attacking = false;
    let called_off = view(attack, &bar.spells, None, None, bar.attacking);
    assert!(!called_off.active && !called_off.attack_active);
}

/// A refusal with the global down jumps past the send (`0x5d4524`); with it already up the press still signals and sends.
#[test]
fn a_refused_attack_sends_only_while_the_latch_is_up() {
    let mut bar = PetBar {
        spells: state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE),
        ..Default::default()
    };
    let attack = packed(PET_COMMAND_ATTACK, PET_ACT_COMMAND);
    let before = bar.bar_signals;

    assert!(!commit_press(&mut bar, attack, true), "no packet");
    assert!(!bar.attacking, "no latch");
    assert_eq!(bar.bar_signals, before, "no repaint");
    assert_eq!(bar.spells.command_state(), PET_COMMAND_FOLLOW);

    assert!(commit_press(&mut bar, attack, false));
    let before = bar.bar_signals;
    assert!(
        commit_press(&mut bar, attack, true),
        "the global is up, so it sends"
    );
    assert!(bar.attacking);
    assert_ne!(bar.bar_signals, before);
}

/// A selection move with our attacking pet out: `bar` attacking, `possessed` a moved unit we possess; the selection moves from 7 to 9 and then drops.
fn target_moves_with(possessed: bool) -> (bool, Vec<ClientCommand>) {
    use super::press_tests::{owned_pet_with, FLAGS, ME};
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut app = bevy::prelude::App::new();
    app.insert_resource(NetCommands(tx))
        .insert_resource(benilla_session::net::SelfGuid(Some(ME)))
        .insert_resource(crate::target::Selection {
            guid: Some(7),
            ..Default::default()
        })
        .insert_resource(PetBar {
            spells: PetSpells {
                pet_guid: 0xF14,
                ..Default::default()
            },
            attacking: true,
            ..Default::default()
        })
        .add_systems(bevy::prelude::Update, pet_stop_on_old_target_clear);
    let flags = if possessed { UNIT_FLAG_POSSESSED } else { 0 };
    app.world_mut().spawn((
        owned_pet_with(&[(FLAGS, flags | 0x800)]),
        benilla_session::net::ActiveMover,
    ));
    app.update();
    app.world_mut()
        .resource_mut::<crate::target::Selection>()
        .guid = Some(9);
    app.update();
    app.world_mut()
        .resource_mut::<crate::target::Selection>()
        .guid = None;
    app.update();
    (
        app.world().resource::<PetBar>().attacking,
        rx.try_iter().collect(),
    )
}

/// A hunter's pet in combat keeps fighting when the player changes or drops the target: the clear runs only with a possessed unit (`0x5242c2`).
#[test]
fn a_target_change_leaves_an_ordinary_pet_fighting() {
    let (attacking, sent) = target_moves_with(false);
    assert!(attacking, "the pet's attack stays up");
    assert!(sent.is_empty(), "no stop is sent: {sent:?}");
}

/// With a possessed unit, the first replace calls it off once (`0x5242c4`).
#[test]
fn a_target_change_calls_a_possessed_unit_off() {
    let (attacking, sent) = target_moves_with(true);
    assert!(!attacking);
    assert!(
        matches!(
            sent.as_slice(),
            [ClientCommand::PetStopAttack { pet_guid: 0xF14 }]
        ),
        "{sent:?}"
    );
}

/// The old-target clear's `PetStopAttack`.
#[test]
fn touching_your_target_calls_the_pet_off() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let commands = NetCommands(tx);
    let mut bar = PetBar {
        spells: PetSpells {
            pet_guid: 0xF14,
            ..state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE)
        },
        attacking: true,
        ..Default::default()
    };

    // Selecting from nothing is not a clear.
    assert!(!old_target_cleared(None, Some(7)));
    // Replacing a selection is, and so is dropping it.
    assert!(old_target_cleared(Some(7), Some(9)));
    assert!(old_target_cleared(Some(7), None));
    // A re-select never reaches the clear.
    assert!(!old_target_cleared(Some(7), Some(7)));

    assert!(stop_pet_attack(&mut bar, &commands));
    assert!(!bar.attacking, "the latch is down");
    assert!(
        matches!(rx.try_recv(), Ok(ClientCommand::PetStopAttack { pet_guid }) if pet_guid == 0xF14),
        "and the server is told, with the BAR's guid"
    );

    let attack = packed(PET_COMMAND_ATTACK, PET_ACT_COMMAND);
    assert!(!view(attack, &bar.spells, None, None, bar.attacking).active);

    // With the latch down it sends nothing.
    assert!(!stop_pet_attack(&mut bar, &commands));
    assert!(rx.try_recv().is_err());
}

/// The owner test falls back to SUMMONEDBY, not the possessed-unit lookup's CREATEDBY.
#[test]
fn the_attack_events_read_the_pets_combat_flag_not_the_click_latch() {
    const FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
    const CHARMEDBY: u16 = benilla_protocol::field::FIELD_UNIT_CHARMEDBY;
    const SUMMONEDBY: u16 = benilla_protocol::field::FIELD_UNIT_SUMMONEDBY;
    let unit =
        |pairs: &[(u16, u32)]| ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs));
    let me = Some(0x77u64);

    // Ours by SUMMONEDBY, fighting or not.
    let mine = |flags: u32| unit(&[(SUMMONEDBY, 0x77), (SUMMONEDBY + 1, 0), (FLAGS, flags)]);
    assert_eq!(
        pet_combat_flag(&mine(UNIT_FLAG_PET_IN_COMBAT), me),
        Some(true)
    );
    assert_eq!(pet_combat_flag(&mine(0), me), Some(false));
    // The callback tests one bit.
    assert_eq!(pet_combat_flag(&mine(0x1000), me), Some(false));

    // Another player's minion never fires.
    let theirs = unit(&[
        (SUMMONEDBY, 0x99),
        (SUMMONEDBY + 1, 0),
        (FLAGS, UNIT_FLAG_PET_IN_COMBAT),
    ]);
    assert_eq!(pet_combat_flag(&theirs, me), None);

    // CHARMEDBY wins over SUMMONEDBY, both ways.
    let charmed_by_me = unit(&[
        (CHARMEDBY, 0x77),
        (CHARMEDBY + 1, 0),
        (FLAGS, UNIT_FLAG_PET_IN_COMBAT),
    ]);
    assert_eq!(pet_combat_flag(&charmed_by_me, me), Some(true));
    let stolen = unit(&[
        (CHARMEDBY, 0x99),
        (CHARMEDBY + 1, 0),
        (SUMMONEDBY, 0x77),
        (SUMMONEDBY + 1, 0),
        (FLAGS, UNIT_FLAG_PET_IN_COMBAT),
    ]);
    assert_eq!(pet_combat_flag(&stolen, me), None);
}

#[test]
fn only_the_attack_order_is_gated() {
    assert!(is_attack_order(packed(PET_COMMAND_ATTACK, PET_ACT_COMMAND)));
    for action in [
        PET_COMMAND_STAY,
        PET_COMMAND_FOLLOW,
        PET_COMMAND_DISMISS,
        4,
        9,
    ] {
        assert!(
            !is_attack_order(packed(action, PET_ACT_COMMAND)),
            "command {action} sends unconditionally"
        );
    }
    // Aggressive shares Attack's action 2; the type decides.
    assert!(!is_attack_order(packed(
        PET_REACT_AGGRESSIVE,
        PET_ACT_REACTION
    )));
}

/// A pet with one aura in slot 0, `cancelable` or not: the active-slot test reads the cancelable
/// bit.
fn pet_running(spell_id: u32, cancelable: bool) -> crate::units::unit_auras::UnitAuras {
    let flags = if cancelable {
        benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE | 1
    } else {
        1
    };
    crate::units::unit_auras::UnitAuras::of(1, &[(0, spell_id, flags)])
}

/// A spell with an active icon, which the predicate requires.
fn toggle_spell() -> benilla_formats::SpellDisplay {
    benilla_formats::SpellDisplay {
        active_icon_id: 122,
        active_icon: Some("Interface\\Icons\\Ability_Druid_Cower".into()),
        ..spell("Cower", Some("Rank 1"))
    }
}

#[test]
fn a_pet_spell_shows_active_only_while_it_is_a_live_cancelable_aura_on_the_pet() {
    use crate::windows::action::toggle::{is_active_spell, ActiveUnit};
    let slot = packed(2645, benilla_protocol::messages::PET_TYPE_SPELL);
    let running = pet_running(2645, true);
    let d = toggle_spell();
    let catalog = benilla_formats::SpellCatalog::from_displays([].into());
    let summons = benilla_formats::SummonPropertiesCatalog::default();
    // The active test on the pet unit (`0x5d42fa`); no pet object answers false (`0x802cbf`).
    let press = |slot, auras: Option<&crate::units::unit_auras::UnitAuras>, d: &_| {
        active_aura_press(slot, Some(d), |id, d| {
            auras.is_some_and(|auras| {
                let unit = ActiveUnit {
                    auras: Some(auras),
                    ..Default::default()
                };
                is_active_spell(id, d, unit, &catalog, &summons)
            })
        })
    };

    assert_eq!(press(slot, Some(&running), &d), Some(2645));

    // No ActiveIconID: never active, so a press re-casts.
    let plain = spell("Growl", None);
    assert_eq!(press(slot, Some(&running), &plain), None);
    // Live but not cancelable.
    let uncancelable = pet_running(2645, false);
    assert_eq!(press(slot, Some(&uncancelable), &d), None);
    // A different spell's aura, and no pet descriptor at all.
    assert_eq!(press(slot, Some(&pet_running(768, true)), &d), None);
    assert_eq!(press(slot, None, &d), None);
    // A command slot with the same action: the type decides.
    assert_eq!(
        press(packed(2645, PET_ACT_COMMAND), Some(&running), &d),
        None
    );
}

#[test]
fn an_active_pet_spell_draws_its_active_icon() {
    let slot = packed(2645, benilla_protocol::messages::PET_TYPE_SPELL);
    let bar = state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE);
    let d = toggle_spell();

    let idle = slot_view(slot, &bar, Some(&d), None, false, false);
    assert_eq!(idle.texture, d.icon);
    let active = slot_view(slot, &bar, Some(&d), None, false, true);
    assert_eq!(active.texture, d.active_icon);
    assert_eq!(
        active.name, idle.name,
        "only the icon swaps — the name, rank and autocast flags are untouched"
    );
    assert!(
        !active.active,
        "and it is still not `isActive`: a spell slot pushes nil there on every path"
    );
}

/// The reference pushes nil when the chosen icon is not in `SpellIcon.dbc`.
#[test]
fn an_unresolvable_active_icon_hides_rather_than_falling_back() {
    let slot = packed(2645, benilla_protocol::messages::PET_TYPE_SPELL);
    let bar = state(PET_COMMAND_FOLLOW, PET_REACT_DEFENSIVE);
    let d = benilla_formats::SpellDisplay {
        active_icon_id: 9999,
        active_icon: None,
        ..spell("Cower", None)
    };
    assert!(slot_view(slot, &bar, Some(&d), None, false, true)
        .texture
        .is_none());
}

#[test]
fn the_menu_fork_reads_abandon_and_rename_off_the_right_bits() {
    // A freshly tamed hunter pet carries both pet-flag bits (`UNIT_FIELD_BYTES_2` byte 2).
    assert_eq!(menu_predicates(0x3), (true, true));
    // After its first rename the server clears the rename bit.
    assert_eq!(menu_predicates(0x2), (true, false));
    // A warlock's demon carries neither.
    assert_eq!(menu_predicates(0), (false, false));
    assert_eq!(menu_predicates(0x1), (false, true));
    // The byte's other bits name neither.
    assert_eq!(menu_predicates(0x4 | 0x8), (false, false));
}

/// `PetDismiss` stages `0x07000003` for the bar's dispatcher.
#[test]
fn the_dismiss_word_is_the_carved_literal() {
    assert_eq!(
        PET_COMMAND_DISMISS | (u32::from(PET_ACT_COMMAND) << 24),
        0x0700_0003,
    );
    let entry = PetActionEntry::from(0x0700_0003u32);
    assert_eq!(entry.kind(), PET_ACT_COMMAND);
    assert_eq!(entry.action(), PET_COMMAND_DISMISS);
    assert!(!entry.is_spell(), "dismiss is a command, never a cast");
}

/// The autocast toggle then syncs the spellbook, copying the toggled word into the pet spellbook.
#[test]
fn a_bar_autocast_toggle_reaches_the_pet_spellbook() {
    const CLAW: u32 = 16827;
    const GROWL: u32 = 2649;
    let mut bar = PetBar {
        spells: PetSpells {
            pet_guid: 0x2A,
            ..Default::default()
        },
        ..Default::default()
    };
    bar.spells.bar[3] = packed(CLAW, PET_ACT_ENABLED); // autocast allowed + on
    bar.spells.spells = vec![
        packed(GROWL, PET_ACT_ENABLED),
        packed(CLAW, PET_ACT_ENABLED),
    ];

    let flipped = toggle_slot_autocast(&mut bar, 4).expect("an autocastable slot toggles");
    assert!(!flipped.autocast_on());
    assert!(!bar.spells.bar[3].autocast_on(), "the bar slot flipped");
    assert!(
        !bar.spells.spells[1].autocast_on(),
        "…and the book's CLAW entry got the slot's whole word"
    );
    assert_eq!(bar.spells.spells[1].packed, flipped.packed);
    assert!(
        bar.spells.spells[0].autocast_on(),
        "a different spell's book entry is untouched"
    );

    toggle_slot_autocast(&mut bar, 4);
    assert!(bar.spells.spells[1].autocast_on());

    // A word without bit 31 aborts before any write, book included.
    bar.spells.bar[5] = packed(3025, PET_ACT_PASSIVE);
    bar.spells.spells.push(packed(3025, PET_ACT_PASSIVE));
    assert!(toggle_slot_autocast(&mut bar, 6).is_none());
    assert_eq!(bar.spells.spells[2], packed(3025, PET_ACT_PASSIVE));
}

#[test]
fn the_session_end_tears_the_pet_bar_down() {
    let mut app = bevy::prelude::App::new();
    app.add_plugins(UiPetPlugin);
    {
        let mut bar = app.world_mut().resource_mut::<PetBar>();
        bar.spells.pet_guid = 0x2A;
        bar.spells.bar[3] = packed(16827, PET_ACT_ENABLED);
    }

    crate::net::handlers::dispatch(
        app.world_mut(),
        vec![benilla_protocol::SessionEvent::Disconnected {
            reason: "socket".into(),
            end: benilla_protocol::SessionEnd::Lost,
        }],
    );

    let bar = app.world().resource::<PetBar>();
    assert_eq!(
        bar.spells.pet_guid, 0,
        "no pet bar carried into the next session"
    );
    assert!(bar.spells.bar[3].is_empty());
}

/// `UnitIsConnected` answers 1 for any unit the object manager holds, so the `"pet"` unit read at
/// the call is connected, and the stock pet frame's `UnitFrameManaBar_Update` takes its live
/// leg: the pet's own power in its type's colour, not the disconnected leg's maximum in grey
/// (UnitFrame.lua:214-216).
#[test]
fn a_held_pet_reads_connected_and_its_stock_power_bar_shows_its_power() {
    use bevy::prelude::*;
    benilla_formats::wow_data_or_skip!();
    const PET: u64 = 0xF140_0000_0000_002A;
    // `UNIT_FIELD_` HEALTH, MAXHEALTH, LEVEL, BYTES_0 (power type in byte 3), and focus, the power
    // type a hunter's pet runs on, at POWER1 + 2 and MAXPOWER1 + 2.
    const FOCUS: u32 = 2;
    let fields = [
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 72),
        (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
        (benilla_protocol::field::FIELD_UNIT_LEVEL, 60),
        (benilla_protocol::field::FIELD_UNIT_BYTES_0, FOCUS << 24),
        (benilla_protocol::field::FIELD_UNIT_POWER1 + 2, 45),
        (benilla_protocol::field::FIELD_UNIT_MAXPOWER1 + 2, 80),
    ];

    let mut script = benilla_ui::script::UiScript::new().unwrap();
    script.set_screen_size(1024.0, 768.0);
    crate::ui_host::script::test_ui::load_stock_ui(&mut script);

    let mut app = App::new();
    app.add_message::<benilla_session::net::FieldChanged>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .init_resource::<crate::units::names::NameCache>();
    summoning(&mut app, PET);
    let (tx, rx) = crossbeam_channel::unbounded();
    // Kept alive for the run: a dropped receiver would fail the name query.
    std::mem::forget(rx);
    app.insert_resource(NetCommands(tx));
    let pet = app
        .world_mut()
        .spawn((
            benilla_session::net::Guid(PET),
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&fields)),
        ))
        .id();
    app.world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .insert(PET, pet);
    app.insert_non_send_resource(script);

    app.update();
    // The setter's `UNIT_PET` (`0x5d6aca`), which shows the frame, the verbs reading the pet at the call.
    let (connected, shown, value, max, r, g, b) =
        crate::ui_host::script::live::with_live_world(app.world_mut(), |script| {
            script.fire_event(
                "UNIT_PET",
                vec![benilla_ui::script::ScriptValue::Str("player".into())],
            );
            script.resolve();
            script
                .eval::<(Option<f64>, Option<f64>, f64, f64, f64, f64, f64)>(
                    "local _, max = PetFrameManaBar:GetMinMaxValues() \
                     local r, g, b = PetFrameManaBar:GetStatusBarColor() \
                     return UnitIsConnected('pet'), PetFrame:IsShown(), PetFrameManaBar:GetValue(), \
                            max, r, g, b",
                )
                .unwrap()
        })
        .expect("a VM");
    let script = app
        .world()
        .non_send_resource::<benilla_ui::script::UiScript>();
    assert_eq!(connected, Some(1.0), "a held pet is connected");
    assert_eq!(shown, Some(1.0), "UNIT_PET showed the frame");
    assert_eq!(
        (value, max),
        (45.0, 80.0),
        "the pet's power, not its maximum"
    );
    assert_eq!(
        (r, g, b),
        (1.0, 0.5, 0.25),
        "FOCUS, not the disconnected grey"
    );
    let errors = script.errors();
    assert!(errors.is_empty(), "script errors: {errors:?}");
}

/// `UnitCreatureType("pet")` names the pet's template through the resolver, keyed by the
/// descriptor's `OBJECT_FIELD_ENTRY`: a held Imp is a Demon.
#[test]
fn a_held_pet_names_its_templates_creature_type() {
    use bevy::prelude::*;
    const PET: u64 = 0xF140_0000_0000_002A;
    /// `OBJECT_FIELD_ENTRY`, and the Imp's template entry.
    const OBJECT_FIELD_ENTRY: u16 = benilla_protocol::field::FIELD_OBJECT_ENTRY;
    const IMP: u32 = 416;

    let mut names = crate::units::names::NameCache::default();
    names.insert_creature(
        IMP,
        Some(crate::units::names::CreatureRecord {
            cursor_name: None,
            name: "Imp".into(),
            subname: None,
            creature_type: 3,
            pet_family: 0,
            rank: 0,
            type_flags: 0,
            civilian: false,
            racial_leader: false,
            display_id: 0,
            ..Default::default()
        }),
    );
    let mut app = App::new();
    app.add_message::<benilla_session::net::FieldChanged>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .insert_resource(names);
    summoning(&mut app, PET);
    let (tx, rx) = crossbeam_channel::unbounded();
    // Kept alive for the run: a dropped receiver would fail the name query.
    std::mem::forget(rx);
    app.insert_resource(NetCommands(tx));
    let pet = app
        .world_mut()
        .spawn((
            benilla_session::net::Guid(PET),
            // A unit object, as the unit lookup's mask asks (`0x60c1f0`).
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (2, 0x9),
                (OBJECT_FIELD_ENTRY, IMP),
            ])),
        ))
        .id();
    app.world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .insert(PET, pet);
    app.insert_non_send_resource(benilla_ui::script::UiScript::new().unwrap());

    app.update();
    let answer = crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
        s.eval::<Option<String>>("return UnitCreatureType('pet')")
            .unwrap()
    })
    .expect("a VM");
    assert_eq!(answer.as_deref(), Some("Demon"));
}

/// Our own player, its `UNIT_FIELD_SUMMON` naming `pet`: the `"pet"` token's guid (`0x60acd0`).
fn summoning(app: &mut bevy::prelude::App, pet: u64) {
    const ME: u64 = 0x19;
    let summon = benilla_protocol::field::FIELD_UNIT_SUMMON;
    app.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
    let me = app
        .world_mut()
        .spawn((
            benilla_session::net::Guid(ME),
            // The token resolver's player lookup reads the marker until #1654.
            benilla_session::net::SelfPlayer,
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (2, 0x19),
                (summon, pet as u32),
                (summon + 1, (pet >> 32) as u32),
            ])),
        ))
        .id();
    app.world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .insert(ME, me);
}

/// `GetPetTimeRemaining` (`0x5d3180`): the expiry less the tick count as a dword at the call, no expiry `None`, one past it wrapping.
#[test]
fn the_time_remaining_is_the_expiry_less_now_as_a_dword() {
    use std::time::{Duration, Instant};
    let mut bar = PetBar::default();
    bar.spells.pet_guid = 0x2A;
    assert_eq!(super::bar_live(&bar, None).time_remaining_ms, None);
    bar.expires = Some(Instant::now() + Duration::from_secs(30));
    let ahead = super::bar_live(&bar, None).time_remaining_ms.unwrap();
    assert!((29_000..=30_000).contains(&ahead), "{ahead}");
    bar.expires = Some(Instant::now() - Duration::from_secs(1));
    let past = super::bar_live(&bar, None).time_remaining_ms.unwrap();
    assert!(past > u32::MAX - 2_000, "{past}");
}

const RENAMED_PET: u64 = 0xF140_0000_2A00_0001;
const RENAMED_NUMBER: u32 = 42;

fn stamped_pet_store(stamp: u32) -> ObjectStore {
    use benilla_protocol::field::{FIELD_UNIT_PETNUMBER, FIELD_UNIT_PET_NAME_TIMESTAMP};
    ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
        (2, 0x9),
        (FIELD_UNIT_PETNUMBER, RENAMED_NUMBER),
        (FIELD_UNIT_PET_NAME_TIMESTAMP, stamp),
    ]))
}

/// Our pet in view under name timestamp 100, its record `"Rex"` under the same, and the queries sent.
fn named_pet_rig() -> (
    bevy::prelude::App,
    bevy::prelude::Entity,
    crossbeam_channel::Receiver<ClientCommand>,
) {
    use bevy::prelude::*;
    let mut names = crate::units::names::NameCache::default();
    names.insert_pet(RENAMED_NUMBER, "Rex".into());
    names.set_pet_stamp(RENAMED_NUMBER, 100);
    let mut app = App::new();
    app.add_message::<benilla_session::net::FieldChanged>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .init_resource::<benilla_session::net::SelfGuid>()
        .insert_resource(names)
        .insert_resource(PetBar {
            spells: PetSpells {
                pet_guid: RENAMED_PET,
                ..Default::default()
            },
            ..Default::default()
        });
    let (tx, rx) = crossbeam_channel::unbounded();
    app.insert_resource(NetCommands(tx));
    let pet = app
        .world_mut()
        .spawn((
            benilla_session::net::Guid(RENAMED_PET),
            stamped_pet_store(100),
        ))
        .id();
    // Our summon field names the pet, as the `"pet"` token reads it.
    const ME: u64 = 0x7;
    let summon = benilla_protocol::field::FIELD_UNIT_SUMMON;
    let me = app
        .world_mut()
        .spawn((
            benilla_session::net::Guid(ME),
            // The token resolver's player lookup reads the marker until #1654.
            benilla_session::net::SelfPlayer,
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (2, 0x19),
                (summon, RENAMED_PET as u32),
                (summon + 1, (RENAMED_PET >> 32) as u32),
            ])),
        ))
        .id();
    app.world_mut()
        .resource_mut::<benilla_session::net::SelfGuid>()
        .0 = Some(ME);
    let mut index = app
        .world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>();
    index.0.insert(RENAMED_PET, pet);
    index.0.insert(ME, me);
    app.insert_non_send_resource(benilla_ui::script::UiScript::new().unwrap());
    app.update();
    (app, pet, rx)
}

fn pet_unit_name(app: &mut bevy::prelude::App) -> Option<String> {
    crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
        s.eval::<Option<String>>("return (UnitName('pet'))")
            .unwrap()
    })
    .expect("a VM")
}

fn pet_name_asks(rx: &crossbeam_channel::Receiver<ClientCommand>) -> usize {
    rx.try_iter()
        .filter(|c| {
            matches!(
                c,
                ClientCommand::PetNameQuery {
                    pet_number: RENAMED_NUMBER,
                    ..
                }
            )
        })
        .count()
}

/// The name watch's rename evicts the pet's cached name in the handler's world step, as no system holding the VM writes the name cache, and the next resolve asks it again (#1304).
#[test]
fn a_renamed_pets_name_is_asked_again() {
    let (mut app, pet, rx) = named_pet_rig();
    assert_eq!(pet_unit_name(&mut app).as_deref(), Some("Rex"));
    assert_eq!(pet_name_asks(&rx), 0, "a cached name asks nothing");

    app.world_mut()
        .entity_mut(pet)
        .insert(stamped_pet_store(200));
    app.init_resource::<crate::ui_host::script::live::UiEvents>();
    crate::windows::pet::pet_renamed(
        RENAMED_PET,
        true,
        &mut app
            .world_mut()
            .resource_mut::<crate::ui_host::script::live::UiEvents>(),
    );
    crate::ui_host::script::live::fire_handler_events(app.world_mut());
    app.update();
    // The next resolve, at a verb's call, asks it again, answering the unknown name meanwhile.
    assert_eq!(pet_unit_name(&mut app).as_deref(), Some("Unknown Being"));
    assert_eq!(pet_name_asks(&rx), 1, "the evicted name is asked once");
}

/// A rename made out of view runs no name watch: `UnitName` finds the timestamps apart
/// (`0x72a1f0`), reads the unknown name while it asks once, then the new name.
#[test]
fn a_pet_renamed_out_of_view_is_asked_again_by_unit_name() {
    let (mut app, pet, rx) = named_pet_rig();
    app.world_mut()
        .entity_mut(pet)
        .insert(stamped_pet_store(200));
    app.update();
    assert_eq!(pet_unit_name(&mut app).as_deref(), Some("Unknown Being"));
    assert_eq!(pet_unit_name(&mut app).as_deref(), Some("Unknown Being"));
    assert_eq!(pet_name_asks(&rx), 1);

    let mut names = app
        .world_mut()
        .resource_mut::<crate::units::names::NameCache>();
    names.insert_pet(RENAMED_NUMBER, "Fang".into());
    names.set_pet_stamp(RENAMED_NUMBER, 200);
    assert_eq!(pet_unit_name(&mut app).as_deref(), Some("Fang"));
    assert_eq!(pet_name_asks(&rx), 0);
}
