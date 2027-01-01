//! Predicted health (`0x71c260`) under the damage, heal and damage-shield packets, each through
//! its handler.

use benilla_protocol::field::{FIELD_UNIT_FLAGS_2, FIELD_UNIT_MAXHEALTH};
use benilla_protocol::messages::{DamageShield, SpellHealLog};
use benilla_protocol::SessionEvent;

use super::*;

/// A spell each gate rejects: `Attributes & 0x80`, `& 0x100`, no name, no record.
const HIDDEN: u32 = 9_080;
const UNLOGGED: u32 = 9_100;
const NAMELESS: u32 = 9_001;
const UNKNOWN: u32 = 9_999;
const GATED: [u32; 4] = [HIDDEN, UNLOGGED, NAMELESS, UNKNOWN];

/// [`rig`], ME and MOB at `health` of 200.
fn at(health: u32) -> App {
    let mut app = rig();
    let mut s = spells();
    let attr = |attributes| SpellDisplay {
        attributes,
        ..spell("Unlogged", 4, 1)
    };
    s.catalog = SpellCatalog::from_displays(
        [
            (FIREBALL, spell("Fireball", 4, 5)),
            (NOVA, spell("Frost Nova", 16, 1)),
            (HEAL, spell("Lesser Heal", 2, 5)),
            (HIDDEN, attr(0x80)),
            (UNLOGGED, attr(0x100)),
            (NAMELESS, spell("", 4, 1)),
        ]
        .into_iter()
        .collect(),
    );
    app.insert_resource(s);
    for guid in [ME, MOB] {
        set(&mut app, guid, FIELD_UNIT_MAXHEALTH, 200);
        set(&mut app, guid, FIELD_UNIT_HEALTH, health);
    }
    app
}

/// A field update as the server's values block applies it.
fn set(app: &mut App, guid: u64, field: u16, value: u32) {
    let e = app.world().resource::<GuidIndex>().0[&guid];
    app.world_mut()
        .get_mut::<ObjectStore>(e)
        .unwrap()
        .0
        .merge(ObjectFields::from_pairs(&[(field, value)]));
}

fn predicted(app: &App, guid: u64) -> u32 {
    let e = app.world().resource::<GuidIndex>().0[&guid];
    let store = app.world().get::<ObjectStore>(e).unwrap();
    store.0.unit_predicted_health().unwrap()
}

/// The packet to its handler, leaving what it queued.
fn handle(app: &mut App, ev: SessionEvent) {
    let world = app.world_mut();
    match ev {
        SessionEvent::SpellDamageLog(_) => {
            world.run_system_once_with(super::super::on_spell_damage_log, ev)
        }
        SessionEvent::PeriodicAuraLog(_) => {
            world.run_system_once_with(super::super::on_periodic_aura_log, ev)
        }
        SessionEvent::SpellHealLog(_) => {
            world.run_system_once_with(super::super::on_spell_heal_log, ev)
        }
        SessionEvent::DamageShield(_) => {
            world.run_system_once_with(super::super::on_damage_shield, ev)
        }
        other => panic!("unexpected {other:?}"),
    }
    .unwrap();
}

fn deliver(app: &mut App, ev: SessionEvent) {
    handle(app, ev);
    crate::ui_host::script::live::UiEvents::run_steps(app.world_mut());
}

/// A hit on MOB with every other amount set, none of which may move the health.
fn hit(spell_id: u32, damage: u32, hit_info: u32) -> SessionEvent {
    SessionEvent::SpellDamageLog(SpellDamageLog {
        spell_id,
        overkill: 7,
        absorbed: 11,
        resisted: 13,
        blocked: 17,
        ..fireball_hit(hit_info, damage)
    })
}

fn ticks(spell_id: u32, ticks: Vec<PeriodicTick>) -> SessionEvent {
    SessionEvent::PeriodicAuraLog(PeriodicAuraLog {
        spell_id,
        ticks,
        ..tick(false)
    })
}

fn damage_tick(amount: u32) -> PeriodicTick {
    PeriodicTick::Damage {
        amount,
        overkill: 7,
        school: 16,
        absorbed: 11,
        resisted: 13,
        crit: false,
    }
}

fn heal_tick(amount: u32, overheal: u32, absorbed: u32) -> PeriodicTick {
    PeriodicTick::Heal {
        amount,
        overheal,
        absorbed,
        crit: false,
    }
}

fn heal(spell_id: u32, amount: u32, overheal: u32, absorbed: u32) -> SessionEvent {
    SessionEvent::SpellHealLog(SpellHealLog {
        target: MOB,
        caster: ME,
        spell_id,
        amount,
        overheal,
        absorbed,
        crit: false,
    })
}

/// MOB bears the shield and ME strikes it.
fn shield(spell_id: u32, damage: u32) -> SessionEvent {
    SessionEvent::DamageShield(DamageShield {
        victim: MOB,
        attacker: ME,
        spell_id,
        damage,
        overkill: 7,
        school: 16,
    })
}

/// `0x750692`: a direct, periodic or split hit takes its whole amount from the target alone.
#[test]
fn a_damage_log_lowers_the_targets_predicted_health() {
    use benilla_protocol::messages::spell_hit_info as h;
    for hit_info in [0, h::SPLIT, h::SOURCE_IS_TARGET] {
        let mut app = at(100);
        deliver(&mut app, hit(FIREBALL, 30, hit_info));
        assert_eq!(predicted(&app, MOB), 70, "hit info {hit_info:#x}");
        assert_eq!(predicted(&app, ME), 100, "hit info {hit_info:#x}");
    }
    let mut app = at(100);
    deliver(&mut app, ticks(NOVA, vec![damage_tick(30), damage_tick(5)]));
    assert_eq!(predicted(&app, MOB), 65);
    assert_eq!(predicted(&app, ME), 100);
    deliver(&mut app, hit(FIREBALL, 500, 0));
    assert_eq!(predicted(&app, MOB), 1, "an overkill stops at 1");
}

/// `0x751fb9`: a direct or periodic heal adds its whole amount, capped at the maximum.
#[test]
fn a_heal_log_raises_the_targets_predicted_health() {
    let mut app = at(100);
    deliver(&mut app, heal(HEAL, 30, 7, 11));
    assert_eq!(predicted(&app, MOB), 130);
    assert_eq!(predicted(&app, ME), 100);
    deliver(&mut app, ticks(NOVA, vec![heal_tick(20, 7, 11)]));
    assert_eq!(predicted(&app, MOB), 150);
    deliver(&mut app, heal(HEAL, 500, 450, 0));
    assert_eq!(predicted(&app, MOB), 200);
}

/// `0x751f70` moves the health before it reads the spell's attributes or name.
#[test]
fn a_heal_of_an_unlogged_spell_still_raises_predicted_health() {
    for id in [HIDDEN, UNLOGGED, NAMELESS] {
        let mut app = at(100);
        deliver(&mut app, heal(id, 30, 0, 0));
        deliver(&mut app, ticks(id, vec![heal_tick(20, 0, 0)]));
        assert_eq!(predicted(&app, MOB), 150, "spell {id}");
    }
}

/// `0x752d0b`: the shield's damage comes off the attacker, the packet's second guid.
#[test]
fn a_damage_shield_log_lowers_the_attackers_predicted_health() {
    let mut app = at(100);
    deliver(&mut app, shield(NOVA, 30));
    assert_eq!(predicted(&app, ME), 70);
    assert_eq!(predicted(&app, MOB), 100);
}

/// The damage and shield logs need a record with `Attributes & 0x180` clear and a name
/// (`0x751c40`, `0x752de0`, `0x752c90`); the heal handlers need the record (`0x6d3c30`,
/// `0x7531f0`).
#[test]
fn a_gated_spell_leaves_predicted_health() {
    for id in GATED {
        let mut app = at(100);
        deliver(&mut app, hit(id, 30, 0));
        deliver(&mut app, hit(id, 30, 0x8));
        deliver(&mut app, ticks(id, vec![damage_tick(30)]));
        deliver(&mut app, shield(id, 30));
        assert_eq!(predicted(&app, MOB), 100, "spell {id}");
        assert_eq!(predicted(&app, ME), 100, "spell {id}");
    }
    let mut app = at(100);
    deliver(&mut app, heal(UNKNOWN, 30, 0, 0));
    deliver(&mut app, ticks(UNKNOWN, vec![heal_tick(30, 0, 0)]));
    assert_eq!(predicted(&app, MOB), 100);
}

/// No amount, no call: at 0 health the call itself would read 1 (`0x71c285`).
#[test]
fn a_log_with_no_amount_leaves_predicted_health() {
    let mut app = at(0);
    deliver(&mut app, hit(FIREBALL, 0, 0));
    deliver(&mut app, ticks(NOVA, vec![damage_tick(0)]));
    deliver(&mut app, heal(HEAL, 0, 0, 0));
    deliver(&mut app, ticks(NOVA, vec![heal_tick(0, 0, 0)]));
    assert_eq!(predicted(&app, MOB), 0);
}

/// `UNIT_FIELD_FLAGS_2 & 0x100` skips a loss and keeps a gain (`0x71c266`-`0x71c27b`).
#[test]
fn the_flags2_bit_skips_a_logged_loss_only() {
    let mut app = at(100);
    set(&mut app, MOB, FIELD_UNIT_FLAGS_2, 0x100);
    set(&mut app, ME, FIELD_UNIT_FLAGS_2, 0x100);
    deliver(&mut app, hit(FIREBALL, 30, 0));
    deliver(&mut app, ticks(NOVA, vec![damage_tick(30)]));
    deliver(&mut app, shield(NOVA, 30));
    assert_eq!(predicted(&app, MOB), 100);
    assert_eq!(predicted(&app, ME), 100);
    deliver(&mut app, heal(HEAL, 30, 0, 0));
    assert_eq!(predicted(&app, MOB), 130);
}

/// The callers look their unit up with the unit mask; a periodic packet needs its target
/// streamed (`0x753294`).
#[test]
fn an_object_that_is_no_unit_keeps_its_health() {
    let mut app = at(100);
    for guid in [ME, MOB] {
        set(
            &mut app,
            guid,
            benilla_protocol::field::FIELD_OBJECT_TYPE,
            0x1,
        );
    }
    deliver(&mut app, hit(FIREBALL, 30, 0));
    deliver(&mut app, ticks(NOVA, vec![damage_tick(30)]));
    deliver(&mut app, heal(HEAL, 30, 0, 0));
    deliver(&mut app, shield(NOVA, 30));
    assert_eq!(predicted(&app, MOB), 100);
    assert_eq!(predicted(&app, ME), 100);
}

/// The health field behind the log re-seeds the copy (`0x73f35c`): the hit counts once.
#[test]
fn the_health_field_behind_a_log_replaces_the_prediction() {
    let mut app = at(100);
    deliver(&mut app, hit(FIREBALL, 30, 0));
    set(&mut app, MOB, FIELD_UNIT_HEALTH, 70);
    assert_eq!(predicted(&app, MOB), 70);
}

/// Where the move sits among what the handler queued: behind a heal's and a tick's `UNIT_COMBAT`
/// (`0x7534f4`, `0x7533fe`), ahead of a direct hit's (`0x6d39f1`), and always ahead of the entry.
#[test]
fn predicted_health_moves_between_the_events_as_12340_does() {
    let cases = [
        (hit(FIREBALL, 30, 0), MOB, 70, false),
        (hit(FIREBALL, 30, 0x8), MOB, 70, false),
        (ticks(NOVA, vec![damage_tick(30)]), MOB, 70, true),
        (heal(HEAL, 30, 0, 0), MOB, 130, true),
        (ticks(NOVA, vec![heal_tick(30, 0, 0)]), MOB, 130, true),
        (shield(NOVA, 30), ME, 70, false),
    ];
    for (ev, guid, moved, feedback_first) in cases {
        let mut app = at(100);
        handle(&mut app, ev.clone());
        // One queued entry at a time, noting the health each leaves and the entries it holds.
        let queued = std::mem::take(
            &mut *app
                .world_mut()
                .resource_mut::<crate::ui_host::script::live::UiEvents>(),
        );
        let mut seen = Vec::new();
        for one in queued.one_by_one() {
            let feedback = one.lines().iter().any(|l| l.starts_with("UNIT_COMBAT"));
            app.world_mut().insert_resource(one);
            crate::ui_host::script::live::UiEvents::run_steps(app.world_mut());
            let entries = app
                .world()
                .resource::<super::super::CombatLog>()
                .store
                .entries()
                .count();
            seen.push((feedback, predicted(&app, guid), entries));
        }
        let step = seen.iter().position(|s| s.1 == moved).expect("it moves");
        let entry = seen.iter().position(|s| s.2 == 1).expect("an entry");
        assert!(step < entry, "{ev:?}: {seen:?}");
        if let Some(signal) = seen.iter().position(|s| s.0) {
            assert_eq!(signal < step, feedback_first, "{ev:?}: {seen:?}");
        }
    }
}
