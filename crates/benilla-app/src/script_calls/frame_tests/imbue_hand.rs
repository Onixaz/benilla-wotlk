//! Which worn item a spell with `Attributes & 0x200` (a weapon imbue, a fishing lure) goes out at (`0x80c95a`-`0x80cb40`), pressed through the Lua verbs and read off the packet sent.

use benilla_formats::SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY as TEMP;
use benilla_protocol::{field as f, messages::UseItemTarget, ObjectFields};

use super::*;

const MAIN: u64 = 0x4000_0000_0000_0a15;
const OFF: u64 = 0x4000_0000_0000_0a16;
/// The `SpellItemEnchantment` id the pressed spell puts on, and two others.
const OURS: u32 = 283;
const OTHER: u32 = 3021;
const THIRD: u32 = 3022;
/// Item classes and subclasses: a one-hand axe, a fishing pole, a shield.
const AXE: (u8, u8) = (2, 0);
const POLE: (u8, u8) = (2, 20);
const SHIELD: (u8, u8) = (4, 6);

/// A worn item as its create block and its `Item.dbc` row give it.
#[derive(Clone, Copy)]
struct Worn {
    kind: (u8, u8),
    enchant: u32,
    duration: u32,
    flags: u32,
    owner: u64,
    created: u32,
    template_flags: u32,
    streamed: bool,
}

const BARE: Worn = Worn {
    kind: AXE,
    enchant: 0,
    duration: 0,
    flags: 1,
    owner: ME,
    created: 0,
    template_flags: 0,
    streamed: true,
};

fn with(enchant: u32, duration: u32) -> Worn {
    Worn {
        enchant,
        duration,
        ..BARE
    }
}

fn a(kind: (u8, u8)) -> Worn {
    Worn { kind, ..BARE }
}

/// Bound and still in its trade window.
fn tradeable(worn: Worn) -> Worn {
    Worn {
        flags: 0x101,
        ..worn
    }
}

/// The imbue's row: effect 54 first, any one-hand axe.
fn imbue() -> SpellDisplay {
    SpellDisplay {
        targets: 0x10,
        attributes: 0x0005_0200,
        effects: [TEMP, 0, 0],
        effect_misc_value: [OURS as i32, 0, 0],
        equipped_item_class: 2,
        equipped_item_subclass_mask: 1,
        ..Default::default()
    }
}

/// What a press did: the item its packet names, the refusal it raised and the trade-window question.
#[derive(Debug, Default, PartialEq)]
struct Did {
    at: Option<u64>,
    refused: Option<u8>,
    asked: Option<String>,
}

fn at(guid: u64) -> Did {
    Did {
        at: Some(guid),
        ..Default::default()
    }
}

fn empty_hand() -> Did {
    Did {
        refused: Some(crate::spell::cast_target::ERR_MAINHAND_EMPTY),
        ..Default::default()
    }
}

struct Hands(Rig);

impl Hands {
    fn new() -> Option<Self> {
        let mut rig = Rig::new(&[Step::InputPass, Step::Tick])?;
        rig.water_in_the_backpack();
        rig.app
            .world_mut()
            .insert_resource(crate::entities::ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(Default::default()),
            ));
        rig.lua(
            r#"local f = CreateFrame("Frame")
            f:RegisterEvent("END_BOUND_TRADEABLE")
            f:SetScript("OnEvent", function(_, _, which) ASKED = which end)"#,
        );
        rig.app
            .world_mut()
            .init_resource::<crate::ui_action::RefusalsSeen>();
        Some(Self(rig))
    }

    /// Bolt, Drink (the bag item's use) and Claw (the pet's) with `row`'s target, effect and equipment columns; Claw is cast by the client as the pet (`0x5d4407`).
    fn spell(&mut self, row: SpellDisplay) {
        self.spell_of(&row);
    }

    fn spell_of(&mut self, row: &SpellDisplay) {
        let world = self.0.app.world_mut();
        let mut spells = world.resource_mut::<crate::ui_action::Spells>();
        let named = |name: &str| SpellDisplay {
            name: name.into(),
            targets: row.targets,
            attributes: row.attributes,
            effects: row.effects,
            effect_misc_value: row.effect_misc_value,
            equipped_item_class: row.equipped_item_class,
            equipped_item_subclass_mask: row.equipped_item_subclass_mask,
            equipped_item_inventory_type_mask: row.equipped_item_inventory_type_mask,
            ..Default::default()
        };
        spells.catalog = SpellCatalog::from_displays(HashMap::from([
            (BOLT, named("Bolt")),
            (DRINK, named("Drink")),
            (
                CLAW,
                SpellDisplay {
                    attributes_ex4: 0x20,
                    ..named("Claw")
                },
            ),
        ]));
    }

    /// The player's slots 15 and 16 and the objects behind them, as the server streams them.
    fn wear(&mut self, main: Option<Worn>, off: Option<Worn>) {
        let world = self.0.app.world_mut();
        let mut mine = vec![
            (f::FIELD_OBJECT_GUID, ME as u32),
            (f::FIELD_OBJECT_TYPE, 0x19),
            (f::FIELD_UNIT_HEALTH, 100),
            (f::FIELD_UNIT_MAXHEALTH, 100),
            (f::FIELD_UNIT_FLAGS, 0x8),
            (f::FIELD_PLAYER_PACK_SLOT_1, WATER_GUID as u32),
            (f::FIELD_PLAYER_PACK_SLOT_1 + 1, (WATER_GUID >> 32) as u32),
        ];
        for (slot, guid, entry, worn) in [(15, MAIN, 7001, main), (16, OFF, 7002, off)] {
            if let Some(old) = world.resource_mut::<GuidIndex>().0.remove(&guid) {
                world.despawn(old);
            }
            let Some(worn) = worn else { continue };
            let field = f::player_inv_slot_field(slot);
            mine.extend([(field, guid as u32), (field + 1, (guid >> 32) as u32)]);
            world
                .resource_mut::<crate::entities::ItemDisplays>()
                .item_dbc
                .insert(
                    entry,
                    benilla_formats::ItemDbcRow {
                        class: worn.kind.0,
                        subclass: worn.kind.1,
                        ..Default::default()
                    },
                );
            let mut template = crate::items::test_template("Worn");
            template.flags = worn.template_flags;
            template.class = worn.kind.0.into();
            template.subclass = worn.kind.1.into();
            world
                .resource_mut::<crate::items::Items>()
                .insert_template(entry, Some(template));
            if !worn.streamed {
                continue;
            }
            let temp = f::item_enchant_field(1).expect("the temporary enchant's slot");
            let fields = ObjectFields::from_pairs(&[
                (f::FIELD_OBJECT_GUID, guid as u32),
                (f::FIELD_OBJECT_GUID + 1, (guid >> 32) as u32),
                (f::FIELD_OBJECT_TYPE, 0x3),
                (f::FIELD_OBJECT_ENTRY, entry),
                (f::FIELD_ITEM_OWNER, worn.owner as u32),
                (f::FIELD_ITEM_OWNER + 1, (worn.owner >> 32) as u32),
                (f::FIELD_ITEM_FLAGS, worn.flags),
                (f::FIELD_ITEM_CREATE_PLAYED_TIME, worn.created),
                (temp, worn.enchant),
                (temp + 1, worn.duration),
            ]);
            crate::net::handlers::dispatch(
                world,
                vec![benilla_protocol::SessionEvent::ItemCreate {
                    guid,
                    container: false,
                    fields,
                }],
            );
        }
        let me = world.resource::<GuidIndex>().0[&ME];
        world
            .entity_mut(me)
            .insert(ObjectStore(ObjectFields::from_pairs(&mine)));
    }

    /// `SpellItemEnchantment.dbc` as `(id, Flags)`.
    fn enchant_rows(&mut self, flags: HashMap<u32, u32>) {
        let rows =
            benilla_formats::EnchantCatalog::from_rows(HashMap::new(), HashMap::new(), flags);
        let enchants = crate::items::Enchants(rows, Default::default());
        self.0.app.world_mut().insert_resource(enchants);
    }

    /// Run `call` as a script's own line and say what it did.
    fn run(&mut self, call: &str) -> Did {
        self.0.settle();
        self.0.sent();
        crate::ui_action::take_refusals(self.0.app.world_mut());
        self.0.lua(&format!("ASKED = nil {call}"));
        self.did()
    }

    fn did(&mut self) -> Did {
        let at = self.0.sent().iter().find_map(|c| match c {
            ClientCommand::CastSpellItem {
                spell_id: BOLT,
                item_guid,
                ..
            } => Some(*item_guid),
            ClientCommand::UseItem {
                spell_id: DRINK,
                item_guid: WATER_GUID,
                target: UseItemTarget::Item(guid),
                ..
            } => Some(*guid),
            _ => None,
        });
        let world = self.0.app.world_mut();
        assert!(!world.resource::<crate::spell::SpellTargeting>().active());
        let refused = crate::ui_action::take_refusals(world).pop();
        Did {
            at,
            refused: refused.map(|fail| fail.reason),
            asked: self.0.vm().eval("return ASKED").unwrap(),
        }
    }

    fn cast(&mut self, main: Option<Worn>, off: Option<Worn>) -> Did {
        self.wear(main, off);
        self.run("CastSpellByName('Bolt')")
    }
}

macro_rules! hands_or_skip {
    () => {
        match Hands::new() {
            Some(hands) => hands,
            None => {
                eprintln!("skipped: this build carries no system names");
                return;
            }
        }
    };
}

/// The same imbue twice on two bare weapons: the main hand first (`0x80ca4c`), and the off hand once the main hand's enchant has arrived (`0x80ca54`).
#[test]
fn an_imbue_cast_twice_covers_both_weapons() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    assert_eq!(h.cast(Some(BARE), Some(BARE)), at(MAIN));
    assert_eq!(h.cast(Some(with(OURS, 1_800_000)), Some(BARE)), at(OFF));
}

/// A bare hand goes before one with an enchant, whichever enchant that is (`0x80ca4c`, `0x80ca54`).
#[test]
fn an_imbue_takes_a_bare_hand_before_an_enchanted_one() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    assert_eq!(h.cast(Some(with(OTHER, 9)), Some(BARE)), at(OFF));
    assert_eq!(h.cast(Some(BARE), Some(with(OURS, 9))), at(MAIN));
}

/// This enchant on both hands: the off hand only where the main hand's duration is greater, signed (`0x80ca81`-`0x80ca85`).
#[test]
fn an_imbue_on_both_hands_refreshes_the_one_with_less_time() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    for (main, off, want) in [
        (600_001, 600_000, OFF),
        (600_000, 600_000, MAIN),
        (600_000, 600_001, MAIN),
        (0x8000_0000, 1, MAIN),
        (1, 0x8000_0000, OFF),
    ] {
        assert_eq!(
            h.cast(Some(with(OURS, main)), Some(with(OURS, off))),
            at(want),
            "main {main:#x}, off {off:#x}"
        );
    }
}

/// One hand with this enchant and the other with another: the one with this, however long it has (`0x80ca63`, `0x80ca91`).
#[test]
fn an_imbue_refreshes_the_hand_that_has_it() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    assert_eq!(h.cast(Some(with(OURS, 90)), Some(with(OTHER, 1))), at(MAIN));
    assert_eq!(h.cast(Some(with(OTHER, 1)), Some(with(OURS, 90))), at(OFF));
}

/// The time the pick compares is the item's own field: `SMSG_ITEM_ENCHANT_TIME_UPDATE` writes the countdown alone (`0x7070f9`) and moves no pick (`0x5e82b0`).
#[test]
fn a_running_enchant_timer_does_not_move_the_pick() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    h.wear(Some(with(OURS, 10)), Some(with(OURS, 20)));
    let time = |item_guid, seconds| benilla_protocol::SessionEvent::ItemEnchantTime {
        item_guid,
        slot: 1,
        seconds,
    };
    crate::net::handlers::dispatch(h.0.app.world_mut(), vec![time(MAIN, 1800), time(OFF, 30)]);
    let item = h.0.app.world().resource::<GuidIndex>().0[&MAIN];
    let timer = h.0.app.world().get::<crate::items::Countdowns>(item);
    assert!(
        timer.and_then(|t| t.enchant_remaining_ms(1)).is_some(),
        "the countdown runs"
    );
    assert_eq!(h.run("CastSpellByName('Bolt')"), at(MAIN));
}

/// The enchant id is the raw field: one the client has no row for still covers its hand (`0x518b50`).
#[test]
fn an_enchant_without_a_row_still_covers_the_hand() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    h.enchant_rows(HashMap::from([(OURS, 0)]));
    assert_eq!(h.cast(Some(with(999_999, 0)), Some(BARE)), at(OFF));
}

/// Both hands with other enchants: the item in slot 15, as no pick (`0x80ca93`, `0x80cb34`), and with no trade-window question for it (`0x80cae2`).
#[test]
fn an_imbue_over_two_other_enchants_goes_to_the_main_hand_unasked() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    let (main, off) = (tradeable(with(OTHER, 1)), tradeable(with(THIRD, 1)));
    assert_eq!(h.cast(Some(main), Some(off)), at(MAIN));
}

/// The mask drops a hand by class and by subclass (`0x80c9e2`, `0x80c9fa`): beside either the main hand is the only one, and is picked with its enchant on.
#[test]
fn an_imbue_never_takes_an_off_hand_it_does_not_fit() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    // A buckler's class with the fitting subclass, then the fitting class with another subclass.
    for kind in [SHIELD, (4, 0), (2, 15)] {
        let asked = h.cast(Some(tradeable(with(OTHER, 1))), Some(a(kind)));
        assert_eq!(
            asked,
            Did {
                asked: Some("spellenchant".into()),
                ..Default::default()
            },
            "{kind:?}: the main hand is picked, so its trade window is asked about"
        );
        assert_eq!(h.cast(Some(with(OTHER, 1)), Some(a(kind))), at(MAIN));
    }
}

/// A mask of 0 drops neither hand, whatever its class (`0x80c9c3`).
#[test]
fn an_imbue_with_no_subclass_mask_takes_any_worn_item() {
    let mut h = hands_or_skip!();
    h.spell(SpellDisplay {
        equipped_item_subclass_mask: 0,
        ..imbue()
    });
    assert_eq!(h.cast(Some(with(OTHER, 1)), Some(a(SHIELD))), at(OFF));
}

/// An off hand that fits is picked beside an empty main hand, or one that does not fit (`0x80ca97`).
#[test]
fn an_imbue_takes_the_off_hand_when_the_main_hand_gives_none() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    assert_eq!(h.cast(None, Some(with(OTHER, 1))), at(OFF));
    assert_eq!(h.cast(Some(a(POLE)), Some(with(OTHER, 1))), at(OFF));
}

/// Nothing picked and slot 15 empty: "Your weapon hand is empty", no packet and no cursor (`0x80d78b`-`0x80d7a2`).
#[test]
fn an_imbue_with_no_weapon_to_take_says_the_hand_is_empty() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    assert_eq!(h.cast(None, None), empty_hand());
    h.spell(SpellDisplay {
        equipped_item_subclass_mask: 1,
        effects: [6, 0, 0],
        ..imbue()
    });
    assert_eq!(h.cast(None, Some(BARE)), empty_hand(), "no effect 54");
}

/// A lure used from the bags: the pole by the pick, which asks about its trade window, the axe by the slot 15 fallback, which does not (`0x80c9fa`, `0x80cae2`).
#[test]
fn a_lure_from_the_bags_goes_to_the_weapon_in_hand() {
    let mut h = hands_or_skip!();
    h.spell(SpellDisplay {
        equipped_item_subclass_mask: 1 << 20,
        ..imbue()
    });
    let lure = |h: &mut Hands, main| {
        h.wear(Some(main), None);
        h.run("UseContainerItem(0, 1)")
    };
    assert_eq!(lure(&mut h, a(POLE)), at(MAIN));
    assert_eq!(lure(&mut h, tradeable(a(AXE))), at(MAIN));
    let asked = lure(&mut h, tradeable(a(POLE)));
    assert_eq!(
        (asked.at, asked.asked.as_deref()),
        (None, Some("spellenchant"))
    );
}

/// Each effect 54 is walked with its own enchant id, any other effect is passed over, and the first to pick ends the walk (`0x80c993`, `0x80cacc`).
#[test]
fn an_imbue_walks_its_effects_in_order() {
    let mut h = hands_or_skip!();
    let (ours, other) = (OURS as i32, OTHER as i32);
    let cases = [
        ([6, TEMP, 0], [other, ours, 0], OFF),
        ([6, 0, TEMP], [other, other, ours], OFF),
        ([TEMP, TEMP, 0], [7, ours, 0], OFF),
        ([TEMP, TEMP, TEMP], [7, 8, ours], OFF),
        ([TEMP, TEMP, 0], [other, ours, 0], MAIN),
        ([TEMP, TEMP, 0], [ours, other, 0], OFF),
    ];
    for (effects, effect_misc_value, want) in cases {
        h.spell(SpellDisplay {
            effects,
            effect_misc_value,
            ..imbue()
        });
        assert_eq!(
            h.cast(Some(with(OTHER, 9)), Some(with(OURS, 9))),
            at(want),
            "{effects:?} {effect_misc_value:?}"
        );
    }
}

/// With the attribute and no effect 54 nothing is picked: slot 15, past a bare off hand and unasked (`0x80c99a`, `0x80cae2`).
#[test]
fn a_spell_with_no_weapon_enchant_takes_the_main_hand() {
    let mut h = hands_or_skip!();
    h.spell(SpellDisplay {
        effects: [6, 53, 3],
        ..imbue()
    });
    assert_eq!(
        h.cast(Some(tradeable(with(OTHER, 1))), Some(BARE)),
        at(MAIN)
    );
}

/// A worn item the server has not streamed is no candidate in either hand (`0x80c9a9`, `0x80c9b4`).
#[test]
fn an_imbue_passes_over_an_item_not_streamed_yet() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    let unseen = Worn {
        streamed: false,
        ..BARE
    };
    assert_eq!(h.cast(Some(with(OTHER, 1)), Some(unseen)), at(MAIN));
    assert_eq!(h.cast(Some(unseen), Some(with(OTHER, 1))), at(OFF));
}

/// Slot 15 holds a guid with no streamed item object: the cast begin cannot bind it (`0x80cb54`)
/// and the attempt tail brings up the item cursor instead of refusing (`0x80d78b`-`0x80d7a6`).
#[test]
fn an_imbue_over_a_main_hand_not_streamed_yet_waits_at_the_cursor() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    let unseen = Worn {
        streamed: false,
        ..BARE
    };
    h.wear(Some(unseen), None);
    h.0.settle();
    h.0.sent();
    crate::ui_action::take_refusals(h.0.app.world_mut());
    h.0.lua("CastSpellByName('Bolt')");
    let sent = h.0.sent();
    let world = h.0.app.world_mut();
    let (active, spell) = {
        let targeting = world.resource::<crate::spell::SpellTargeting>();
        (targeting.active(), targeting.spell())
    };
    let refused = crate::ui_action::take_refusals(world);
    assert!(
        !sent.iter().any(|c| matches!(
            c,
            ClientCommand::CastSpellItem { .. }
                | ClientCommand::CastSpell { .. }
                | ClientCommand::UseItem { .. }
        )),
        "no cast packet before the click: {sent:?}, active {active}, spell {spell:?}, refused {refused:?}"
    );
    assert!(
        refused.is_empty(),
        "no refusal: the cursor is up instead: {refused:?}"
    );
    assert!(active, "the item cursor is up");
    assert_eq!(spell, Some(BOLT));
}

/// An item whose template has flag `0x2000` reads no enchant id and no duration (`0x518b45`, `0x5e82a5`).
#[test]
fn a_hand_that_reads_no_enchants_counts_as_bare() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    let blind = Worn {
        template_flags: 0x2000,
        ..with(OURS, 9)
    };
    assert_eq!(h.cast(Some(with(OURS, 1)), Some(blind)), at(OFF));
    assert_eq!(h.cast(Some(blind), Some(BARE)), at(MAIN));
}

/// The question about a picked hand is asked only while the item is bound, flagged `0x100`, ours and inside its two hours (`0x80caa6`, `0x80cab1`).
#[test]
fn an_imbue_asks_only_about_an_open_trade_window() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    let ask = Did {
        asked: Some("spellenchant".into()),
        ..Default::default()
    };
    let open = tradeable(BARE);
    assert_eq!(h.cast(Some(open), None), ask);
    assert_eq!(
        h.cast(Some(with(OTHER, 1)), Some(open)),
        ask,
        "the off hand"
    );
    for (why, worn) in [
        (
            "not bound",
            Worn {
                flags: 0x100,
                ..open
            },
        ),
        ("not tradeable", Worn { flags: 1, ..open }),
        ("not ours", Worn { owner: NEW, ..open }),
    ] {
        assert_eq!(h.cast(Some(worn), None), at(MAIN), "{why}");
    }
    // An enchant whose row binds the item binds it with no flag of its own (`0x707437`).
    let binding = Worn {
        flags: 0x100,
        ..with(OTHER, 1)
    };
    h.enchant_rows(HashMap::from([(OTHER, 1)]));
    assert_eq!(h.cast(Some(binding), None), ask, "bound by its enchant");
    h.0.app
        .world_mut()
        .resource_mut::<crate::net::PlayedClock>()
        .0 = Some((7_300, Instant::now()));
    let (shut, still) = (
        open,
        Worn {
            created: 200,
            ..open
        },
    );
    assert_eq!(h.cast(Some(shut), None), at(MAIN), "two hours over");
    assert_eq!(h.cast(Some(still), None), ask, "inside the two hours");
}

/// The question's Yes sends the cast at the hand it stood over, the off hand here (`0x80caf4`, `0x523486`).
#[test]
fn the_trade_windows_yes_casts_at_the_picked_hand() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    let did = h.cast(Some(with(OTHER, 1)), Some(tradeable(BARE)));
    assert_eq!((did.at, did.asked.as_deref()), (None, Some("spellenchant")));
    assert_eq!(h.run("EndBoundTradeable('spellenchant')"), at(OFF));
    assert_eq!(h.run("EndBoundTradeable('spellenchant')"), Did::default());
}

/// An action button and a macro on one pick the hand as a cast by name does: all reach the one cast begin (`0x80c790`).
#[test]
fn a_button_and_a_macro_pick_the_hand_too() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    h.wear(Some(with(OTHER, 1)), Some(BARE));
    h.0.lua(
        r#"local f = CreateFrame("Frame")
        f:RegisterEvent("EXECUTE_CHAT_LINE")
        f:SetScript("OnEvent", function(_, _, line) RunScript(line) end)
        MACRO_INDEX = CreateMacro("probe", 1, 'CastSpellByName("Bolt")')"#,
    );
    let action: u32 = h.0.vm().eval("return MACRO_INDEX").expect("an index");
    h.0.app
        .world_mut()
        .resource_mut::<crate::ui_action::ActionSlots>()
        .buttons
        .insert(
            2,
            ActionButton {
                slot: 2,
                action,
                kind: ACTION_KIND_MACRO,
            },
        );
    for slot in [1, 3] {
        h.0.lua(&format!("function PROBE_PRESS() UseAction({slot}) end"));
        h.0.settle();
        h.0.sent();
        h.0.press();
        assert_eq!(h.did(), at(OFF), "action slot {slot}");
    }
}

/// A caster that is not a player picks none of our hands (`0x80c966`) and reads the empty-hand refusal (`0x80d789`).
#[test]
fn a_pets_imbue_takes_no_hand_of_ours() {
    let mut h = hands_or_skip!();
    h.spell(imbue());
    h.wear(Some(BARE), Some(BARE));
    assert_eq!(h.run("CastPetAction(1)"), empty_hand());
    let sent = h.0.sent();
    assert!(sent.is_empty(), "{sent:?}");
}

/// The install's own rows: Flametongue Weapon skips a real shield, Rockbiter Weapon (effect 54 second, no mask) takes it, and Shiny Bauble finds a real pole, by `Item.dbc`'s class and subclass (`0x707220`, `0x707250`).
#[test]
fn the_shipped_imbue_and_lure_rows_pick_their_weapons() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("the chain opens");
    let spells = benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc");
    let items = benilla_formats::load_item_dbc(&mut chain).expect("Item.dbc");
    let kind = |entry: u32| (items[&entry].class, items[&entry].subclass);
    let (sword, shield, pole) = (kind(25), kind(2362), kind(6256));
    let mut h = hands_or_skip!();
    let mut press = |spell: u32, main, off| {
        h.spell_of(spells.get(spell).expect("the row"));
        h.cast(main, off)
    };
    const FLAMETONGUE: u32 = 8024;
    const ROCKBITER: u32 = 8017;
    const BAUBLE: u32 = 8087;
    let covered = |kind| Worn {
        kind,
        ..with(OTHER, 1)
    };
    assert_eq!(
        press(FLAMETONGUE, Some(covered(sword)), Some(a(sword))),
        at(OFF)
    );
    assert_eq!(
        press(FLAMETONGUE, Some(covered(sword)), Some(a(shield))),
        at(MAIN)
    );
    assert_eq!(press(FLAMETONGUE, None, Some(a(shield))), empty_hand());
    assert_eq!(
        press(ROCKBITER, Some(covered(sword)), Some(a(shield))),
        at(OFF)
    );
    assert_eq!(press(BAUBLE, Some(covered(pole)), Some(a(sword))), at(MAIN));
    let (sword, pole) = (tradeable(a(sword)), tradeable(a(pole)));
    assert_eq!(press(BAUBLE, Some(sword), None), at(MAIN));
    assert_eq!(
        press(BAUBLE, Some(pole), None).asked.as_deref(),
        Some("spellenchant")
    );
}
