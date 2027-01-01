use std::collections::HashMap;

use benilla_formats::{SpellCatalog, SpellDisplay, SummonPropertiesCatalog};
use benilla_protocol::ObjectFields;

use crate::windows::action::toggle::ActiveUnit;

use super::*;

/// A slot-5 summon row and a guardian row.
const COMPANION_ROW: u32 = 41;
const GUARDIAN_ROW: u32 = 61;

fn summons() -> SummonPropertiesCatalog {
    SummonPropertiesCatalog::from_slots([(COMPANION_ROW, 5), (GUARDIAN_ROW, 1)])
}

fn critter(name: &str, creature: i32) -> SpellDisplay {
    SpellDisplay {
        name: name.into(),
        effects: [28, 0, 0],
        effect_misc_value: [creature, 0, 0],
        effect_misc_value_b: [COMPANION_ROW as i32, 0, 0],
        icon: Some(format!("Icon_{name}")),
        ..SpellDisplay::default()
    }
}

fn mount(name: &str, creature: i32) -> SpellDisplay {
    SpellDisplay {
        name: name.into(),
        effects: [6, 6, 0],
        effect_apply_aura: [SPELL_AURA_MOUNTED, 32, 0],
        effect_misc_value: [creature, 0, 0],
        icon: Some(format!("Icon_{name}")),
        ..SpellDisplay::default()
    }
}

/// Two critters, two mounts, a guardian summon, a hidden companion and a plain spell.
fn displays() -> HashMap<u32, SpellDisplay> {
    let guardian = SpellDisplay {
        effects: [28, 0, 0],
        effect_misc_value: [900, 0, 0],
        effect_misc_value_b: [GUARDIAN_ROW as i32, 0, 0],
        ..SpellDisplay::default()
    };
    let hidden = SpellDisplay {
        attributes: 0x80,
        ..critter("Hidden", 950)
    };
    HashMap::from([
        (10, critter("Zebra Cat", 700)),
        (11, critter("Ant", 701)),
        (20, mount("Yak", 800)),
        (21, mount("Bear", 801)),
        (30, guardian),
        (31, hidden),
        (133, SpellDisplay::default()),
    ])
}

fn catalog() -> SpellCatalog {
    SpellCatalog::from_displays(displays())
}

fn known() -> Vec<u32> {
    vec![10, 11, 20, 21, 30, 31, 133]
}

/// The cached records: every companion creature but `pending`.
fn names_with(pending: Option<u32>) -> NameCache {
    let mut names = NameCache::default();
    for (entry, name) in [
        (700, "Zebra Cat"),
        (701, "ant"),
        (800, "Yak"),
        (801, "Bear"),
    ] {
        if Some(entry) == pending {
            continue;
        }
        names.insert_creature(
            entry,
            Some(crate::units::names::CreatureRecord {
                name: name.into(),
                ..Default::default()
            }),
        );
    }
    names
}

fn commands() -> NetCommands {
    NetCommands(crossbeam_channel::unbounded().0)
}

/// The login's adds over `known()`, with `pending`'s record still asked; the events they fired.
fn init(pending: Option<u32>) -> (CompanionLists, Vec<&'static str>) {
    let (catalog, summons, names, commands) =
        (catalog(), summons(), names_with(pending), commands());
    let mut ui = UiEvents::default();
    let mut lists = CompanionLists::default();
    let mut cx = CompanionCx {
        catalog: &catalog,
        summons: &summons,
        names: &names,
        name_waits: None,
        commands: &commands,
        ui: &mut ui,
    };
    // The init's adds without a line (`0x6e7fc5`), then its one update (`0x6e7fe3`).
    for id in known() {
        add_known(&mut lists, id, false, None, &mut cx);
    }
    cx.update(&mut lists, None);
    (lists, ui.names())
}

/// `0x5426a5` files a summon into a slot-5 row as a critter and a `MOUNTED` spell as a mount; a guardian summon, a `0x80` spell and a plain spell join neither. With every record cached the login's update sorts each list by name, case-insensitively (`0x53c7c0`), and fires `COMPANION_UPDATE` once (`0x53cec0`).
#[test]
fn the_lists_take_companions_alone_and_sort_by_creature_name() {
    let (lists, fired) = init(None);
    assert_eq!(
        lists.list(CompanionType::Critter),
        [11, 10],
        "ant before Zebra Cat"
    );
    assert_eq!(
        lists.list(CompanionType::Mount),
        [21, 20],
        "Bear before Yak"
    );
    assert_eq!(fired, ["COMPANION_UPDATE"]);
}

/// The update does not sort while a record is pending: the lists keep add order and nothing fires; the answer's callback then sorts and fires `COMPANION_UPDATE` (`0x53ebc0`).
#[test]
fn a_pending_record_holds_the_sort_until_its_answer() {
    let (mut lists, fired) = init(Some(801));
    assert_eq!(lists.list(CompanionType::Critter), [10, 11]);
    assert_eq!(lists.list(CompanionType::Mount), [20, 21]);
    assert!(fired.is_empty(), "{fired:?}");
    let (catalog, summons, names, commands) =
        (catalog(), summons(), names_with(Some(801)), commands());
    let mut ui = UiEvents::default();
    let mut cx = CompanionCx {
        catalog: &catalog,
        summons: &summons,
        names: &names,
        name_waits: None,
        commands: &commands,
        ui: &mut ui,
    };
    record_answered(&mut lists, 801, Some("Bear"), &mut cx);
    assert_eq!(
        lists.list(CompanionType::Mount),
        [21, 20],
        "the answer's name sorts"
    );
    assert_eq!(ui.names(), ["COMPANION_UPDATE"]);
}

/// A live learn with its record cached shows the learn line, then the update's `COMPANION_UPDATE`, then `COMPANION_LEARNED` (`0x5427be`); with the record asked it waits for the answer, which runs the same three, the last two after the line's listeners (`0x53ebc0`). An unlearn updates and fires `COMPANION_UNLEARNED` (`0x53fad0`).
#[test]
fn a_live_learn_and_unlearn_fire_from_their_handlers() {
    let (catalog, summons, commands) = (catalog(), summons(), commands());
    let names = names_with(Some(700));
    let mut lists = CompanionLists::default();
    let mut ui = UiEvents::default();
    let mut cx = CompanionCx {
        catalog: &catalog,
        summons: &summons,
        names: &names,
        name_waits: None,
        commands: &commands,
        ui: &mut ui,
    };
    assert_eq!(
        add_known(&mut lists, 11, true, None, &mut cx),
        Some(crate::windows::tutorial::id::COMPANION_CRITTER)
    );
    assert_eq!(
        cx.ui.names(),
        ["<world>", "COMPANION_UPDATE", "COMPANION_LEARNED"]
    );
    let mut ui = UiEvents::default();
    cx.ui = &mut ui;
    let _ = add_known(&mut lists, 10, true, None, &mut cx);
    assert!(cx.ui.is_empty(), "the record is asked first");
    record_answered(&mut lists, 700, Some("Zebra Cat"), &mut cx);
    // The answer's line, then its update and `COMPANION_LEARNED` as a step after the line's listeners (`0x5427be`).
    assert_eq!(cx.ui.names(), ["<world>", "<world>"]);
    assert_eq!(lists.list(CompanionType::Critter), [11, 10]);
    let mut ui = UiEvents::default();
    cx.ui = &mut ui;
    remove_known(&mut lists, 11, &mut cx);
    remove_known(&mut lists, 133, &mut cx);
    assert_eq!(cx.ui.names(), ["COMPANION_UPDATE", "COMPANION_UNLEARNED"]);
    assert_eq!(lists.list(CompanionType::Critter), [10]);
}

/// Each record callback ends with its `COMPANION_LEARNED` (`0x53ec20`) before the next one on the same entry runs: the later callback is a step after that signal's listeners.
#[test]
fn a_learns_later_callbacks_wait_for_its_signal() {
    let mut world = World::new();
    let mut spells = Spells::empty_for_tests();
    spells.catalog = catalog();
    world.insert_resource(spells);
    world.insert_resource(SummonSlots(summons()));
    world.insert_resource(names_with(None));
    world.insert_resource(commands());
    world.init_resource::<UiEvents>();
    world.insert_resource(CompanionLists {
        lists: [vec![10], Vec::new()],
        pending: vec![(700, false)],
        ..CompanionLists::default()
    });
    learned_after_line(&mut world, 700, "Zebra Cat".into());
    assert_eq!(
        world.resource::<UiEvents>().names(),
        ["COMPANION_LEARNED", "<world>"]
    );
    assert_eq!(
        world.resource::<CompanionLists>().pending,
        [(700, false)],
        "the later callback waits for the signal's listeners"
    );
    crate::ui_host::script::live::fire_handler_events(&mut world);
    assert!(world.resource::<CompanionLists>().pending.is_empty());
}

fn critter_guid(entry: u32) -> u64 {
    0xF130_0000_0000_0000 | (u64::from(entry) << 24) | 0x42
}

fn self_store(critter: Option<u64>, mount_display: u32, charmed_by: u64) -> ObjectStore {
    let critter = critter.unwrap_or(0);
    ObjectStore(ObjectFields::from_pairs(&[
        (
            benilla_protocol::field::FIELD_UNIT_CHARMEDBY,
            charmed_by as u32,
        ),
        (
            benilla_protocol::field::FIELD_UNIT_CHARMEDBY + 1,
            (charmed_by >> 32) as u32,
        ),
        (benilla_protocol::field::FIELD_UNIT_CRITTER, critter as u32),
        (
            benilla_protocol::field::FIELD_UNIT_CRITTER + 1,
            (critter >> 32) as u32,
        ),
        (
            benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID,
            mount_display,
        ),
    ]))
}

/// The critter out is the one whose guid's entry bits name the spell's creature (`0x802dcc`); a
/// mount is up by its own aura or another `MOUNTED` aura riding the same creature.
#[test]
fn the_active_flag_reads_the_critter_guid_and_the_mount_auras() {
    let store = self_store(Some(critter_guid(700)), 0, 0);
    // Spell 22: another spell riding the Yak's creature, as a mount item's spell does.
    let mut displays = displays();
    displays.insert(22, mount("Yak (item)", 800));
    let catalog = SpellCatalog::from_displays(displays);
    let auras = UnitAuras::of(1, &[(0, 22, 0)]);
    let name_of = |_: u32| None;
    let active = |spell_id: u32| {
        companion_view(
            spell_id,
            &catalog,
            &summons(),
            &name_of,
            Some(ActiveUnit::player(&store.0, Some(&auras), None)),
        )
        .is_some_and(|c| c.active)
    };
    assert_eq!([10, 11, 20, 21].map(active), [true, false, true, false]);
    let view = companion_view(10, &catalog, &summons(), &name_of, None).unwrap();
    assert_eq!(
        (
            view.creature_id,
            view.name,
            view.icon.as_deref(),
            view.active
        ),
        (700, None, Some("Icon_Zebra Cat"), false)
    );
}

/// `GetCompanionInfo`'s active flag is the click paths' test (`0x53e3d3` -> `0x802cb0`): a mount whose `EffectMiscValueB[0]` names a slot-5 row answers from the critter through a `SUMMON` in its second effect (`0x802d20`, `0x802d7d`, `0x802dcc`), ahead of its auras, and a summon of the vehicle we created and sit in is active (`0x802d4e`).
#[test]
fn the_active_flag_walks_the_three_effects_ahead_of_the_auras() {
    let riding_summoner = SpellDisplay {
        effects: [6, 28, 0],
        effect_misc_value: [800, 700, 0],
        effect_misc_value_b: [COMPANION_ROW as i32, 0, 0],
        ..mount("Howdah", 800)
    };
    let catalog = SpellCatalog::from_displays(HashMap::from([(40, riding_summoner)]));
    let auras = UnitAuras::of(1, &[(0, 40, 0)]);
    let name_of = |_: u32| None;
    let active = |critter: Option<u64>, vehicle: Option<u32>| {
        let store = self_store(critter, 0, 0);
        companion_view(
            40,
            &catalog,
            &summons(),
            &name_of,
            Some(ActiveUnit::player(&store.0, Some(&auras), vehicle)),
        )
        .unwrap()
        .active
    };
    assert!(active(Some(critter_guid(700)), None));
    assert!(
        !active(Some(critter_guid(701)), None),
        "the mount aura is up, yet the critter answers"
    );
    assert!(!active(None, None));
    assert!(active(None, Some(700)), "our own vehicle of that creature");
}

/// The aura cancel (`0x802f80`): the critter out goes home by `CMSG_DISMISS_CRITTER` with its guid,
/// a mount by `CMSG_CANCEL_AURA`, and a charmed player sends nothing.
#[test]
fn a_dismissal_sends_the_critter_home_or_cancels_the_mount() {
    let cat = catalog();
    let out = critter_guid(700);
    let store = self_store(Some(out), 0, 0);
    let sends = dismiss(10, &cat, &summons(), &store, None);
    assert!(
        matches!(sends.as_slice(), [ClientCommand::DismissCritter { guid }] if *guid == out),
        "{sends:?}"
    );
    assert!(
        dismiss(11, &cat, &summons(), &store, None).is_empty(),
        "another critter is not out"
    );

    let mounted = self_store(None, 1234, 0);
    let auras = UnitAuras::of(1, &[(0, 20, 0)]);
    let sends = dismiss(20, &cat, &summons(), &mounted, Some(&auras));
    assert!(
        matches!(
            sends.as_slice(),
            [ClientCommand::CancelAura { spell_id: 20 }]
        ),
        "{sends:?}"
    );

    let charmed = self_store(Some(out), 0, 0xF130_0000_0000_0099);
    assert!(dismiss(10, &cat, &summons(), &charmed, None).is_empty());
}

/// The critter walk covers all three effects (`0x802fe0`-`0x803088`): each `SUMMON` effect (`0x802fe0`) whose `EffectMiscValue[i]` is the critter guid's entry (`0x803031`) sends `CMSG_DISMISS_CRITTER` (`0x80306b`), once per effect, while the slot-5 row is always `EffectMiscValueB[0]`'s (`0x802fed`).
#[test]
fn the_critter_dismiss_walks_all_three_effects() {
    let spell = |effects: [u32; 3], creatures: [i32; 3], rows: [i32; 3]| SpellDisplay {
        effects,
        effect_misc_value: creatures,
        effect_misc_value_b: rows,
        ..SpellDisplay::default()
    };
    let (row, other) = (COMPANION_ROW as i32, GUARDIAN_ROW as i32);
    let cat = SpellCatalog::from_displays(HashMap::from([
        // The summon in the second and in the third effect.
        (1, spell([3, 28, 0], [0, 700, 0], [row, 0, 0])),
        (2, spell([3, 0, 28], [0, 0, 700], [row, 0, 0])),
        // Two summons of the critter out: one send each.
        (3, spell([28, 28, 0], [700, 700, 0], [row, 0, 0])),
        // The row is read from the first effect alone, whichever effect summons.
        (4, spell([3, 28, 0], [0, 700, 0], [other, row, 0])),
        (5, spell([3, 28, 0], [0, 700, 0], [row, other, 0])),
        // Another creature's summon beside the one out.
        (6, spell([28, 28, 0], [701, 700, 0], [row, 0, 0])),
    ]));
    let out = critter_guid(700);
    let store = self_store(Some(out), 0, 0);
    let dismissals = |id: u32| {
        let sends = dismiss(id, &cat, &summons(), &store, None);
        assert!(
            sends
                .iter()
                .all(|c| matches!(c, ClientCommand::DismissCritter { guid } if *guid == out)),
            "{sends:?}"
        );
        sends.len()
    };
    assert_eq!([1, 2, 3, 4, 5, 6].map(dismissals), [1, 1, 2, 0, 1, 1]);
}

/// The cancel's aura-effect gate reads the three `Effect` ids, never the aura names (`0x80308f` -> `0x7fdf20`, the table at `0x76be40`): 6, 35, 65, 119, 128, 129 and 143 go on to `CMSG_CANCEL_AURA` (`0x803458`), every other id ends it (`0x803099`).
#[test]
fn the_cancel_gate_reads_the_effect_ids() {
    let spell = |effects: [u32; 3], auras: [u32; 3]| SpellDisplay {
        effects,
        effect_apply_aura: auras,
        ..SpellDisplay::default()
    };
    let mut displays: HashMap<u32, SpellDisplay> = HashMap::new();
    // A persistent area aura naming an aura; an apply-aura effect naming none; no effect at all.
    displays.insert(1, spell([27, 0, 0], [3, 0, 0]));
    displays.insert(2, spell([0, 6, 0], [0, 0, 0]));
    displays.insert(3, spell([0, 0, 0], [0, 0, 0]));
    const UNIT_AURA: [u32; 7] = [6, 35, 65, 119, 128, 129, 143];
    for id in 4..=150 {
        displays.insert(1000 + id, spell([0, 0, id], [0, 0, 4]));
    }
    let cat = SpellCatalog::from_displays(displays);
    let store = self_store(None, 0, 0);
    let cancels = |id: u32| {
        let sends = dismiss(id, &cat, &summons(), &store, None);
        match sends.as_slice() {
            [] => false,
            [ClientCommand::CancelAura { spell_id }] if *spell_id == id => true,
            other => panic!("{other:?}"),
        }
    };
    assert!(!cancels(1), "an aura name under effect 27");
    assert!(cancels(2), "effect 6 with no aura name");
    assert!(!cancels(3));
    for id in 4..=150 {
        assert_eq!(cancels(1000 + id), UNIT_AURA.contains(&id), "effect {id}");
    }
}

/// A mount ridden through another spell of the same creature cancels that spell's aura
/// (`0x8030bc`).
#[test]
fn a_mount_ridden_through_another_spell_cancels_that_one() {
    let mut displays: HashMap<u32, SpellDisplay> = HashMap::new();
    displays.insert(20, mount("Yak", 800));
    displays.insert(22, mount("Yak (item)", 800));
    let cat = SpellCatalog::from_displays(displays);
    let mounted = self_store(None, 1234, 0);
    let auras = UnitAuras::of(1, &[(0, 22, 0)]);
    let sends = dismiss(20, &cat, &summons(), &mounted, Some(&auras));
    assert!(
        matches!(
            sends.as_slice(),
            [ClientCommand::CancelAura { spell_id: 22 }]
        ),
        "{sends:?}"
    );
}
