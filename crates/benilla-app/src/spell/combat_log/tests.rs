//! The producers against hand-built units and spells: each packet's entry, centre text,
//! `UNIT_COMBAT` and floating text.

use benilla_formats::{SpellCastTime, SpellCastTimeCatalog, SpellCatalog, SpellDisplay};
use benilla_protocol::field::{FIELD_UNIT_HEALTH, FIELD_UNIT_LEVEL};
use benilla_protocol::messages::{
    hit_info, AttackerState, ObjectType, PeriodicAuraLog, PeriodicTick, SpellDamageLog,
    SpellLogMiss, SpellRemoveKind, SpellRemoveLog,
};
use benilla_protocol::ObjectFields;
use benilla_ui::script::{CombatLogEntry, CombatLogEvent, MissType, ScriptValue};
use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;

use super::entries::CombatLogClock;
use super::Log;
use crate::units::combat_text::{CombatTextSpawn, DamageTextGates};
use crate::units::names::{NameCache, NameKey};
use benilla_session::net::{
    ClientCommand, Guid, GuidIndex, NetCommands, ObjectStore, Reputations, SelfGuid,
};

mod predicted_health;

const ME: u64 = 0x3ee;
const MOB: u64 = 0xF130_0000_4500_002A;
/// A cast-time fire spell.
const FIREBALL: u32 = 133;
/// An instant frost spell with a harmful aura.
const NOVA: u32 = 122;
/// A heal.
const HEAL: u32 = 2050;
/// A dispel.
const PURGE: u32 = 527;
/// A ranged basic shot.
const SHOT: u32 = 75;
/// A missile spell.
const BOLT: u32 = 116;
/// A crowd-control spell: `AttributesExF & 0x200000` and a stun effect mechanic (12).
const STUN: u32 = 853;

fn spell(name: &str, school: u32, cast_row: u32) -> SpellDisplay {
    SpellDisplay {
        name: name.into(),
        school_mask: school,
        casting_time_index: cast_row,
        ..Default::default()
    }
}

fn spells() -> crate::windows::action::Spells {
    let mut s = crate::windows::action::Spells::empty_for_tests();
    s.catalog = SpellCatalog::from_displays(
        [
            (FIREBALL, spell("Fireball", 4, 5)),
            (NOVA, spell("Frost Nova", 16, 1)),
            (HEAL, spell("Lesser Heal", 2, 5)),
            (
                BOLT,
                SpellDisplay {
                    speed: 28.0,
                    ..spell("Frostbolt", 16, 5)
                },
            ),
            (PURGE, spell("Dispel Magic", 2, 1)),
            (
                SHOT,
                SpellDisplay {
                    attributes_ex3: 0x8000,
                    ..spell("Auto Shot", 1, 1)
                },
            ),
            (
                STUN,
                SpellDisplay {
                    attributes_ex6: 0x20_0000,
                    effect_mechanic: [12, 12, 0],
                    ..spell("Hammer of Justice", 2, 1)
                },
            ),
        ]
        .into_iter()
        .collect(),
    );
    let row = |base_ms| SpellCastTime {
        base_ms,
        per_level_ms: 0,
        minimum_ms: base_ms,
    };
    s.cast_times = SpellCastTimeCatalog::from_rows([(1, row(0)), (5, row(1500))]);
    s
}

fn unit(kind: ObjectType, health: u32) -> ObjectStore {
    // The type mask: object and unit, and player for a player.
    let mask = if kind == ObjectType::Player {
        0x19
    } else {
        0x9
    };
    ObjectStore(
        ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, mask), // OBJECT_FIELD_TYPE
            (FIELD_UNIT_HEALTH, health),
            (FIELD_UNIT_LEVEL, 80),
        ])
        .into_created(kind),
    )
}

/// A VM holding the globals `chunk` sets.
fn words_vm(chunk: &str) -> benilla_ui::script::UiScript {
    let script = benilla_ui::script::UiScript::new().unwrap();
    script.run(chunk).unwrap();
    script
}

/// A spell's miss word is its global's text at the emit, and an empty or absent one floats nothing.
#[test]
fn a_spell_miss_floats_the_global_of_its_outcome() {
    let mut app = rig();
    let word = |app: &mut App, code| {
        run(app, move |log| {
            log.world_word(MOB, ME, code, FIREBALL, false)
        });
        floated(app).into_iter().map(|w| w.0).collect::<Vec<_>>()
    };
    assert_eq!(word(&mut app, 1), [""; 0], "no VM, no word");
    app.insert_non_send_resource(words_vm(
        "COMBAT_TEXT_MISS = 'Raté' COMBAT_TEXT_RESIST = ''",
    ));
    assert_eq!(word(&mut app, 1), ["Raté"]);
    assert_eq!(word(&mut app, 2), [""; 0], "empty");
    assert_eq!(word(&mut app, 3), [""; 0], "absent");
}

/// The player and a mob, both streamed, and every resource the producers read.
fn rig() -> App {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mut app = App::new();
    app.insert_resource(SelfGuid(Some(ME)))
        .init_resource::<GuidIndex>()
        .init_resource::<crate::windows::party::GroupState>()
        .init_resource::<Reputations>()
        .init_resource::<crate::units::names::NameCache>()
        .init_resource::<crate::units::names::NameWaits>()
        .insert_resource(NetCommands(tx))
        .insert_resource(spells())
        .init_resource::<super::CombatLog>()
        .init_resource::<CombatLogClock>()
        .init_resource::<super::entries::CombatLogBackdate>()
        .init_resource::<DamageTextGates>()
        .init_resource::<crate::windows::chat::ChatLog>()
        .init_resource::<crate::ui_host::script::live::UiEvents>()
        .add_message::<CombatTextSpawn>();
    name_text_unit(&mut app, ME);
    for (guid, store) in [
        (ME, unit(ObjectType::Player, 100)),
        (MOB, unit(ObjectType::Unit, 100)),
    ] {
        let e = app
            .world_mut()
            .spawn((Guid(guid), store, Transform::default()))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(guid, e);
    }
    app
}

/// Blizzard_CombatText's `CombatTextSetActiveUnit` naming `guid` (`0x74d580`).
fn name_text_unit(app: &mut App, guid: u64) {
    app.world_mut()
        .resource_mut::<super::CombatLog>()
        .store
        .set_text_unit(guid);
}

fn run(app: &mut App, f: impl FnOnce(&mut Log) + Send + Sync + 'static) {
    let mut f = Some(f);
    app.world_mut()
        .run_system_once(move |mut log: Log| {
            if let Some(f) = f.take() {
                f(&mut log);
            }
        })
        .unwrap();
}

/// The entries the producers queued, each queued at its step as the handler's turn runs.
fn entries(app: &mut App) -> Vec<CombatLogEntry> {
    // A death's step queues its log as a step of its own.
    crate::ui_host::script::live::UiEvents::run_steps(app.world_mut());
    crate::ui_host::script::live::UiEvents::run_steps(app.world_mut());
    app.world()
        .resource::<super::CombatLog>()
        .store
        .entries()
        .cloned()
        .collect()
}

fn events(app: &mut App) -> Vec<CombatLogEvent> {
    entries(app).iter().map(|e| e.event).collect()
}

/// A queued argument as the static word it carries, for the pins.
fn word(v: &ScriptValue) -> &'static str {
    match v {
        ScriptValue::Str(s) => Box::leak(s.clone().into_boxed_str()),
        other => panic!("a word, not {other:?}"),
    }
}

/// The `COMBAT_TEXT_UPDATE`s queued at their steps, taken.
fn centre(app: &mut App) -> Vec<(&'static str, Vec<ScriptValue>)> {
    app.world_mut()
        .resource_mut::<crate::ui_host::script::live::UiEvents>()
        .take_fired("COMBAT_TEXT_UPDATE")
        .into_iter()
        .map(|(_, args)| (word(&args[0]), args[1..].to_vec()))
        .collect()
}

fn floated(app: &mut App) -> Vec<(String, u8, Option<u32>)> {
    app.world_mut()
        .resource_mut::<Messages<CombatTextSpawn>>()
        .drain()
        .map(|s| (s.text, s.category, s.color))
        .collect()
}

/// The `UNIT_COMBAT`s queued at their steps, each for the tokens naming its unit, taken.
fn feedback(app: &mut App) -> Vec<(u64, &'static str, &'static str, i32)> {
    app.world_mut()
        .resource_mut::<crate::ui_host::script::live::UiEvents>()
        .take_fired("UNIT_COMBAT")
        .into_iter()
        .map(|(guid, args)| {
            let ScriptValue::Int(amount) = args[2] else {
                panic!("an amount")
            };
            (
                guid.expect("a unit signal"),
                word(&args[0]),
                word(&args[1]),
                amount as i32,
            )
        })
        .collect()
}

fn fireball_hit(hit_info: u32, damage: u32) -> SpellDamageLog {
    SpellDamageLog {
        target: MOB,
        caster: ME,
        spell_id: FIREBALL,
        damage,
        overkill: 0,
        school: 4,
        absorbed: 0,
        resisted: 0,
        periodic: false,
        blocked: 0,
        hit_info,
    }
}

/// #429: a crit's hit-info bit reaches the entry and the number, which floats as category 2.
#[test]
fn a_spell_crit_logs_and_floats_as_a_crit() {
    let mut app = rig();
    run(&mut app, |log| {
        log.spell_damage_log(&fireball_hit(0x2, 300))
    });
    let e = &entries(&mut app)[0];
    assert_eq!(e.event, CombatLogEvent::SpellDamage);
    assert_eq!((e.source.guid, e.dest.guid), (ME, MOB));
    assert_eq!(e.spell.as_ref().map(|s| s.id), Some(FIREBALL));
    let d = e.info.damage.expect("a damage block");
    assert_eq!((d.amount, d.school, d.critical), (300, 4, true));
    assert_eq!(
        floated(&mut app),
        [(
            "300".to_string(),
            2,
            Some(crate::units::combat_text::COLOR_SPELL_GOLD)
        )]
    );
    assert_eq!(feedback(&mut app), [(MOB, "WOUND", "CRITICAL", 300)]);
}

/// A split hit logs `DAMAGE_SPLIT`; a hit that lands nothing logs its absorb as a miss.
#[test]
fn split_damage_and_a_full_absorb() {
    let mut app = rig();
    run(&mut app, |log| {
        log.spell_damage_log(&fireball_hit(0x8, 40));
        log.spell_damage_log(&SpellDamageLog {
            absorbed: 50,
            ..fireball_hit(0, 0)
        });
    });
    let all = entries(&mut app);
    assert_eq!(all[0].event, CombatLogEvent::DamageSplit);
    assert_eq!(all[1].event, CombatLogEvent::SpellMissed);
    let miss = all[1].info.miss.expect("a miss");
    assert_eq!((miss.kind, miss.amount), (MissType::Absorb, Some(50)));
}

fn tick(crit: bool) -> PeriodicAuraLog {
    PeriodicAuraLog {
        target: MOB,
        caster: ME,
        spell_id: NOVA,
        ticks: vec![PeriodicTick::Damage {
            amount: 80,
            overkill: 0,
            school: 16,
            absorbed: 0,
            resisted: 0,
            crit,
        }],
    }
}

/// #429: a periodic tick's crit byte floats it as a crit, and `CombatLogPeriodicSpells` gates the
/// number but never the entry.
#[test]
fn a_periodic_crit_floats_as_a_crit_under_its_cvar() {
    let mut app = rig();
    run(&mut app, |log| log.periodic_aura_log(&tick(true)));
    assert_eq!(events(&mut app), [CombatLogEvent::SpellPeriodicDamage]);
    assert!(entries(&mut app)[0].info.damage.unwrap().critical);
    assert_eq!(floated(&mut app)[0].1, 2);

    app.world_mut().resource_mut::<DamageTextGates>().periodic = false;
    run(&mut app, |log| log.periodic_aura_log(&tick(false)));
    assert_eq!(entries(&mut app).len(), 2, "the entry still logs");
    assert!(floated(&mut app).is_empty(), "the number does not float");
}

/// The mechanic word (`0x74da70`): an aura from a flagged spell floats its upper-cased state
/// name in the mechanic gold, the player's own bare under `fctSpellMechanics`, another caster's
/// with its name only under `fctSpellMechanicsOther`; `fctAllSpellMechanics` shows every one, and
/// an unflagged spell none.
#[test]
fn a_flagged_auras_mechanic_floats_by_its_three_cvars() {
    let mut app = rig();
    app.insert_resource(crate::windows::action::SpellMechanics {
        catalog: benilla_formats::SpellMechanicCatalog::from_names([
            (12, "stunned".to_string()),
            (26, "interrupted".to_string()),
        ]),
    });
    let gold = Some(crate::units::combat_text::COLOR_MECHANIC);
    let applied = |app: &mut App, caster| {
        run(app, move |log| {
            log.aura_added_or_removed(MOB, caster, STUN, true, true);
        });
        floated(app)
    };
    assert!(applied(&mut app, ME).is_empty(), "the rows boot off");
    app.world_mut().resource_mut::<DamageTextGates>().mechanics = true;
    assert_eq!(
        applied(&mut app, ME),
        [("Stunned".to_string(), 0, gold)],
        "one word for the two equal effect mechanics"
    );
    assert!(applied(&mut app, MOB).is_empty(), "another's needs its row");
    app.world_mut()
        .resource_mut::<DamageTextGates>()
        .mechanics_other = true;
    let other = applied(&mut app, MOB);
    assert!(
        other.len() == 1 && other[0].0.starts_with("Stunned ("),
        "{other:?}"
    );
    *app.world_mut().resource_mut::<DamageTextGates>() = DamageTextGates {
        all_mechanics: true,
        ..DamageTextGates::default()
    };
    assert_eq!(
        applied(&mut app, MOB).len(),
        1,
        "the all row alone shows it"
    );
    run(&mut app, |log| {
        log.aura_added_or_removed(MOB, ME, NOVA, true, true)
    });
    assert!(
        floated(&mut app).is_empty(),
        "an unflagged spell floats none"
    );
}

/// `0x74db8c`: a flagged spell hidden in the log (`AttributesExD & 1`) floats no mechanic word,
/// though its aura still logs.
#[test]
fn a_spell_hidden_in_the_log_floats_no_mechanic() {
    let mut app = rig();
    app.insert_resource(crate::windows::action::SpellMechanics {
        catalog: benilla_formats::SpellMechanicCatalog::from_names([(12, "stunned".to_string())]),
    });
    app.world_mut()
        .resource_mut::<crate::windows::action::Spells>()
        .catalog = SpellCatalog::from_displays(
        [(
            STUN,
            SpellDisplay {
                attributes_ex4: 0x1,
                attributes_ex6: 0x20_0000,
                effect_mechanic: [12, 0, 0],
                ..spell("Hammer of Justice", 2, 1)
            },
        )]
        .into_iter()
        .collect(),
    );
    app.world_mut().resource_mut::<DamageTextGates>().mechanics = true;
    run(&mut app, |log| {
        log.aura_added_or_removed(MOB, ME, STUN, true, true)
    });
    assert_eq!(events(&mut app), [CombatLogEvent::SpellAuraApplied]);
    assert!(floated(&mut app).is_empty());
}

/// A heal over someone else floats green `+N`; over the player it is centre text with the healer.
#[test]
fn heals_float_over_others_and_centre_over_you() {
    let mut app = rig();
    run(&mut app, |log| {
        log.heal(ME, MOB, HEAL, 120, 30, 0, true, false);
    });
    let h = entries(&mut app)[0].info.heal.expect("a heal block");
    assert_eq!((h.amount, h.overheal, h.critical), (120, 30, true));
    assert_eq!(floated(&mut app), [("+120".to_string(), 7, None)]);

    run(&mut app, |log| {
        log.heal(MOB, ME, HEAL, 50, 0, 0, false, false)
    });
    assert!(floated(&mut app).is_empty());
    let c = centre(&mut app);
    assert_eq!(c[0].0, "HEAL");
    assert_eq!(c[0].1[1], ScriptValue::Int(50));
}

/// A periodic heal past 30 s floats nothing, its duration read at our own spell level whoever heals and with no `baseLevel` off (`0x750914`-`0x75093f`): 25 s and 100 ms a level are 31 s at our rank 300 and 29 s at 200.
#[test]
fn a_long_periodic_heal_is_measured_at_our_spell_level() {
    use benilla_protocol::messages::FIELD_PLAYER_SKILL_INFO_1_1;
    for (rank, shown) in [(300, false), (200, true)] {
        let mut app = rig();
        let mut spells = spells();
        let renew = SpellDisplay {
            id: HEAL,
            duration_index: 9,
            base_level: 40,
            ..spell("Renew", 2, 1)
        };
        spells.catalog = SpellCatalog::from_displays([(HEAL, renew)].into());
        spells.durations = benilla_formats::SpellDurationCatalog::from_rows([(
            9,
            benilla_formats::SpellDuration {
                base_ms: 25_000,
                per_level_ms: 100,
                max_ms: 60_000,
            },
        )]);
        app.insert_resource(spells)
            .insert_resource(crate::windows::spellbook::SkillLines {
                catalog: std::sync::Arc::new(benilla_formats::SkillLineCatalog::from_spell_lines(
                    [(HEAL, 56)],
                )),
            });
        let me = app.world().resource::<GuidIndex>().0[&ME];
        app.world_mut()
            .entity_mut(me)
            .insert(ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (FIELD_UNIT_LEVEL, 80),
                (FIELD_PLAYER_SKILL_INFO_1_1, 56),
                (FIELD_PLAYER_SKILL_INFO_1_1 + 1, rank | 400 << 16),
            ])));
        run(&mut app, |log| {
            log.heal(ME, MOB, HEAL, 120, 0, 0, false, true);
            log.heal(MOB, ME, HEAL, 120, 0, 0, false, true);
        });
        let over_you = centre(&mut app).iter().any(|c| c.0 == "PERIODIC_HEAL");
        assert_eq!(
            (!floated(&mut app).is_empty(), over_you),
            (shown, shown),
            "rank {rank}"
        );
    }
}

/// A cast-time spell logs its start, never its success; an instant logs its success.
#[test]
fn cast_start_and_success_split_on_the_cast_time() {
    let mut app = rig();
    run(&mut app, |log| {
        log.cast_start(ME, FIREBALL);
        log.spell_go(ME, None, FIREBALL, 0, MOB, &[], &[]);
        log.cast_start(ME, NOVA);
        log.spell_go(ME, None, NOVA, 0, 0, &[], &[]);
        // A hidden go logs nothing.
        log.spell_go(ME, None, NOVA, 0x1, 0, &[], &[]);
    });
    assert_eq!(
        events(&mut app),
        [
            CombatLogEvent::SpellCastStart,
            CombatLogEvent::SpellCastSuccess
        ]
    );
}

/// A go's miss logs `SPELL_MISSED`, a ranged shot's `RANGE_MISSED`, and a reflect logs the
/// reflected outcome back on the caster.
#[test]
fn go_misses_and_their_reflect() {
    let mut app = rig();
    app.insert_non_send_resource(words_vm(
        "COMBAT_TEXT_REFLECT = 'Renvoi' COMBAT_TEXT_DODGE = 'Esquive'",
    ));
    run(&mut app, |log| {
        log.spell_go(ME, None, NOVA, 0, MOB, &[(MOB, 11)], &[(MOB, 3)]);
        log.spell_go(ME, None, SHOT, 0, MOB, &[(MOB, 3)], &[]);
    });
    // The words have floated; the entries are read as with no VM.
    app.world_mut()
        .remove_non_send_resource::<benilla_ui::script::UiScript>();
    let all = entries(&mut app);
    let misses: Vec<(CombatLogEvent, u64, MissType)> = all
        .iter()
        .filter_map(|e| Some((e.event, e.dest.guid, e.info.miss?.kind)))
        .collect();
    assert_eq!(
        misses,
        [
            (CombatLogEvent::SpellMissed, MOB, MissType::Reflect),
            (CombatLogEvent::SpellMissed, ME, MissType::Dodge),
            (CombatLogEvent::RangeMissed, MOB, MissType::Dodge),
        ]
    );
    let words: Vec<String> = floated(&mut app).into_iter().map(|w| w.0).collect();
    assert_eq!(words, ["Renvoi", "Esquive"], "never a word over the player");
    assert!(feedback(&mut app).contains(&(ME, "DODGE", "", 0)));
}

/// A cast with no travel time plays the dodge, parry or block on each unit that made one, with the
/// clang for the last two (`0x80ebc7` -> `0x755850`); a feigning unit plays nothing, and a
/// missile's outcomes wait for it.
#[test]
fn a_goes_dodges_parries_and_blocks_play_on_their_victims() {
    use crate::units::creature_anim::{DefenseAnim, SpellClang};
    let mut app = rig();
    app.add_message::<DefenseAnim>().add_message::<SpellClang>();
    let mob = app.world().resource::<GuidIndex>().0[&MOB];
    let me = app.world().resource::<GuidIndex>().0[&ME];
    let mut played = |spell_id, code| {
        let go = super::SpellGoLog {
            caster: ME,
            item_caster: None,
            spell_id,
            cast_flags: 0,
            object: MOB,
            misses: vec![(MOB, code)],
            reflects: Vec::new(),
        };
        app.world_mut()
            .run_system_once_with(super::log_spell_go, go)
            .unwrap();
        let clips: Vec<(Entity, u32)> = app
            .world_mut()
            .resource_mut::<Messages<DefenseAnim>>()
            .drain()
            .map(|d| (d.victim, d.victim_state))
            .collect();
        let clangs: Vec<(Option<Entity>, bool)> = app
            .world_mut()
            .resource_mut::<Messages<SpellClang>>()
            .drain()
            .map(|c| (c.attacker, c.block))
            .collect();
        (clips, clangs)
    };
    assert_eq!(played(NOVA, 3), (vec![(mob, 2)], vec![]));
    assert_eq!(played(NOVA, 4), (vec![(mob, 3)], vec![(Some(me), false)]));
    assert_eq!(played(NOVA, 5), (vec![(mob, 5)], vec![(Some(me), true)]));
    assert_eq!(played(NOVA, 2), (vec![], vec![]), "a resist is no defense");
    assert_eq!(played(BOLT, 4), (vec![], vec![]), "a missile's waits");
}

/// #155: aura edges log applied and removed with their type, a dead unit's removal logs nothing,
/// and the player's own auras raise the centre text.
#[test]
fn aura_edges_log_with_their_type() {
    let mut app = rig();
    run(&mut app, |log| {
        log.aura_added_or_removed(MOB, ME, NOVA, true, true);
        log.aura_added_or_removed(ME, ME, HEAL, false, true);
        log.aura_dose(MOB, ME, NOVA, 1, 2, true);
        log.aura_refreshed(MOB, ME, NOVA, true);
        log.aura_added_or_removed(ME, ME, HEAL, false, false);
    });
    assert_eq!(
        events(&mut app),
        [
            CombatLogEvent::SpellAuraApplied,
            CombatLogEvent::SpellAuraApplied,
            CombatLogEvent::SpellAuraRefresh,
            CombatLogEvent::SpellAuraRemoved,
        ],
        "a dose needs a stacking spell"
    );
    assert_eq!(entries(&mut app)[0].info.harmful, Some(true));
    let c: Vec<&str> = centre(&mut app).iter().map(|c| c.0).collect();
    assert_eq!(c, ["SPELL_AURA_START", "SPELL_AURA_END"]);

    let dead = app.world_mut().resource::<GuidIndex>().0[&MOB];
    app.world_mut()
        .entity_mut(dead)
        .insert(unit(ObjectType::Unit, 0));
    run(&mut app, |log| {
        log.aura_added_or_removed(MOB, ME, NOVA, true, false)
    });
    assert_eq!(
        entries(&mut app).len(),
        4,
        "a dead unit's removal does not log"
    );
}

/// A player's death logs `UNIT_DIED` with no source; a creature with no template logs nothing.
#[test]
fn deaths_log_for_known_units() {
    let mut app = rig();
    run(&mut app, |log| {
        log.unit_dead(ME);
        log.unit_dead(MOB);
    });
    let all = entries(&mut app);
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].event, CombatLogEvent::UnitDied);
    assert_eq!((all[0].source.guid, all[0].dest.guid), (0, ME));
}

/// A destroy with the death byte logs a living unit's death; one already at 0 health logged its
/// death when it fell and logs nothing more.
#[test]
fn a_destroy_on_death_logs_only_a_living_unit() {
    let mut app = rig();
    run(&mut app, |log| log.destroyed_on_death(ME, false));
    assert_eq!(events(&mut app), [CombatLogEvent::UnitDied]);

    let me = app.world_mut().resource::<GuidIndex>().0[&ME];
    app.world_mut()
        .entity_mut(me)
        .insert(unit(ObjectType::Player, 0));
    run(&mut app, |log| log.destroyed_on_death(ME, false));
    assert_eq!(entries(&mut app).len(), 1, "a dead unit does not die again");
}

/// A destroy's death runs the death anim, and with it the log, behind the anim's seated gate
/// (`0x729277`-`0x729299`): a seated unit logs its death only under `UNIT_FIELD_FLAGS_2 & 0x20000`.
#[test]
fn a_destroy_on_death_logs_a_seated_unit_only_under_its_flag() {
    use benilla_protocol::field::FIELD_UNIT_FLAGS_2;
    use benilla_protocol::SessionEvent;
    let mut app = rig();
    let me = app.world_mut().resource::<GuidIndex>().0[&ME];
    app.world_mut()
        .entity_mut(me)
        .insert(crate::units::vehicle::Passenger {
            vehicle: 0xF150_0000_0000_0001,
            seat: 0,
            state: crate::units::vehicle::SEATED,
        });
    let destroy = |app: &mut App| {
        app.world_mut()
            .run_system_once_with(
                super::on_destroyed_on_death,
                SessionEvent::DestroyedOnDeath(ME),
            )
            .unwrap();
    };
    destroy(&mut app);
    assert!(
        entries(&mut app).is_empty(),
        "seated at flags2 0: no anim, no log"
    );

    app.world_mut().entity_mut(me).insert(ObjectStore(
        ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_LEVEL, 80),
            (FIELD_UNIT_FLAGS_2, 0x2_0000),
        ])
        .into_created(ObjectType::Player),
    ));
    destroy(&mut app);
    assert_eq!(
        events(&mut app),
        [CombatLogEvent::UnitDied],
        "seated under 0x20000 logs"
    );
}

/// The owner's client floats a building's hit in orange (category 8) and its repair as `+%d`
/// (category 9); anyone else's, or a game object of another type, floats nothing.
#[test]
fn a_building_floats_its_hit_and_repair_for_its_owner() {
    use benilla_protocol::messages::BuildingDamage;
    const BUILDING: u64 = 0xF110_0000_0000_0099;
    const WALL: u64 = 0xF110_0000_0000_009A;
    let mut app = rig();
    // `GAMEOBJECT_BYTES_1` byte 1, the type: 33 is a destructible building, 0 a door.
    for (guid, go_type) in [(BUILDING, 33), (WALL, 0)] {
        let store = ObjectStore(
            ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1,
                go_type << 8,
            )])
            .into_created(ObjectType::GameObject),
        );
        let e = app
            .world_mut()
            .spawn((Guid(guid), store, Transform::default()))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(guid, e);
    }
    let hit = |building, owner, damage| BuildingDamage {
        building,
        caster: MOB,
        owner,
        damage,
        spell_id: FIREBALL,
    };
    run(&mut app, move |log| {
        log.building_damage(&hit(BUILDING, ME, 500));
        log.building_damage(&hit(BUILDING, ME, -200));
        log.building_damage(&hit(BUILDING, ME, 0));
        log.building_damage(&hit(BUILDING, MOB, 500));
        log.building_damage(&hit(WALL, ME, 500));
    });
    assert_eq!(entries(&mut app).len(), 5, "every one logs");
    assert_eq!(
        floated(&mut app),
        [
            (
                "500".to_string(),
                8,
                Some(crate::units::combat_text::COLOR_PET_MELEE_ORANGE)
            ),
            ("+200".to_string(), 9, None),
        ]
    );
}

/// A dispel names the removed aura second; a break by damage names no breaking spell.
#[test]
fn dispels_and_breaks() {
    let mut app = rig();
    let removed = |kind, spell_id| SpellRemoveLog {
        kind,
        target: MOB,
        caster: ME,
        spell_id,
        auras: vec![(NOVA, true)],
    };
    run(&mut app, move |log| {
        log.spell_remove_log(&removed(SpellRemoveKind::Dispel, PURGE));
        log.spell_remove_log(&removed(SpellRemoveKind::Steal, PURGE));
        log.spell_remove_log(&removed(SpellRemoveKind::Break, 0));
    });
    let all = entries(&mut app);
    assert_eq!(
        all.iter().map(|e| e.event).collect::<Vec<_>>(),
        [
            CombatLogEvent::SpellDispel,
            CombatLogEvent::SpellStolen,
            CombatLogEvent::SpellAuraBroken
        ]
    );
    assert_eq!(all[0].spell.as_ref().map(|s| s.id), Some(PURGE));
    assert_eq!(all[0].info.extra_spell.as_ref().map(|s| s.id), Some(NOVA));
    assert_eq!(all[2].spell.as_ref().map(|s| s.id), Some(NOVA));
    assert!(all[2].info.extra_spell.is_none());
}

/// A damage shield's miss and a periodic immunity take their own events.
#[test]
fn shield_misses_and_periodic_immunity() {
    let mut app = rig();
    run(&mut app, |log| {
        log.spell_log_miss(&SpellLogMiss {
            spell_id: NOVA,
            caster: ME,
            debug: false,
            misses: vec![(MOB, 7)],
        });
        log.spell_missed(ME, MOB, NOVA, 7, false, true);
        log.spell_missed(ME, MOB, NOVA, 0, false, false);
    });
    assert_eq!(
        events(&mut app),
        [
            CombatLogEvent::DamageShieldMissed,
            CombatLogEvent::SpellPeriodicMissed
        ]
    );
}

/// Runic power shows a tenth of its raw amount, in the entry and the centre text.
#[test]
fn an_energize_shows_the_displayed_amount() {
    let mut app = rig();
    run(&mut app, |log| log.energize(ME, ME, NOVA, 6, 150, false));
    assert_eq!(entries(&mut app)[0].info.energize, Some((15, 6)));
    assert_eq!(
        centre(&mut app),
        [(
            "ENERGIZE",
            vec![ScriptValue::Int(15), ScriptValue::Str("RUNIC_POWER".into())]
        )]
    );
}

/// A blocked hit on the player: the damage entry, and `BLOCK` with damage and blocked amount.
#[test]
fn a_blocked_swing_on_you_centres_its_amounts() {
    let mut app = rig();
    let swing = AttackerState {
        attacker: MOB,
        victim: ME,
        hit_info: hit_info::AFFECTS_VICTIM | hit_info::BLOCK,
        damage: 20,
        overkill: 0,
        victim_state: 5,
        absorb: 0,
        resist: 0,
        blocked: 7,
        melee_spell_id: 0,
        school_mask: 1,
    };
    run(&mut app, move |log| log.swing(&swing));
    assert_eq!(events(&mut app), [CombatLogEvent::SwingDamage]);
    assert_eq!(
        centre(&mut app),
        [("BLOCK", vec![ScriptValue::Int(20), ScriptValue::Int(7)])]
    );
}

/// #442: a batched entry logs as its standalone packet, its time backdated by its offset; the
/// clock returns to now after the batch.
#[test]
fn a_batched_entry_logs_backdated_by_its_offset() {
    use benilla_protocol::messages::SpellHealLog;
    use benilla_protocol::{ServerPacket, SessionEvent};
    let mut app = rig();
    let start = std::time::Instant::now();
    let mut time = Time::<bevy::time::Real>::new(start);
    // The first update only seats the clock; the second advances it.
    time.update_with_instant(start);
    time.update_with_instant(start + std::time::Duration::from_secs(10));
    app.insert_resource(time);
    // In wire order, each event to its handler, as the dispatch runs them.
    let dispatch = |app: &mut App, events: Vec<SessionEvent>| {
        for ev in events {
            let world = app.world_mut();
            match ev {
                SessionEvent::CombatLogBackdate { .. } => {
                    world.run_system_once_with(super::on_backdate, ev)
                }
                SessionEvent::SpellDamageLog(_) => {
                    world.run_system_once_with(super::on_spell_damage_log, ev)
                }
                SessionEvent::SpellHealLog(_) => {
                    world.run_system_once_with(super::on_spell_heal_log, ev)
                }
                other => panic!("unexpected {other:?}"),
            }
            .unwrap();
        }
    };
    let heal = SpellHealLog {
        target: ME,
        caster: ME,
        spell_id: HEAL,
        amount: 120,
        overheal: 0,
        absorbed: 0,
        crit: false,
    };
    let events = benilla_protocol::events::decode(ServerPacket::CombatLogBatch {
        entries: vec![
            (750, ServerPacket::SpellDamageLog(fireball_hit(0, 500))),
            (100, ServerPacket::SpellHealLog(heal)),
        ],
    });
    dispatch(&mut app, events);
    let times: Vec<(CombatLogEvent, u64)> = entries(&mut app)
        .iter()
        .map(|e| (e.event, e.time_ms))
        .collect();
    assert_eq!(
        times,
        [
            (CombatLogEvent::SpellDamage, 9_250),
            (CombatLogEvent::SpellHeal, 9_900),
        ]
    );
    dispatch(
        &mut app,
        vec![SessionEvent::SpellDamageLog(fireball_hit(0, 5))],
    );
    assert_eq!(entries(&mut app).last().map(|e| e.time_ms), Some(10_000));
}

/// #444: the centre text follows the unit Blizzard_CombatText names: in a vehicle a hit on the
/// vehicle raises it and one on the player does not; back out, the player's again; before any
/// call (`[0xca1380]` 0), none.
#[test]
fn centre_text_follows_the_combat_text_unit() {
    let swing = |victim: u64| AttackerState {
        attacker: if victim == ME { MOB } else { ME },
        victim,
        hit_info: hit_info::AFFECTS_VICTIM,
        damage: 9,
        overkill: 0,
        victim_state: 1,
        absorb: 0,
        resist: 0,
        blocked: 0,
        melee_spell_id: 0,
        school_mask: 1,
    };
    let mut app = rig();
    let hits = |app: &mut App| {
        run(app, move |log| {
            log.swing(&swing(ME));
            log.swing(&swing(MOB));
        });
        centre(app).len()
    };
    name_text_unit(&mut app, MOB);
    run(&mut app, move |log| log.swing(&swing(MOB)));
    assert_eq!(
        centre(&mut app),
        [("DAMAGE", vec![ScriptValue::Int(9)])],
        "a hit on the vehicle"
    );
    run(&mut app, move |log| log.swing(&swing(ME)));
    assert!(centre(&mut app).is_empty(), "the player's own is silent");
    name_text_unit(&mut app, ME);
    assert_eq!(hits(&mut app), 1, "back out, the player's hit alone");
    name_text_unit(&mut app, 0);
    assert_eq!(hits(&mut app), 0, "no unit named yet");
}

/// A player whose name record carries a realm fires as `name-realm`; one without keeps the bare
/// name (`0x74f720`, `0x74e319`).
#[test]
fn a_player_from_another_realm_logs_as_name_dash_realm() {
    let fire = |realm: &str| {
        let mut app = rig();
        app.insert_resource(Time::<bevy::time::Real>::default());
        let mut names = app
            .world_mut()
            .resource_mut::<crate::units::names::NameCache>();
        names.insert_player(ME, "Claude".into(), None);
        names.set_player_realm(ME, realm.into());
        run(&mut app, |log| log.unit_dead(ME));
        entries(&mut app)
            .into_iter()
            .map(|e| e.dest.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(fire("Outland"), [Some("Claude-Outland".to_string())]);
    assert_eq!(fire(""), [Some("Claude".to_string())]);
}

/// The death log's world step queues `UNIT_DIED` at its caller's step (`0x7561ed`).
#[test]
fn the_death_step_queues_its_entry() {
    let mut app = rig();
    super::unit_dead(app.world_mut(), ME);
    assert_eq!(events(&mut app), [CombatLogEvent::UnitDied]);
}

/// A dead passenger's seat exit runs the same death step (`0x748cf2`, `0x7561ed`), a living one's
/// none.
#[test]
fn a_dead_passengers_seat_exit_queues_its_death() {
    let mut app = rig();
    crate::player::death::seat_left_dead(app.world_mut(), ME);
    assert_eq!(events(&mut app), []);
    let me = app.world().resource::<GuidIndex>().0[&ME];
    let mut dead = unit(ObjectType::Player, 0);
    dead.0.merge(ObjectFields::from_pairs(&[(
        benilla_protocol::field::FIELD_UNIT_MAXHEALTH,
        100,
    )]));
    app.world_mut().entity_mut(me).insert(dead);
    crate::player::death::seat_left_dead(app.world_mut(), ME);
    assert_eq!(events(&mut app), [CombatLogEvent::UnitDied]);
}

/// A dead passenger's seat exit cries and stops its loop with its log (`0x756220`, `0x756227`); a
/// player with `PLAYER_FLAGS & 0x4000` stops the loop alone (`0x756218`).
#[test]
fn a_dead_passengers_seat_exit_cries() {
    use crate::sound::DeathSound;
    use benilla_protocol::field::{FIELD_PLAYER_FLAGS, FIELD_UNIT_MAXHEALTH};
    for (flags, cries) in [(0, true), (0x4000, false)] {
        let mut app = rig();
        app.add_message::<DeathSound>();
        let entity = app.world().resource::<GuidIndex>().0[&ME];
        let mut dead = unit(ObjectType::Player, 0);
        dead.0.merge(ObjectFields::from_pairs(&[
            (FIELD_UNIT_MAXHEALTH, 100),
            (FIELD_PLAYER_FLAGS, flags),
        ]));
        app.world_mut().entity_mut(entity).insert(dead);
        crate::player::death::seat_left_dead(app.world_mut(), ME);
        let mut sounds = app.world_mut().resource_mut::<Messages<DeathSound>>();
        let heard: Vec<_> = sounds.drain().collect();
        assert_eq!(heard, [DeathSound { entity, cries }]);
    }
}

/// An entry naming a creature whose record is not cached waits on it (`0x74f720` sets the mask)
/// and holds the entry behind it; the record's answer runs the callback (`0x74fe90`), which names
/// the entry and sends both (`0x74f910`), the pending cursor past them.
#[test]
fn a_waiting_name_holds_the_log_until_its_record_answers() {
    let mut app = rig();
    app.world_mut()
        .resource_mut::<crate::units::names::NameCache>()
        .insert_player(ME, "Claude".into(), None);
    let kobold = 0xF130_0006_0100_0002;
    run(&mut app, move |log| {
        log.swing(&AttackerState {
            attacker: ME,
            victim: kobold,
            hit_info: hit_info::AFFECTS_VICTIM,
            damage: 5,
            overkill: 0,
            victim_state: 1,
            absorb: 0,
            resist: 0,
            blocked: 0,
            melee_spell_id: 0,
            school_mask: 1,
        });
        log.unit_dead(ME);
    });
    let held = entries(&mut app);
    assert_eq!(held.len(), 2);
    let store = &app.world().resource::<super::CombatLog>().store;
    assert_eq!(store.pending(), Some(0), "the head waits");
    assert_eq!(store.waiting(0), 2, "on its dest's name");
    app.world_mut()
        .resource_mut::<crate::units::names::NameCache>()
        .insert_creature(
            0x601,
            Some(crate::units::names::CreatureRecord {
                name: "Kobold Vermin".into(),
                ..Default::default()
            }),
        );
    crate::units::names::run_waits_now(
        app.world_mut(),
        crate::units::names::NameKey::Creature(0x601),
    );
    let store = &app.world().resource::<super::CombatLog>().store;
    assert_eq!(store.pending(), None, "both sent");
    assert_eq!(
        store.get(0).and_then(|e| e.dest.name.clone()).as_deref(),
        Some("Kobold Vermin")
    );
}

/// A ready entry queued behind a waiting one shows its creature guids sanitized like every other
/// entry (`0x74d210`). 12340 skips the sanitize for it (`0x74ff40` returns before `0x74ff54` and
/// `0x74ff5f`, and the send loop sends it as is at `0x74fa25`), so its guid keeps the spawn
/// counter there; benilla sanitizes it at its build.
#[test]
fn an_entry_queued_behind_a_waiting_one_is_sanitized() {
    let mut app = rig();
    // `MOB`'s template (entry `0x45`) hides its spawn counter.
    app.world_mut()
        .resource_mut::<crate::units::names::NameCache>()
        .insert_creature(
            0x45,
            Some(crate::units::names::CreatureRecord {
                name: "Hidden".into(),
                type_flags: 0x4000,
                ..Default::default()
            }),
        );
    app.world_mut()
        .resource_mut::<crate::units::names::NameCache>()
        .insert_player(ME, "Claude".into(), None);
    let kobold = 0xF130_0006_0100_0002;
    let swing = |victim| AttackerState {
        attacker: ME,
        victim,
        hit_info: hit_info::AFFECTS_VICTIM,
        damage: 5,
        overkill: 0,
        victim_state: 1,
        absorb: 0,
        resist: 0,
        blocked: 0,
        melee_spell_id: 0,
        school_mask: 1,
    };
    run(&mut app, move |log| {
        log.swing(&swing(kobold));
        log.swing(&swing(MOB));
    });
    let held = entries(&mut app);
    assert_eq!(held.len(), 2);
    assert_eq!(
        app.world().resource::<super::CombatLog>().store.pending(),
        Some(0),
        "the kobold's entry waits"
    );
    assert_eq!(held[1].dest.guid, MOB & !0xff_ffff, "sanitized behind it");
}

/// A hunter pet, its pet number in the guid's entry slot.
const PET: u64 = 0xF140_0000_0100_0004;

/// A rig with the player named, the pet's record cached as `"Rex"` stamped 100, the pet streamed
/// under `stamp` when some, and the queries sent.
fn pet_rig(stamp: Option<u32>) -> (App, crossbeam_channel::Receiver<ClientCommand>) {
    let mut app = rig();
    let (tx, rx) = crossbeam_channel::unbounded();
    app.insert_resource(NetCommands(tx));
    let mut names = app.world_mut().resource_mut::<NameCache>();
    names.insert_player(ME, "Claude".into(), None);
    answer_pet(&mut names, "Rex", 100);
    if let Some(stamp) = stamp {
        let pet = app
            .world_mut()
            .spawn((Guid(PET), pet_store(stamp), Transform::default()))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(PET, pet);
    }
    (app, rx)
}

fn pet_store(stamp: u32) -> ObjectStore {
    use benilla_protocol::field;
    ObjectStore(
        ObjectFields::from_pairs(&[
            (field::FIELD_OBJECT_TYPE, 0x9),
            (FIELD_UNIT_HEALTH, 100),
            (field::FIELD_UNIT_PETNUMBER, 1),
            (field::FIELD_UNIT_PET_NAME_TIMESTAMP, stamp),
        ])
        .into_created(ObjectType::Unit),
    )
}

fn answer_pet(names: &mut NameCache, name: &str, stamp: u32) {
    names.insert_pet(1, name.into());
    names.set_pet_stamp(1, stamp);
}

/// Log a swing and return the newest entry's source and dest names.
fn pet_swing(app: &mut App, attacker: u64, victim: u64) -> (Option<String>, Option<String>) {
    run(app, move |log| {
        log.swing(&AttackerState {
            attacker,
            victim,
            hit_info: hit_info::AFFECTS_VICTIM,
            damage: 5,
            overkill: 0,
            victim_state: 1,
            absorb: 0,
            resist: 0,
            blocked: 0,
            melee_spell_id: 0,
            school_mask: 1,
        });
    });
    let last = entries(app).len() - 1;
    names_of(app, last)
}

fn names_of(app: &mut App, at: usize) -> (Option<String>, Option<String>) {
    let entry = entries(app).swap_remove(at);
    (entry.source.name, entry.dest.name)
}

fn pet_queries(rx: &crossbeam_channel::Receiver<ClientCommand>) -> usize {
    rx.try_iter()
        .filter(|c| {
            matches!(
                c,
                ClientCommand::PetNameQuery {
                    pet_number: 1,
                    guid: PET
                }
            )
        })
        .count()
}

/// The answer to the pet's query, its record's callbacks run.
fn pet_answers(app: &mut App, name: &str, stamp: u32) {
    answer_pet(
        &mut app.world_mut().resource_mut::<NameCache>(),
        name,
        stamp,
    );
    crate::units::names::run_waits_now(app.world_mut(), NameKey::Pet(1));
}

fn named(name: &str) -> Option<String> {
    Some(name.to_string())
}

/// A held pet whose `UNIT_FIELD_PET_NAME_TIMESTAMP` is the record's is named at once, by a first
/// ask (`0x74f7f3`).
#[test]
fn a_pet_record_of_the_units_timestamp_names_the_entry() {
    let (mut app, rx) = pet_rig(Some(100));
    assert_eq!(
        pet_swing(&mut app, ME, PET),
        (named("Claude"), named("Rex"))
    );
    assert_eq!(pet_queries(&rx), 0);
}

/// A renamed pet's record is dropped and asked once, however many reads find it stale, and the
/// entries wait on the answer (`0x74f7fb`-`0x74f823`); one already logged keeps the old name
/// (`0x74f400`).
#[test]
fn a_renamed_pets_entry_waits_for_the_new_name() {
    let (mut app, rx) = pet_rig(Some(100));
    pet_swing(&mut app, ME, PET);
    let pet = app.world().resource::<GuidIndex>().0[&PET];
    app.world_mut().entity_mut(pet).insert(pet_store(200));

    assert_eq!(pet_swing(&mut app, PET, PET), (None, None));
    assert_eq!(pet_swing(&mut app, ME, PET).1, None);
    assert_eq!(pet_queries(&rx), 1);

    pet_answers(&mut app, "Fang", 200);
    assert_eq!(names_of(&mut app, 0).1, named("Rex"));
    assert_eq!(names_of(&mut app, 1), (named("Fang"), named("Fang")));
    assert_eq!(names_of(&mut app, 2).1, named("Fang"));
    assert_eq!(pet_queries(&rx), 0);
}

/// With no unit held, a first ask takes no cached name and asks again, and the answer's callback
/// takes it (`0x74f7de`).
#[test]
fn an_unheld_pet_is_asked_again_and_the_callback_names_it() {
    let (mut app, rx) = pet_rig(None);
    assert_eq!(pet_swing(&mut app, ME, PET).1, None);
    assert_eq!(pet_queries(&rx), 1);
    pet_answers(&mut app, "Rex", 100);
    assert_eq!(names_of(&mut app, 0).1, named("Rex"));
    assert_eq!(pet_queries(&rx), 0);
}

/// A callback's read of an answer older than the held pet's timestamp names nothing, drops the
/// record and asks nothing (`0x74f7f9`, `0x74f823` with no callback), for each entry waiting.
#[test]
fn a_callback_finding_the_record_stale_leaves_the_name_unknown() {
    let (mut app, rx) = pet_rig(Some(200));
    pet_swing(&mut app, ME, PET);
    pet_swing(&mut app, ME, PET);
    assert_eq!(pet_queries(&rx), 1);

    pet_answers(&mut app, "Rex", 100);
    assert_eq!(names_of(&mut app, 0).1, None);
    assert_eq!(names_of(&mut app, 1).1, None);
    assert_eq!(
        app.world().resource::<super::CombatLog>().store.pending(),
        None,
        "both sent"
    );
    assert_eq!(app.world().resource::<NameCache>().cached_pet(1), None);
    assert_eq!(pet_queries(&rx), 0);
}

/// A re-ask answered with no name leaves no record, so the next read asks again (`0x635365`).
#[test]
fn a_denied_re_ask_is_asked_again_by_the_next_read() {
    let (mut app, rx) = pet_rig(None);
    pet_swing(&mut app, ME, PET);
    pet_answers(&mut app, "", 0);
    assert_eq!(pet_queries(&rx), 1);
    assert_eq!(pet_swing(&mut app, ME, PET).1, None);
    assert_eq!(pet_queries(&rx), 1);
}

/// Whether `f`'s producers reddened MOB's plate: their VM writes applied to a VM holding it.
fn reddens(f: impl FnOnce(&mut Log) + Send + Sync + 'static) -> bool {
    let mut app = rig();
    let mut script = benilla_ui::script::UiScript::new().unwrap();
    crate::units::vplates::test_plate::bind(&mut script, MOB);
    run(&mut app, f);
    crate::ui_host::script::live::UiEvents::run_steps(app.world_mut());
    app.world_mut()
        .resource_mut::<crate::ui_host::script::live::UiEvents>()
        .apply_writes(&mut script);
    crate::units::vplates::test_plate::red(&script)
}

/// The environmental entry reddens the victim's plate (`0x75118e`), and the spell-damage entry,
/// behind both the direct and the periodic log, on a landed hit alone (`0x751c94`-`0x751cc2`); a
/// swing reaches the plate only through the health field.
#[test]
fn a_hit_reddens_its_units_plate_through_its_entry() {
    use benilla_protocol::messages::EnvironmentalDamageLog;
    assert!(reddens(|log| log.environmental(&EnvironmentalDamageLog {
        victim: MOB,
        damage_type: 5,
        damage: 12,
        absorb: 0,
        resist: 0,
    })));
    // Any type: the feedback runs ahead of the school read (`0x75118e`, `0x7511b2`).
    assert!(reddens(|log| log.environmental(&EnvironmentalDamageLog {
        victim: MOB,
        damage_type: 6,
        damage: 12,
        absorb: 0,
        resist: 0,
    })));
    assert!(reddens(|log| log.periodic_aura_log(&tick(false))));
    assert!(reddens(|log| log.spell_damage_log(&fireball_hit(0, 40))));
    assert!(!reddens(|log| log.spell_damage_log(&SpellDamageLog {
        absorbed: 50,
        ..fireball_hit(0, 0)
    })));
    assert!(!reddens(|log| log.swing(&AttackerState {
        attacker: ME,
        victim: MOB,
        hit_info: hit_info::AFFECTS_VICTIM,
        damage: 20,
        overkill: 0,
        victim_state: 1,
        absorb: 0,
        resist: 0,
        blocked: 0,
        melee_spell_id: 0,
        school_mask: 1,
    })));
}
