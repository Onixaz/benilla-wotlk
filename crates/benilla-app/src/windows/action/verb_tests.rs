//! The bar's per-slot verbs read at the call and its usable caches, through the stock verbs with
//! the world lent.

use crate::units::creature_anim::move_flags::MoveFlags;
use std::time::Instant;

use bevy::prelude::*;

use benilla_formats::SpellDisplay;
use benilla_protocol::messages::{ACTION_KIND_ITEM, ACTION_KIND_SPELL};
use benilla_ui::script::UiScript;

use crate::items::Items;
use crate::spell::{AutoRepeatActive, Cooldowns};
use crate::target::Selection;
use crate::units::creature_anim::Engaged;
use benilla_session::net::{NetCommands, ObjectStore, SelfPlayer};

use super::{PlayerActions, Spells};

/// The full usable update (`0x53cf10`) over `app`'s world, into a fresh VM.
fn full_pass(app: &mut App) {
    use bevy::ecs::system::RunSystemOnce;
    app.init_resource::<super::usable_cache::UsableCaches>();
    app.insert_non_send_resource(UiScript::new().unwrap());
    app.world_mut()
        .run_system_once(
            |mut run: super::usable_cache::UsableRun, mut script: NonSendMut<UiScript>| {
                run.fire(&mut script, super::usable_cache::Pass::Full);
            },
        )
        .expect("the pass runs");
}

/// Our own player's guid in the range rigs.
const ME: u64 = 0x10;

/// Our player: its guid, the player type, alive with power.
fn own_player_fields() -> Vec<(u16, u32)> {
    vec![
        (0, ME as u32),
        (2, 0x19),
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
        (benilla_protocol::field::FIELD_UNIT_POWER1, 500),
    ]
}

/// `entity` is our player, as the live view finds it.
fn register_self(app: &mut App, entity: Entity) {
    app.world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .insert(ME, entity);
    app.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
}

/// `lua` evaluated with the world lent, as a verb call reads it.
fn live_eval<T: mlua::FromLuaMulti>(app: &mut App, lua: &str) -> T {
    crate::ui_host::script::live::with_live_world(app.world_mut(), |s| s.eval::<T>(lua).unwrap())
        .expect("the VM")
}

#[test]
fn the_full_pass_caches_a_bare_macro_as_usable() {
    use crate::windows::macros::MacroBoundSpells;
    use benilla_protocol::messages::{ActionButton, ACTION_KIND_MACRO};
    use benilla_ui::frames::macros::run::BoundSpell;

    let (tx, _rx) = crossbeam_channel::unbounded();
    let mut app = App::new();
    let mut actions = crate::windows::action::ActionSlots::default();
    for (slot, index) in [(0u8, 1u32), (1, 2), (2, 3)] {
        actions.buttons.insert(
            slot,
            ActionButton {
                slot,
                action: index,
                kind: ACTION_KIND_MACRO,
            },
        );
    }
    // Macro 1 is `.spawn 16032`, 2 an unknown `/cast Pyroblast`, and 3 does not exist.
    let mut bound = MacroBoundSpells::default();
    bound.0.insert(1, BoundSpell::None);
    bound.0.insert(2, BoundSpell::Unresolved);
    app.insert_resource(actions)
        .init_resource::<PlayerActions>()
        .insert_resource(bound)
        .insert_resource(Spells::empty_for_tests())
        .init_resource::<Cooldowns>()
        .init_resource::<crate::spell::SpellModifiers>()
        .init_resource::<crate::ui_host::script::UiClock>()
        .init_resource::<AutoRepeatActive>()
        .init_resource::<crate::spell::PendingCast>()
        .init_resource::<crate::spell::QueuedMeleeSpell>()
        .init_resource::<crate::spell::ActiveChannel>()
        .init_resource::<crate::spell::SpellTargeting>()
        .init_resource::<crate::spell::HeldForPick>()
        .init_resource::<Selection>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .init_resource::<benilla_session::net::Reputations>()
        .init_resource::<Items>()
        .insert_resource(NetCommands(tx));
    full_pass(&mut app);

    let mut usable = |action: u32| {
        live_eval::<(bool, bool)>(
            &mut app,
            &format!(
                "local u, oom = IsUsableAction({action}) return u and true or false, oom and true or false"
            ),
        )
    };
    assert!(usable(1).0, "a macro that casts nothing is a usable button");
    assert!(
        !usable(2).0,
        "a /cast of an unknown spell is grey (the reference's -1)"
    );
    assert!(!usable(3).0, "a slot whose macro no longer exists is grey");
    assert!(
        !usable(2).1,
        "grey, not the out-of-power blue: notEnoughMana stays 0 on the spell-less leg"
    );
}

/// `IsActionInRange` hands the spell range lookup the selected unit, so a ranged row pads by
/// that unit's reach and the player's alone: a Fireball (0-35) button reads in range out to 38
/// yards from a 1.5-reach target, whoever the player swings at, and `ActionHasRange` (a null
/// target) says the button has a range.
#[test]
fn a_ranged_button_pads_its_range_by_the_selected_target_alone() {
    use benilla_protocol::messages::ActionButton;
    use benilla_protocol::ObjectFields;

    const FIREBALL: u32 = 133;
    const SWUNG_AT: u64 = 0xA1;
    const SELECTED: u64 = 0xB2;
    /// `UNIT_FIELD_COMBATREACH`.
    const REACH: u16 = benilla_protocol::field::FIELD_UNIT_COMBATREACH;

    let verdict = |distance: f32| {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        let mut actions = crate::windows::action::ActionSlots::default();
        actions.buttons.insert(
            0,
            ActionButton {
                slot: 0,
                action: FIREBALL,
                kind: ACTION_KIND_SPELL,
            },
        );
        // Any attackable unit (`0x2`), so the check needs no faction tables.
        let fireball = SpellDisplay {
            range_index: 4,
            targets: 0x2,
            ..Default::default()
        };
        let row = benilla_formats::SpellRange {
            min: 0.0,
            max: 35.0,
            friendly_min: 0.0,
            friendly_max: 35.0,
            flags: 0,
        };
        app.insert_resource(actions)
            .init_resource::<PlayerActions>()
            .insert_resource(crate::windows::macros::MacroBoundSpells::default())
            .insert_resource(Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(
                    [(FIREBALL, fireball)].into_iter().collect(),
                ),
                forms: Default::default(),
                ranges: benilla_formats::SpellRangeCatalog::from_rows(
                    [(4, row)].into_iter().collect(),
                ),
                cast_times: Default::default(),
                power_displays: Default::default(),
                difficulties: Default::default(),
                instance_difficulty: Default::default(),
                durations: Default::default(),
                radii: Default::default(),
            })
            .init_resource::<Cooldowns>()
            .init_resource::<crate::spell::SpellModifiers>()
            .init_resource::<crate::ui_host::script::UiClock>()
            .init_resource::<AutoRepeatActive>()
            .init_resource::<crate::spell::PendingCast>()
            .init_resource::<crate::spell::QueuedMeleeSpell>()
            .init_resource::<crate::spell::ActiveChannel>()
            .init_resource::<crate::spell::SpellTargeting>()
            .init_resource::<crate::spell::HeldForPick>()
            .init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<benilla_session::net::Reputations>()
            .init_resource::<Items>()
            .insert_resource(NetCommands(tx));
        // The player swings at a 4.0-reach unit, close by.
        let swung_at = app
            .world_mut()
            .spawn((
                Transform::from_xyz(2.0, 0.0, 0.0),
                ObjectStore(ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (REACH, 4.0f32.to_bits()),
                ])),
            ))
            .id();
        let me = app
            .world_mut()
            .spawn((
                SelfPlayer,
                Engaged(SWUNG_AT),
                Transform::default(),
                ObjectStore(ObjectFields::from_pairs(&own_player_fields())),
            ))
            .id();
        register_self(&mut app, me);
        // The selected unit keeps the descriptor's default 1.5 reach.
        let selected = app
            .world_mut()
            .spawn((
                Transform::from_xyz(distance, 0.0, 0.0),
                ObjectStore(ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_UNIT_HEALTH,
                    100,
                )])),
            ))
            .id();
        let mut index = app
            .world_mut()
            .resource_mut::<benilla_session::net::GuidIndex>();
        index.0.insert(SWUNG_AT, swung_at);
        index.0.insert(SELECTED, selected);
        app.insert_resource(Selection {
            target: Some(selected),
            guid: Some(SELECTED),
            last: None,
        });
        app.insert_non_send_resource(UiScript::new().unwrap());
        assert!(live_eval::<bool>(&mut app, "return ActionHasRange(1) == 1"));
        live_eval::<i64>(&mut app, "return IsActionInRange(1) or -1")
    };

    // 35 + the caster's 1.5 + the selected unit's 1.5 = 38.
    assert_eq!(verdict(37.5), 1, "inside the padded max");
    assert_eq!(
        verdict(38.5),
        0,
        "past it: the swing's 4.0 reach pads nothing"
    );
}

/// `IsActionInRange` hands the spell range lookup the selected unit, so a melee button reads in
/// range out to 7.667 yards while the player and the selected mob both run, and to the 5.0
/// floor otherwise.
#[test]
fn a_melee_button_reaches_the_moving_bonus_while_both_units_run() {
    use benilla_protocol::messages::ActionButton;
    use benilla_protocol::ObjectFields;

    const HAMSTRING: u32 = 1715;
    const SELECTED: u64 = 0xB2;

    let verdict = |caster_runs: bool, mob_runs: bool, distance: f32| {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        let mut actions = crate::windows::action::ActionSlots::default();
        actions.buttons.insert(
            0,
            ActionButton {
                slot: 0,
                action: HAMSTRING,
                kind: ACTION_KIND_SPELL,
            },
        );
        let melee = benilla_formats::SpellRange {
            min: 0.0,
            max: 5.0,
            friendly_min: 0.0,
            friendly_max: 5.0,
            flags: 1,
        };
        app.insert_resource(actions)
            .init_resource::<PlayerActions>()
            .insert_resource(crate::windows::macros::MacroBoundSpells::default())
            .insert_resource(Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(
                    [(
                        HAMSTRING,
                        SpellDisplay {
                            range_index: 2,
                            targets: 0x2,
                            ..Default::default()
                        },
                    )]
                    .into_iter()
                    .collect(),
                ),
                forms: Default::default(),
                ranges: benilla_formats::SpellRangeCatalog::from_rows(
                    [(2, melee)].into_iter().collect(),
                ),
                cast_times: Default::default(),
                power_displays: Default::default(),
                difficulties: Default::default(),
                instance_difficulty: Default::default(),
                durations: Default::default(),
                radii: Default::default(),
            })
            .init_resource::<Cooldowns>()
            .init_resource::<crate::spell::SpellModifiers>()
            .init_resource::<crate::ui_host::script::UiClock>()
            .init_resource::<AutoRepeatActive>()
            .init_resource::<crate::spell::PendingCast>()
            .init_resource::<crate::spell::QueuedMeleeSpell>()
            .init_resource::<crate::spell::ActiveChannel>()
            .init_resource::<crate::spell::SpellTargeting>()
            .init_resource::<crate::spell::HeldForPick>()
            .init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<benilla_session::net::Reputations>()
            .init_resource::<Items>()
            .insert_resource(crate::player::Player::with_move_flags(if caster_runs {
                crate::units::creature_anim::move_flags::FORWARD
            } else {
                MoveFlags::empty()
            }))
            .insert_resource(NetCommands(tx));
        let speeds = benilla_session::net::UnitSpeeds(benilla_protocol::MoveSpeeds {
            walk: 2.5,
            run: 7.0,
            run_back: 4.5,
            swim: 4.7,
            swim_back: 2.5,
            turn_rate: 3.1,
            ..Default::default()
        });
        let me = app
            .world_mut()
            .spawn((
                SelfPlayer,
                benilla_session::net::Embodied,
                speeds,
                Transform::default(),
                ObjectStore(ObjectFields::from_pairs(&own_player_fields())),
            ))
            .id();
        register_self(&mut app, me);
        // A mob at the descriptor's default 1.5 reach; a live spline at 8 yd/s is its run.
        let mob = app
            .world_mut()
            .spawn((
                speeds,
                Transform::from_xyz(distance, 0.0, 0.0),
                ObjectStore(ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_UNIT_HEALTH,
                    100,
                )])),
            ))
            .id();
        if mob_runs {
            app.world_mut().entity_mut(mob).insert(crate::net::Spline {
                points: vec![[distance, 0.0, 0.0], [distance + 16.0, 0.0, 0.0]],
                start: Instant::now(),
                duration: std::time::Duration::from_secs(2),
                id: 1,
                grounded: true,
                catmull_rom: false,
                end_facing: benilla_protocol::MonsterMoveFacing::None,
                deck: None,
                arc: None,
                facing_fixed: false,
                fall_from: None,
                cycle: None,
                backward: false,
            });
        }
        app.world_mut()
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(SELECTED, mob);
        app.insert_resource(Selection {
            target: Some(mob),
            guid: Some(SELECTED),
            last: None,
        });
        app.insert_non_send_resource(UiScript::new().unwrap());
        live_eval::<i64>(&mut app, "return IsActionInRange(1) or -1")
    };

    // 1.5 + 1.5 + 1.3333 is under the 5.0 floor; the bonus goes on the floor: 7.667.
    assert_eq!(verdict(true, true, 7.5), 1, "both running: inside 7.667");
    assert_eq!(verdict(true, true, 8.0), 0, "past it");
    assert_eq!(verdict(false, true, 7.5), 0, "the player stands");
    assert_eq!(verdict(true, false, 7.5), 0, "the mob stands");
    assert_eq!(verdict(false, false, 4.9), 1, "the floor");
}

/// One ON_USE block casting 433 "Food", whose shipped `Attributes` are `0x18000100`.
const FOOD_ITEM: u32 = 1487;
const FOOD_SPELL: u32 = 433;

/// A player with ten muffins in backpack slot 1 and the muffins on bar slot 1, in combat or not.
fn food_app(in_combat: bool) -> App {
    food_app_at(in_combat, benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1)
}

/// [`food_app`] with the muffins in the player's slot whose guid field is `slot_field`.
fn food_app_at(in_combat: bool, slot_field: u16) -> App {
    use benilla_protocol::messages::{ActionButton, ItemUseSpell};
    use benilla_protocol::ObjectFields;

    // Raw index: `ITEM_FIELD_STACK_COUNT`.
    const STACK: u16 = benilla_protocol::field::FIELD_ITEM_STACK_COUNT;

    let (tx, _rx) = crossbeam_channel::unbounded();
    let mut app = App::new();
    let mut actions = crate::windows::action::ActionSlots::default();
    actions.buttons.insert(
        0,
        ActionButton {
            slot: 0,
            action: FOOD_ITEM,
            kind: ACTION_KIND_ITEM,
        },
    );
    let mut items = Items::default();
    items.insert_template(
        FOOD_ITEM,
        Some(benilla_protocol::messages::ItemInfo {
            use_spell: Some(ItemUseSpell {
                spell_id: FOOD_SPELL,
                cooldown_ms: -1,
                category: 0,
                category_cooldown_ms: -1,
            }),
            ..crate::items::test_template("Conjured Muffin")
        }),
    );
    let food = SpellDisplay {
        attributes: 0x1800_0100,
        ..Default::default()
    };
    app.insert_resource(actions)
        .init_resource::<PlayerActions>()
        .insert_resource(crate::windows::macros::MacroBoundSpells::default())
        .insert_resource(Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(FOOD_SPELL, food)].into_iter().collect(),
            ),
            forms: Default::default(),
            ranges: Default::default(),
            cast_times: Default::default(),
            power_displays: Default::default(),
            difficulties: Default::default(),
            instance_difficulty: Default::default(),
            durations: Default::default(),
            radii: Default::default(),
        })
        .init_resource::<Cooldowns>()
        .init_resource::<crate::spell::SpellModifiers>()
        .init_resource::<crate::ui_host::script::UiClock>()
        .init_resource::<AutoRepeatActive>()
        .init_resource::<crate::spell::PendingCast>()
        .init_resource::<crate::spell::QueuedMeleeSpell>()
        .init_resource::<crate::spell::ActiveChannel>()
        .init_resource::<crate::spell::SpellTargeting>()
        .init_resource::<crate::spell::HeldForPick>()
        .init_resource::<Selection>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .init_resource::<benilla_session::net::Reputations>()
        .init_resource::<crate::units::names::NameCache>()
        .insert_resource(items)
        .insert_resource(NetCommands(tx));
    crate::items::test_spawn_item(
        app.world_mut(),
        0xF0,
        ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_ENTRY, FOOD_ITEM),
            (STACK, 10),
        ]),
        false,
    );
    // The player: alive, with the ten muffins in `slot_field`'s slot.
    let flags = (1u32 << 3)
        | if in_combat {
            crate::player::UNIT_FLAG_IN_COMBAT
        } else {
            0
        };
    let me = app
        .world_mut()
        .spawn((
            SelfPlayer,
            Transform::default(),
            ObjectStore(ObjectFields::from_pairs(&[
                (0, ME as u32),
                (2, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_POWER1, 500),
                (benilla_protocol::field::FIELD_UNIT_FLAGS, flags),
                (slot_field, 0xF0),
            ])),
        ))
        .id();
    register_self(&mut app, me);
    app
}

/// An item slot's on-use spell takes the usable walk, and every shipped Food/Drink spell has
/// `Attributes` bit 28, `ATTR_NOT_IN_COMBAT` (the walk's leg 8).
#[test]
fn food_on_the_bar_greys_while_the_player_is_in_combat() {
    let lit = |in_combat: bool| {
        let mut app = food_app(in_combat);
        full_pass(&mut app);
        live_eval::<bool>(&mut app, "return (IsUsableAction(1)) and true or false")
    };

    assert!(lit(false), "out of combat the muffins are full-colour");
    assert!(
        !lit(true),
        "in combat the food's on-use spell fails leg 8 and the button greys"
    );
}

/// `IsUsableItem` (`0x51c450`) and `IsUsableSpell` (`0x541680`) walk at the call, with no cache:
/// the muffins by id, by link and their Food spell by name and book slot are usable out of combat
/// and grey in it; an item not held, a name the book lacks and a slot past the book are grey.
#[test]
fn is_usable_item_and_spell_walk_at_the_call() {
    use benilla_ui::script::{SpellBookState, SpellSlotView, SpellTabView};

    let answers = |in_combat: bool| {
        let mut app = food_app(in_combat);
        app.insert_resource(crate::windows::spellbook::SpellBook::of(SpellBookState {
            tabs: vec![SpellTabView {
                name: "General".into(),
                texture: None,
                offset: 0,
                num_spells: 1,
            }],
            slots: vec![SpellSlotView {
                spell_id: FOOD_SPELL,
                name: "Food".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        app.insert_non_send_resource(UiScript::new().unwrap());
        live_eval::<Vec<String>>(
            &mut app,
            "local out = {} \
             local function pair(u, oom) out[#out + 1] = tostring(u) .. ',' .. tostring(oom) end \
             pair(IsUsableItem(1487)) \
             pair(IsUsableItem('|cffffffff|Hitem:1487:0:0:0:0:0:0:0:0:0|h[Conjured Muffin]|h|r')) \
             pair(IsUsableItem(9999)) \
             pair(IsUsableSpell('Food')) \
             pair(IsUsableSpell(1, 'spell')) \
             pair(IsUsableSpell(2, 'spell')) \
             out[#out + 1] = tostring(select('#', IsUsableSpell('Pyroblast'))) \
             return out",
        )
    };

    assert_eq!(
        answers(false),
        ["1,nil", "1,nil", "nil,nil", "1,nil", "1,nil", "nil,nil", "0"],
        "out of combat"
    );
    assert_eq!(
        answers(true),
        ["nil,nil", "nil,nil", "nil,nil", "nil,nil", "nil,nil", "nil,nil", "0"],
        "in combat leg 8 refuses the Food spell, alone or through the muffins"
    );
}

/// `IsUsableItem` (`0x51c4d3`) and `GetItemCount` (`0x51c385`) count through the inventory
/// walk, whose mask (0, 8, `0x80` or `0x88` here) has none of `0x247`'s bits and so takes them all
/// (`0x7546f7`-`0x754709`): the currency tokens' `0x200`, slots 118-149, among them. Ten muffins
/// in the first token slot are held.
#[test]
fn an_item_in_a_currency_token_slot_is_held() {
    let mut app = food_app_at(
        false,
        benilla_protocol::field::FIELD_PLAYER_CURRENCY_TOKEN_SLOT_1,
    );
    app.insert_non_send_resource(UiScript::new().unwrap());
    let answers = live_eval::<Vec<String>>(
        &mut app,
        "local out = {} \
         local u, oom = IsUsableItem(1487) \
         out[#out + 1] = tostring(u) .. ',' .. tostring(oom) \
         out[#out + 1] = tostring(GetItemCount(1487)) \
         out[#out + 1] = tostring(GetItemCount(1487, true)) \
         out[#out + 1] = tostring(GetItemCount(1487, false, true)) \
         out[#out + 1] = tostring(GetItemCount(1487, true, true)) \
         return out",
    );
    assert_eq!(answers, ["1,nil", "10", "10", "10", "10"]);
}

/// A GCD armed mid-frame, after the clock pair's anchor, reaches `GetActionCooldown` at or
/// before `GetTime()`, so the `Cooldown` frame `CooldownFrame_SetTimer` arms with it sweeps the
/// full 1.5 s and flashes, instead of finishing on its first update (`0x5ec91b`).
#[test]
fn a_mid_frame_gcd_sweeps_its_whole_duration() {
    use benilla_protocol::messages::ActionButton;

    const SPELL: u32 = 20154;
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mut app = App::new();
    let mut actions = crate::windows::action::ActionSlots::default();
    actions.buttons.insert(
        0,
        ActionButton {
            slot: 0,
            action: SPELL,
            kind: ACTION_KIND_SPELL,
        },
    );
    let seal = SpellDisplay {
        start_recovery_category: 133,
        start_recovery_ms: 1500,
        ..Default::default()
    };
    // The frame's pair, with a fraction that rounds up: 12.0006 s reads 12_000 in the widget.
    let anchor = Instant::now();
    let ui_now = 12.0006;
    let mut cooldowns = Cooldowns::default();
    cooldowns.start_gcd(
        SPELL,
        &seal,
        anchor + std::time::Duration::from_millis(4),
        &crate::spell::SpellModifiers::default(),
        1.0,
    );
    app.insert_resource(actions)
        .init_resource::<PlayerActions>()
        .insert_resource(crate::windows::macros::MacroBoundSpells::default())
        .insert_resource(Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [(SPELL, seal)].into_iter().collect(),
            ),
            forms: Default::default(),
            ranges: Default::default(),
            cast_times: Default::default(),
            power_displays: Default::default(),
            difficulties: Default::default(),
            instance_difficulty: Default::default(),
            durations: Default::default(),
            radii: Default::default(),
        })
        .insert_resource(cooldowns)
        .init_resource::<crate::spell::SpellModifiers>()
        .insert_resource(crate::ui_host::script::UiClock { ui_now })
        .init_resource::<AutoRepeatActive>()
        .init_resource::<crate::spell::PendingCast>()
        .init_resource::<crate::spell::QueuedMeleeSpell>()
        .init_resource::<crate::spell::ActiveChannel>()
        .init_resource::<crate::spell::SpellTargeting>()
        .init_resource::<crate::spell::HeldForPick>()
        .init_resource::<Selection>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .init_resource::<benilla_session::net::Reputations>()
        .init_resource::<Items>()
        .insert_resource(NetCommands(tx));
    let mut script = UiScript::new().unwrap();
    script.set_now(ui_now);
    // Stock `CooldownFrame_SetTimer` (`Cooldown.lua`) on the bar's event.
    script
        .run(
            "Sweep = CreateFrame('Cooldown', 'Sweep') Sweep:Hide()
             local f = CreateFrame('Frame')
             f:RegisterEvent('ACTIONBAR_UPDATE_COOLDOWN')
             f:SetScript('OnEvent', function()
               local start, duration, enable = GetActionCooldown(1)
               SeenStart, SeenNow = start, GetTime()
               if start > 0 and duration > 0 and enable > 0 then
                 Sweep:SetCooldown(start, duration)
               end
             end)",
        )
        .unwrap();
    app.insert_non_send_resource(script);
    // The bar's cooldown signal, the verb read at the call inside it.
    crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
        s.fire_event("ACTIONBAR_UPDATE_COOLDOWN", Vec::new());
    })
    .expect("the VM");

    let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
    // The event may queue for the next tick's head; a zero step fires it without moving time.
    script.tick(0.0);
    let (start, now): (f64, f64) = script.eval("return SeenStart, SeenNow").unwrap();
    assert!(
        start > 0.0 && start <= now,
        "GetActionCooldown's start {start} must not pass GetTime() {now}"
    );
    let shown = |s: &UiScript| s.eval::<bool>("return Sweep:IsShown() ~= nil").unwrap();
    let mut at = 0.0;
    for _ in 0..14 {
        script.tick(0.1);
        at += 0.1;
        assert!(shown(&script), "the sweep hid {at:.1} s into a 1.5 s GCD");
    }
    // Past the sweep and its one-second flash, it hides itself.
    for _ in 0..12 {
        script.tick(0.1);
    }
    assert!(!shown(&script), "the sweep and its flash end on their own");
}

/// `GetItemCooldown` (`0x510fc0`) and an item slot's `GetActionCooldown` (`0x5a8e40`) read the
/// history (`0x807980`), which answers cold at once when the use spell has no `Spell.dbc` row
/// (`0x8079bf`): neither the item's own record nor a running GCD of category 0 shows, so the
/// answer is 0, 0, 1. With the row, the same records read.
#[test]
fn an_items_use_spell_with_no_row_reads_cold() {
    use benilla_protocol::messages::{ItemInfo, ItemSpellEntry, ItemUseSpell};

    // A use spell with `startRecoveryCategory` 0 and a GCD, as the Commendation Badges' are.
    const BADGE: u32 = 9_159;
    let badge = || SpellDisplay {
        start_recovery_ms: 1500,
        ..Default::default()
    };
    let read = |row: bool| {
        let mut app = food_app(false);
        app.world_mut().resource_mut::<Items>().insert_template(
            FOOD_ITEM,
            Some(ItemInfo {
                spells: vec![ItemSpellEntry {
                    index: 0,
                    spell_id: FOOD_SPELL,
                    trigger: 0,
                    charges: 0,
                    cooldown_ms: -1,
                    category: 0,
                    category_cooldown_ms: -1,
                }],
                use_spell: Some(ItemUseSpell {
                    spell_id: FOOD_SPELL,
                    cooldown_ms: -1,
                    category: 0,
                    category_cooldown_ms: -1,
                }),
                ..crate::items::test_template("Conjured Muffin")
            }),
        );
        let mut rows = vec![(BADGE, badge())];
        if row {
            rows.push((FOOD_SPELL, SpellDisplay::default()));
        }
        app.world_mut().resource_mut::<Spells>().catalog =
            benilla_formats::SpellCatalog::from_displays(rows.into_iter().collect());
        let now = Instant::now();
        let mut cooldowns = app.world_mut().resource_mut::<Cooldowns>();
        assert!(cooldowns.start_gcd(
            BADGE,
            &badge(),
            now,
            &crate::spell::SpellModifiers::default(),
            1.0
        ));
        cooldowns.apply_wire_item_cooldown(FOOD_ITEM, FOOD_SPELL, now);
        let mut script = UiScript::new().unwrap();
        script.set_now(100.0);
        app.insert_non_send_resource(script);
        live_eval::<Vec<String>>(
            &mut app,
            "local out = {} \
             local function put(s, d, e) out[#out + 1] = (s == 0 and '0' or 'armed') .. ',' \
               .. d .. ',' .. e end \
             put(GetItemCooldown(1487)) \
             put(GetActionCooldown(1)) \
             return out",
        )
    };

    assert_eq!(read(false), ["0,0,1", "0,0,1"], "no row: cold at once");
    assert_eq!(
        read(true),
        ["armed,30,1", "armed,30,1"],
        "with the row the item's 30 s record reads"
    );
}

/// A template whose on-use spell is `-1` (the Unfired Ancient Blade's, the Brazie books') names
/// an on-use spell (`0x706b90`), so no worn copy is searched (`0x5a86c4`), but the history read
/// passes over ids at or below 0 (`0x809074`) and reads nothing: `GetItemCooldown` answers its
/// 0, 0, 0 and the item slot's `GetActionCooldown` its 0, 0, 0 (`0x5a91fa`), with a category-0 GCD
/// and the item's own record running. A positive on-use block after it is the one read.
#[test]
fn an_items_minus_one_use_spell_reads_nothing() {
    use benilla_protocol::messages::{ItemInfo, ItemSpellEntry, ItemUseSpell};

    const MINUS_ONE: u32 = u32::MAX;
    const BADGE: u32 = 9_159;
    let badge = || SpellDisplay {
        start_recovery_ms: 1500,
        ..Default::default()
    };
    let block = |index, spell_id| ItemSpellEntry {
        index,
        spell_id,
        trigger: 0,
        charges: 0,
        cooldown_ms: -1,
        category: 0,
        category_cooldown_ms: -1,
    };
    let read = |second: bool| {
        let mut app = food_app(false);
        let mut spells = vec![block(0, MINUS_ONE)];
        if second {
            spells.push(block(1, FOOD_SPELL));
        }
        app.world_mut().resource_mut::<Items>().insert_template(
            FOOD_ITEM,
            Some(ItemInfo {
                spells,
                use_spell: Some(ItemUseSpell {
                    spell_id: MINUS_ONE,
                    cooldown_ms: -1,
                    category: 0,
                    category_cooldown_ms: -1,
                }),
                ..crate::items::test_template("Unfired Ancient Blade")
            }),
        );
        app.world_mut().resource_mut::<Spells>().catalog =
            benilla_formats::SpellCatalog::from_displays(
                [(BADGE, badge()), (FOOD_SPELL, SpellDisplay::default())]
                    .into_iter()
                    .collect(),
            );
        let now = Instant::now();
        let mut cooldowns = app.world_mut().resource_mut::<Cooldowns>();
        assert!(cooldowns.start_gcd(
            BADGE,
            &badge(),
            now,
            &crate::spell::SpellModifiers::default(),
            1.0
        ));
        cooldowns.apply_wire_item_cooldown(FOOD_ITEM, FOOD_SPELL, now);
        let mut script = UiScript::new().unwrap();
        script.set_now(100.0);
        app.insert_non_send_resource(script);
        live_eval::<Vec<String>>(
            &mut app,
            "local out = {} \
             local function put(s, d, e) out[#out + 1] = (s == 0 and '0' or 'armed') .. ',' \
               .. d .. ',' .. e end \
             put(GetItemCooldown(1487)) \
             put(GetActionCooldown(1)) \
             return out",
        )
    };

    assert_eq!(read(false), ["0,0,0", "0,0,0"], "-1 alone: nothing read");
    assert_eq!(
        read(true),
        ["armed,30,1", "armed,30,1"],
        "the positive block after it reads its record"
    );
}

/// A possessed unit's bar (the pet bar paged onto the main bar): a pet spell slot walks with
/// the pet as caster and reads the pet's power, an order is usable, an empty word is grey, and
/// with the pet not streamed its spell is grey (`0x5a9e20`).
#[test]
fn a_pet_action_slot_walks_with_the_pet_as_caster() {
    use benilla_protocol::messages::{ActionButton, PetActionEntry};
    use benilla_protocol::ObjectFields;

    const CHEAP: u32 = 9001;
    const DEAR: u32 = 9002;
    const PET: u64 = 0xF130_0000_0000_0001;
    let spell_word = |id: u32| PetActionEntry::from(id | (1 << 24));

    let run = |pet_streamed: bool| {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        let mut actions = crate::windows::action::ActionSlots::default();
        for i in 0..4u8 {
            actions.buttons.insert(
                i,
                ActionButton {
                    slot: i,
                    action: u32::from(i),
                    kind: crate::windows::action::ACTION_KIND_PET,
                },
            );
        }
        let mut bar = crate::windows::pet::PetBar::default();
        bar.spells.pet_guid = PET;
        bar.spells.bar[0] = spell_word(CHEAP);
        bar.spells.bar[1] = PetActionEntry::from(0x0700_0002); // Attack
        bar.spells.bar[2] = spell_word(DEAR);
        let dear = SpellDisplay {
            mana_cost: 50,
            ..Default::default()
        };
        app.insert_resource(actions)
            .init_resource::<PlayerActions>()
            .insert_resource(bar)
            .insert_resource(crate::windows::macros::MacroBoundSpells::default())
            .insert_resource(Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(
                    [(CHEAP, SpellDisplay::default()), (DEAR, dear)]
                        .into_iter()
                        .collect(),
                ),
                forms: Default::default(),
                ranges: Default::default(),
                cast_times: Default::default(),
                power_displays: Default::default(),
                difficulties: Default::default(),
                instance_difficulty: Default::default(),
                durations: Default::default(),
                radii: Default::default(),
            })
            .init_resource::<Cooldowns>()
            .init_resource::<crate::spell::SpellModifiers>()
            .init_resource::<crate::ui_host::script::UiClock>()
            .init_resource::<AutoRepeatActive>()
            .init_resource::<crate::spell::PendingCast>()
            .init_resource::<crate::spell::QueuedMeleeSpell>()
            .init_resource::<crate::spell::ActiveChannel>()
            .init_resource::<crate::spell::SpellTargeting>()
            .init_resource::<crate::spell::HeldForPick>()
            .init_resource::<Selection>()
            .init_resource::<benilla_session::net::GuidIndex>()
            .init_resource::<benilla_session::net::Reputations>()
            .init_resource::<Items>()
            .insert_resource(NetCommands(tx));
        // The player has no mana at all: only the pet's pool may pay.
        app.world_mut().spawn((
            SelfPlayer,
            Transform::default(),
            ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_POWER1, 0),
            ])),
        ));
        if pet_streamed {
            let pet = app
                .world_mut()
                .spawn((
                    Transform::default(),
                    ObjectStore(ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_POWER1, 10),
                    ])),
                ))
                .id();
            app.world_mut()
                .resource_mut::<benilla_session::net::GuidIndex>()
                .0
                .insert(PET, pet);
        }
        full_pass(&mut app);
        (1..=4)
            .map(|a| {
                live_eval::<(bool, bool)>(
                    &mut app,
                    &format!(
                        "local u, oom = IsUsableAction({a}) return u and true or false, oom and true or false"
                    ),
                )
            })
            .collect::<Vec<_>>()
    };

    assert_eq!(
        run(true),
        [(true, false), (true, false), (false, true), (false, false)],
        "the pet's spell, an order, the pet's spell past its mana, an empty word"
    );
    assert_eq!(
        run(false)[0],
        (false, false),
        "no pet object, no caster: grey"
    );
}

/// Who casts a pet spell on our bar (`0x5a8c30`): a pet-action slot's spell is the player's when
/// its record's `AttributesExF` holds `0x40000` (`0x5a8cf5`), the pet's otherwise; a macro bound to
/// a pet-book spell is always the pet's, by the macro's own flag with no record test (`0x5a8a3d`).
/// The usable walk (`0x5aa123`), the power pass (`0x5a8da7`) and the verbs (`IsConsumableAction`,
/// `0x5a941a`) all read that caster. `AttributesExB`'s bit `0x40000` decides nothing here.
#[test]
fn a_pet_spell_on_our_bar_is_cast_by_whom_its_record_or_macro_says() {
    use crate::windows::macros::MacroBoundSpells;
    use benilla_protocol::messages::{ActionButton, PetActionEntry, ACTION_KIND_MACRO};
    use benilla_protocol::ObjectFields;
    use benilla_ui::frames::macros::run::BoundSpell;

    // A cheap spell flagged for the player in `AttributesExF`, one flagged in `AttributesExB`;
    // then the same two with a reagent, for the verb.
    const OWNER: u32 = 9101;
    const EX2: u32 = 9102;
    const OWNER_REAGENT: u32 = 9103;
    const EX2_REAGENT: u32 = 9104;
    const PET: u64 = 0xF130_0000_0000_0001;
    let spell_word = |id: u32| PetActionEntry::from(id | (1 << 24));
    let flagged = |ex2: u32, ex6: u32, reagent: bool| {
        let mut d = SpellDisplay {
            mana_cost: 5,
            attributes_ex2: ex2,
            attributes_ex6: ex6,
            ..Default::default()
        };
        if reagent {
            d.reagents[0] = (4470, 1);
        }
        d
    };

    let (tx, _rx) = crossbeam_channel::unbounded();
    let mut app = App::new();
    let mut actions = crate::windows::action::ActionSlots::default();
    // Slots 0, 1, 4, 5: pet-bar words 0-3; slots 2, 3, 6, 7: macros 1-4.
    for (slot, kind, action) in [
        (0u8, crate::windows::action::ACTION_KIND_PET, 0u32),
        (1, crate::windows::action::ACTION_KIND_PET, 1),
        (2, ACTION_KIND_MACRO, 1),
        (3, ACTION_KIND_MACRO, 2),
        (4, crate::windows::action::ACTION_KIND_PET, 2),
        (5, crate::windows::action::ACTION_KIND_PET, 3),
        (6, ACTION_KIND_MACRO, 3),
        (7, ACTION_KIND_MACRO, 4),
    ] {
        actions
            .buttons
            .insert(slot, ActionButton { slot, action, kind });
    }
    let mut bar = crate::windows::pet::PetBar::default();
    bar.spells.pet_guid = PET;
    bar.spells.bar[0] = spell_word(OWNER);
    bar.spells.bar[1] = spell_word(EX2);
    bar.spells.bar[2] = spell_word(OWNER_REAGENT);
    bar.spells.bar[3] = spell_word(EX2_REAGENT);
    let mut bound = MacroBoundSpells::default();
    bound.0.insert(1, BoundSpell::PetSpell(OWNER));
    bound.0.insert(2, BoundSpell::PetSpell(EX2));
    bound.0.insert(3, BoundSpell::PetSpell(OWNER_REAGENT));
    bound.0.insert(4, BoundSpell::PetSpell(EX2_REAGENT));
    app.insert_resource(actions)
        .init_resource::<PlayerActions>()
        .insert_resource(bar)
        .insert_resource(bound)
        .insert_resource(Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [
                    (OWNER, flagged(0, 0x4_0000, false)),
                    (EX2, flagged(0x4_0000, 0, false)),
                    (OWNER_REAGENT, flagged(0, 0x4_0000, true)),
                    (EX2_REAGENT, flagged(0x4_0000, 0, true)),
                ]
                .into_iter()
                .collect(),
            ),
            forms: Default::default(),
            ranges: Default::default(),
            cast_times: Default::default(),
            power_displays: Default::default(),
            difficulties: Default::default(),
            instance_difficulty: Default::default(),
            durations: Default::default(),
            radii: Default::default(),
        })
        .init_resource::<Cooldowns>()
        .init_resource::<crate::spell::SpellModifiers>()
        .init_resource::<crate::ui_host::script::UiClock>()
        .init_resource::<AutoRepeatActive>()
        .init_resource::<crate::spell::PendingCast>()
        .init_resource::<crate::spell::QueuedMeleeSpell>()
        .init_resource::<crate::spell::ActiveChannel>()
        .init_resource::<crate::spell::SpellTargeting>()
        .init_resource::<crate::spell::HeldForPick>()
        .init_resource::<Selection>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .init_resource::<benilla_session::net::Reputations>()
        .init_resource::<Items>()
        .insert_resource(NetCommands(tx));
    let fields = |mana: u32| {
        ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_POWER1, mana),
        ])
    };
    // First the player has no mana and the pet some: only the pet's pool pays.
    let me = app
        .world_mut()
        .spawn((SelfPlayer, Transform::default(), ObjectStore(fields(0))))
        .id();
    let pet = app
        .world_mut()
        .spawn((Transform::default(), ObjectStore(fields(10))))
        .id();
    app.world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .insert(PET, pet);
    full_pass(&mut app);
    let pairs = |app: &mut App| {
        (1..=4)
            .map(|a| {
                live_eval::<(bool, bool)>(
                    app,
                    &format!(
                        "local u, oom = IsUsableAction({a}) return u and true or false, oom and true or false"
                    ),
                )
            })
            .collect::<Vec<_>>()
    };
    const LIT: (bool, bool) = (true, false);
    const SHORT: (bool, bool) = (false, true);
    assert_eq!(
        pairs(&mut app),
        [SHORT, LIT, LIT, LIT],
        "the walk: the ExF pet-bar spell is the player's (short), the ExB one the pet's; both \
         macros the pet's"
    );

    // Then the pools swap and only the power pass runs: each slot's power is its caster's.
    app.world_mut()
        .entity_mut(me)
        .insert(ObjectStore(fields(10)));
    app.world_mut()
        .entity_mut(pet)
        .insert(ObjectStore(fields(0)));
    {
        use bevy::ecs::system::RunSystemOnce;
        app.world_mut()
            .run_system_once(
                |mut run: super::usable_cache::UsableRun, mut script: NonSendMut<UiScript>| {
                    run.fire(&mut script, super::usable_cache::Pass::Power);
                },
            )
            .expect("the pass runs");
    }
    assert_eq!(
        pairs(&mut app),
        [LIT, SHORT, SHORT, SHORT],
        "the power pass: the player pays for the ExF pet-bar spell, the pet for the rest"
    );

    // A verb's own resolve: a reagent spell is consumable only when the player casts it.
    let consumable = (5..=8)
        .map(|a| {
            live_eval::<bool>(
                &mut app,
                &format!("return IsConsumableAction({a}) and true or false"),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        consumable,
        [true, false, false, false],
        "the ExF pet-bar spell is the player's; the ExB one and both macros the pet's"
    );
}

/// A spell that takes two muffins per cast, for the reagent legs.
const MUFFIN_SPELL: u32 = 9001;

/// The food rig with the muffins' display row, a VM, and a reagent spell on bar slot 2.
fn bar_app() -> App {
    use benilla_protocol::messages::ActionButton;
    let mut app = food_app(false);
    let display = app
        .world()
        .resource::<Items>()
        .template_cached(FOOD_ITEM)
        .map_or(0, |t| t.display_info_id);
    let displays = std::collections::HashMap::from([(
        display,
        benilla_formats::ItemDisplay {
            icon: Some("Interface\\Icons\\INV_Misc_Food_11".into()),
            ..Default::default()
        },
    )]);
    let mut icons = crate::units::entities::ItemDisplays::icons_for_tests(
        benilla_formats::ItemDisplayCatalog::from_displays(displays),
    );
    // The bar reads an item's art off its Item.dbc row (`0x5a97f0`).
    icons.item_dbc.insert(
        FOOD_ITEM,
        benilla_formats::ItemDbcRow {
            display,
            ..Default::default()
        },
    );
    app.insert_resource(icons);
    let reagent = SpellDisplay {
        reagents: [
            (FOOD_ITEM, 2),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
        ],
        ..Default::default()
    };
    let food = SpellDisplay {
        attributes: 0x1800_0100,
        ..Default::default()
    };
    app.world_mut().resource_mut::<Spells>().catalog = benilla_formats::SpellCatalog::from_displays(
        [(FOOD_SPELL, food), (MUFFIN_SPELL, reagent)]
            .into_iter()
            .collect(),
    );
    app.world_mut()
        .resource_mut::<crate::windows::action::ActionSlots>()
        .buttons
        .insert(
            1,
            ActionButton {
                slot: 1,
                action: MUFFIN_SPELL,
                kind: ACTION_KIND_SPELL,
            },
        );
    app.init_resource::<super::usable_cache::UsableCaches>()
        .init_resource::<crate::ui_host::script::live::UiEvents>();
    app.insert_non_send_resource(UiScript::new().unwrap());
    app
}

/// Each slot's icon, count and gates read at the call (`0x5a97f0`, `0x5a7d10`, `0x5a9360`): the
/// item's art and carried count, a reagent spell's uses and its consumable gate.
#[test]
fn the_bar_slots_read_their_icon_and_count_at_the_call() {
    let mut app = bar_app();
    let read = live_eval::<Vec<String>>(
        &mut app,
        "local out = {} \
         for a = 1, 3 do \
           out[#out + 1] = tostring(GetActionTexture(a)) .. ',' .. GetActionCount(a) .. ',' \
             .. tostring(IsConsumableAction(a)) .. ',' .. tostring(HasAction(a)) \
         end \
         return out",
    );
    assert_eq!(
        read,
        [
            "Interface\\Icons\\INV_Misc_Food_11,10,nil,1",
            "nil,5,1,1",
            "nil,0,nil,nil",
        ],
        "the muffins, the spell their pairs feed, then an empty slot"
    );
}

/// A pickup writes the bar inside the call (`0x5abe70` -> `0x5aaa90`): the slot empties, the clear
/// goes out, and `ACTIONBAR_SLOT_CHANGED` fires before the call returns; the temporary bar's slots
/// refuse a pickup (`0x5abe9d`).
#[test]
fn a_pickup_writes_the_bar_and_signals_inside_the_call() {
    let mut app = bar_app();
    let (tx, rx) = crossbeam_channel::unbounded();
    app.insert_resource(NetCommands(tx));
    let log = live_eval::<Vec<String>>(
        &mut app,
        "Seen = {} \
         local f = CreateFrame('Frame') f:RegisterEvent('ACTIONBAR_SLOT_CHANGED') \
         f:SetScript('OnEvent', function(_, _, a) Seen[#Seen + 1] = 'slot ' .. a end) \
         PickupAction(1) Seen[#Seen + 1] = 'returned ' .. tostring(HasAction(1)) \
         PickupAction(121) Seen[#Seen + 1] = 'temp' \
         return Seen",
    );
    assert_eq!(log, ["slot 1", "returned nil", "temp"]);
    assert!(!app
        .world()
        .resource::<crate::windows::action::ActionSlots>()
        .buttons
        .contains_key(&0));
    let sent: Vec<_> = rx
        .try_iter()
        .filter_map(|c| match c {
            benilla_session::net::ClientCommand::SetActionButton { button, packed } => {
                Some((button, packed))
            }
            _ => None,
        })
        .collect();
    assert_eq!(sent, [(0, 0)]);
}

/// The item update (`0x5aa5c0`) signals, in slot order, the item's slot and a spell slot that takes
/// it as a reagent, each slot's usable bytes first.
#[test]
fn an_item_update_signals_its_slots_and_its_reagent_spells() {
    let mut app = bar_app();
    live_eval::<()>(
        &mut app,
        "Seen = {} \
         local f = CreateFrame('Frame') f:RegisterEvent('ACTIONBAR_SLOT_CHANGED') \
         f:SetScript('OnEvent', function(_, _, a) Seen[#Seen + 1] = a end)",
    );
    super::slots::update_item(app.world_mut(), FOOD_ITEM);
    crate::ui_host::script::live::fire_handler_events(app.world_mut());
    let seen = live_eval::<Vec<i64>>(&mut app, "return Seen");
    assert_eq!(seen, [1, 2]);
}

/// The bar's pages read at the call: `GetBonusBarOffset` the stored offset (`0x5a7f20`), and
/// `GetActionBarPage` pinned to 1 while the temporary bar has an owner (`0x5a7fd0`).
#[test]
fn the_bar_pages_read_the_stored_offset_and_owners_at_the_call() {
    let mut app = bar_app();
    let read = |app: &mut App| {
        live_eval::<Vec<i64>>(app, "return { GetBonusBarOffset(), GetActionBarPage() }")
    };
    assert_eq!(read(&mut app), [0, 1]);
    app.insert_resource(crate::windows::action::TempActionBar {
        flags: 0,
        bonus_offset: 3,
    });
    assert_eq!(read(&mut app), [3, 1]);
    live_eval::<()>(&mut app, "ChangeActionBarPage(2)");
    assert_eq!(read(&mut app), [3, 2]);
    app.insert_resource(crate::windows::action::TempActionBar {
        flags: crate::windows::action::TEMP_BAR_PET,
        bonus_offset: 5,
    });
    assert_eq!(read(&mut app), [5, 1], "an owner pins the page");
}

/// A set slot is usable while sets can be used and neither an item of the set nor a slot it fills is locked (`0x5a9fe3`, `0x5aa00d`, `0x5aa01e`); the bar's update after a lock and an unlock (`0x51376b`, `0x51379b`) moves its bytes and signals `ACTIONBAR_UPDATE_USABLE` inside the verb that locked.
#[test]
fn a_lock_greys_a_set_slot_and_signals_the_bar_inside_the_verb() {
    use benilla_protocol::field::{
        FIELD_ITEM_FLAGS, FIELD_OBJECT_ENTRY, FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_PACK_SLOT_1,
    };
    use benilla_protocol::messages::{ActionButton, EquipmentSet, ACTION_KIND_EQUIPMENT_SET};
    use benilla_protocol::ObjectFields;

    /// A helmet in the pack, which the set names for the head, and the one worn there.
    const PACKED: u64 = 0x4000_0000_0000_0A01;
    const WORN: u64 = 0x4000_0000_0000_0A02;

    let (tx, _rx) = crossbeam_channel::unbounded();
    let mut app = App::new();
    let mut slots = crate::windows::action::ActionSlots::default();
    slots.buttons.insert(
        0,
        ActionButton {
            slot: 0,
            action: 3,
            kind: ACTION_KIND_EQUIPMENT_SET,
        },
    );
    let mut items = [1u64; benilla_protocol::messages::EQUIPMENT_SET_SLOTS];
    items[0] = PACKED;
    let actions = PlayerActions {
        equipment_sets: vec![EquipmentSet {
            guid: 0x77,
            id: 3,
            name: "Tank".into(),
            icon: "INV_Helmet_01".into(),
            items,
        }],
        ..Default::default()
    };
    app.insert_resource(slots)
        .insert_resource(actions)
        .init_resource::<crate::windows::macros::MacroBoundSpells>()
        .insert_resource(Spells::empty_for_tests())
        .init_resource::<Cooldowns>()
        .init_resource::<crate::spell::SpellModifiers>()
        .init_resource::<crate::ui_host::script::UiClock>()
        .init_resource::<AutoRepeatActive>()
        .init_resource::<crate::spell::PendingCast>()
        .init_resource::<crate::spell::QueuedMeleeSpell>()
        .init_resource::<crate::spell::ActiveChannel>()
        .init_resource::<crate::spell::SpellTargeting>()
        .init_resource::<crate::spell::HeldForPick>()
        .init_resource::<Selection>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .init_resource::<benilla_session::net::Reputations>()
        .init_resource::<crate::units::names::NameCache>()
        .init_resource::<crate::items::pending_item_ops::PendingItemOps>()
        .init_resource::<Items>()
        .insert_resource(NetCommands(tx));
    let mut fields = own_player_fields();
    fields.extend([
        (FIELD_PLAYER_PACK_SLOT_1, PACKED as u32),
        (FIELD_PLAYER_PACK_SLOT_1 + 1, (PACKED >> 32) as u32),
        (FIELD_PLAYER_INV_SLOT_HEAD, WORN as u32),
        (FIELD_PLAYER_INV_SLOT_HEAD + 1, (WORN >> 32) as u32),
    ]);
    let me = app
        .world_mut()
        .spawn((SelfPlayer, ObjectStore(ObjectFields::from_pairs(&fields))))
        .id();
    register_self(&mut app, me);
    for (guid, entry) in [(PACKED, 1001), (WORN, 1002)] {
        crate::items::test_spawn_item(
            app.world_mut(),
            guid,
            ObjectFields::from_pairs(&[(FIELD_OBJECT_ENTRY, entry), (FIELD_ITEM_FLAGS, 0)]),
            false,
        );
        app.world_mut().resource_mut::<Items>().insert_template(
            entry,
            Some(benilla_protocol::messages::ItemInfo {
                inventory_type: 1,
                ..crate::items::test_template("Helm")
            }),
        );
    }
    full_pass(&mut app);
    let usable =
        |app: &mut App| live_eval::<bool>(app, "return IsUsableAction(1) and true or false");
    assert!(
        !usable(&mut app),
        "sets are off until `equipmentManager` is on"
    );

    // The cvar on: the next walk reads it (`0x5a9fe3`), here the one `CanUseEquipmentSets` runs on its edge (`0x5ad8b9`).
    {
        let script = app.world_mut().non_send_resource_mut::<UiScript>();
        script.register_cvars([("equipmentManager", "1")]);
        script
            .run(
                "LOG = {} local f = CreateFrame('Frame') \
                 f:RegisterEvent('ACTIONBAR_UPDATE_USABLE') f:RegisterEvent('ITEM_LOCKED') f:RegisterEvent('ITEM_UNLOCKED') \
                 f:SetScript('OnEvent', function(_, e) LOG[#LOG + 1] = e .. ':' .. tostring(IsUsableAction(1) and 1 or 0) end)",
            )
            .unwrap();
    }
    let log = |app: &mut App, lua: &str| {
        live_eval::<String>(
            app,
            &format!("LOG = {{}} {lua} LOG[#LOG + 1] = 'after' return table.concat(LOG, ' ')"),
        )
    };
    assert_eq!(
        log(&mut app, "CanUseEquipmentSets()"),
        "ACTIONBAR_UPDATE_USABLE:1 after"
    );
    assert_eq!(log(&mut app, "CanUseEquipmentSets()"), "after", "no edge");

    // Picking the set's item up locks it: the slot greys, the bar signalling after the lock's own events and inside the call.
    assert_eq!(
        log(&mut app, "PickupContainerItem(0, 1)"),
        "ITEM_LOCKED:1 ACTIONBAR_UPDATE_USABLE:0 after"
    );
    assert_eq!(
        log(&mut app, "ClearCursor()"),
        "ITEM_UNLOCKED:0 ACTIONBAR_UPDATE_USABLE:1 after"
    );
    // A locked item in a slot the set fills greys it too (`0x5aa01e`).
    {
        let mut worn: benilla_ui::script::InventorySlots = Default::default();
        worn[1] = Some(benilla_ui::script::InvSlotView {
            guid: WORN,
            item_id: 1002,
            count: 1,
            equip: benilla_ui::script::EquipFacts::inventory(1),
            ..Default::default()
        });
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .set_inventory_slots(worn);
    }
    assert_eq!(
        log(&mut app, "PickupInventoryItem(1)"),
        "ITEM_LOCKED:1 ACTIONBAR_UPDATE_USABLE:0 after"
    );
    assert_eq!(
        log(&mut app, "ClearCursor()"),
        "ITEM_UNLOCKED:0 ACTIONBAR_UPDATE_USABLE:1 after"
    );

    // An app site's unlock runs the same update in its turn (`0x51379b`).
    app.init_resource::<crate::ui_host::script::live::UiEvents>();
    log(&mut app, "PickupContainerItem(0, 1)");
    live_eval::<()>(&mut app, "LOG = {}");
    crate::windows::items::watch::unlock_item(app.world_mut(), PACKED);
    crate::ui_host::script::live::fire_handler_events(app.world_mut());
    assert_eq!(
        live_eval::<String>(&mut app, "return table.concat(LOG, ' ')"),
        "ITEM_UNLOCKED:0 ACTIONBAR_UPDATE_USABLE:1"
    );

    // A swap out greys every set's slot after its own signal (`0x5addef`, `0x5addf7`), and its result restores them after its signals (`0x5af75d`, `0x5af7be`).
    {
        let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
        script.set_equipment_set_list(vec![benilla_ui::script::EquipmentSetView {
            guid: 0x77,
            id: 3,
            name: "Tank".into(),
            icon: "INV_Helmet_01".into(),
            items,
        }]);
        script
            .run(
                "local f = CreateFrame('Frame') f:RegisterEvent('EQUIPMENT_SWAP_PENDING') f:RegisterEvent('EQUIPMENT_SWAP_FINISHED')                  f:SetScript('OnEvent', function(_, e) LOG[#LOG + 1] = e .. ':' .. tostring(IsUsableAction(1) and 1 or 0) end)",
            )
            .unwrap();
    }
    log(&mut app, "ClearCursor()");
    assert_eq!(
        log(&mut app, "UseEquipmentSet('Tank')"),
        "EQUIPMENT_SWAP_PENDING:1 ACTIONBAR_UPDATE_USABLE:0 after"
    );
    live_eval::<()>(&mut app, "LOG = {}");
    crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
        s.equipment_set_use_result(0)
    });
    assert_eq!(
        live_eval::<String>(&mut app, "return table.concat(LOG, ' ')"),
        "EQUIPMENT_SWAP_FINISHED:0 ACTIONBAR_UPDATE_USABLE:1"
    );
}

/// One template spell block of the arena rigs: spell, trigger, charges, cooldown, category
/// cooldown.
type Block = (u32, u32, i32, i32, i32);

/// The muffins of [`food_app`], out of combat, with `blocks` as their template's spell blocks in
/// block order (a spell of 0 is a block without one) and `flags` as its flags; on bar slot 1 and,
/// through a macro bound to them, on bar slot 2; standing on a map of `instance_type`. Answers
/// `IsUsableAction(1)`, `IsUsableAction(2)` after the full pass, and `IsUsableItem`, each as
/// `usable,noMana`.
fn arena_answers(blocks: &[Block], flags: u32, instance_type: u32) -> [String; 3] {
    use benilla_protocol::messages::{ItemSpellEntry, ItemUseSpell};

    let spells: Vec<ItemSpellEntry> = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b.0 != 0)
        .map(
            |(i, &(spell_id, trigger, charges, cooldown_ms, category_cooldown_ms))| {
                ItemSpellEntry {
                    index: i as u8,
                    spell_id,
                    trigger,
                    charges,
                    cooldown_ms,
                    category: 0,
                    category_cooldown_ms,
                }
            },
        )
        .collect();
    let use_spell = spells
        .iter()
        .find(|s| s.trigger == 0)
        .map(|s| ItemUseSpell {
            spell_id: s.spell_id,
            cooldown_ms: s.cooldown_ms,
            category: s.category,
            category_cooldown_ms: s.category_cooldown_ms,
        });
    let template = benilla_protocol::messages::ItemInfo {
        flags,
        spell_charges_0: blocks.first().map_or(0, |b| b.2),
        spells,
        use_spell,
        ..crate::items::test_template("Conjured Muffin")
    };
    answers_on_map(Some(template), &[(ARENA_MAP, instance_type)])
}

/// The map [`arena_answers`] stands on.
const ARENA_MAP: u32 = 559;

/// Adds `pairs` to the fields of the item object `guid` of [`food_app`]'s world.
fn merge_item_fields(app: &mut App, guid: u64, pairs: &[(u16, u32)]) {
    let entity = app.world().resource::<benilla_session::net::GuidIndex>().0[&guid];
    app.world_mut()
        .get_mut::<ObjectStore>(entity)
        .expect("the item object")
        .0
        .merge(benilla_protocol::ObjectFields::from_pairs(pairs));
}

/// [`arena_answers`]' three answers with the muffins' template `template` (`None`: answered
/// unknown, so none is cached), on [`ARENA_MAP`] with `Map.dbc` holding `rows` as
/// `(map, instance type)`.
fn answers_on_map(
    template: Option<benilla_protocol::messages::ItemInfo>,
    rows: &[(u32, u32)],
) -> [String; 3] {
    use benilla_protocol::messages::{ActionButton, ACTION_KIND_MACRO};

    const MACRO: u32 = 7;
    let mut app = food_app(false);
    // The copy's charges as the server makes it: each block's own (`ITEM_FIELD_SPELL_CHARGES`), so
    // that a used-up item still holds charges for the bar's count (`0x754d50`).
    if let Some(t) = template.as_ref() {
        let charges: Vec<(u16, u32)> = t
            .spells
            .iter()
            .map(|b| {
                (
                    benilla_protocol::field::FIELD_ITEM_SPELL_CHARGES + u16::from(b.index),
                    b.charges as u32,
                )
            })
            .collect();
        merge_item_fields(&mut app, 0xF0, &charges);
    }
    app.world_mut()
        .resource_mut::<Items>()
        .insert_template(FOOD_ITEM, template);
    app.world_mut()
        .resource_mut::<crate::windows::action::ActionSlots>()
        .buttons
        .insert(
            1,
            ActionButton {
                slot: 1,
                action: MACRO,
                kind: ACTION_KIND_MACRO,
            },
        );
    app.world_mut()
        .resource_mut::<crate::windows::macros::MacroBoundSpells>()
        .0
        .insert(
            MACRO,
            benilla_ui::frames::macros::run::BoundSpell::Item(FOOD_ITEM),
        );
    app.insert_resource(benilla_world::world_map::CurrentMap(ARENA_MAP))
        .insert_resource(benilla_assets::MapCatalogRes(
            benilla_formats::MapCatalog::from_instance_types(rows.iter().copied()),
        ));
    full_pass(&mut app);
    let out = live_eval::<Vec<String>>(
        &mut app,
        "local out = {} \
         local function pair(u, oom) out[#out + 1] = tostring(u) .. ',' .. tostring(oom) end \
         pair(IsUsableAction(1)) pair(IsUsableAction(2)) pair(IsUsableItem(1487)) \
         return out",
    );
    out.try_into().expect("three answers")
}

/// The arena leg (`0x5a9f03`-`0x5a9f8d` on the bar, `0x51c51f`-`0x51c5b1` in `IsUsableItem`): in
/// a map of instance type 4, an item whose template lacks flag `0x200000` is grey when its first
/// on-use block's charges are negative or either of its cooldowns passes 900 000 ms (signed), on
/// the bar (an item slot and a macro bound to the item) as in `IsUsableItem`. Out of an arena the
/// leg never runs.
#[test]
fn the_arena_leg_greys_used_up_and_long_cooldown_items_on_the_bar_and_by_id() {
    const LIT: [&str; 3] = ["1,nil", "1,nil", "1,nil"];
    const GREY: [&str; 3] = ["nil,nil", "nil,nil", "nil,nil"];
    const ARENA: u32 = 4;
    let food = |charges, cooldown, category| [(FOOD_SPELL, 0, charges, cooldown, category)];

    assert_eq!(
        arena_answers(&food(0, -1, -1), 0, ARENA),
        LIT,
        "nothing to refuse"
    );
    assert_eq!(
        arena_answers(&food(-1, -1, -1), 0, ARENA),
        GREY,
        "used up by its charges"
    );
    assert_eq!(
        arena_answers(&food(-1, -1, -1), 0, 3),
        LIT,
        "a battleground is no arena"
    );
    assert_eq!(
        arena_answers(&food(-1, -1, -1), 0, 0),
        LIT,
        "the open world"
    );
    assert_eq!(
        arena_answers(&food(-1, -1, -1), 0x20_0000, ARENA),
        LIT,
        "flag 0x200000 lets it through"
    );
    assert_eq!(
        arena_answers(&food(1, -1, -1), 0, ARENA),
        LIT,
        "positive charges pass"
    );
    assert_eq!(
        arena_answers(&food(0, 900_000, 0), 0, ARENA),
        LIT,
        "15 minutes passes"
    );
    assert_eq!(
        arena_answers(&food(0, 900_001, 0), 0, ARENA),
        GREY,
        "past 15 minutes"
    );
    assert_eq!(
        arena_answers(&food(0, 0, 900_000), 0, ARENA),
        LIT,
        "category: 15 minutes"
    );
    assert_eq!(
        arena_answers(&food(0, 0, 900_001), 0, ARENA),
        GREY,
        "category: past it"
    );
}

/// The arena leg's charges and cooldowns are the first on-use block's, a block with a spell and
/// trigger 0 (`0x706bf0`, `0x706c50`), not block 0's: an equip block or a block without a spell
/// ahead of it is never read, and an item with no on-use block reads 0 and passes.
#[test]
fn the_arena_leg_reads_the_first_on_use_blocks_charges() {
    const LIT: [&str; 3] = ["1,nil", "1,nil", "1,nil"];
    const GREY: [&str; 3] = ["nil,nil", "nil,nil", "nil,nil"];
    const ARENA: u32 = 4;
    const EQUIP_SPELL: u32 = 7597;

    assert_eq!(
        arena_answers(
            &[(EQUIP_SPELL, 1, 0, 0, 0), (FOOD_SPELL, 0, -1, -1, -1)],
            0,
            ARENA
        ),
        GREY,
        "the use block behind an equip block is used up"
    );
    assert_eq!(
        arena_answers(
            &[(EQUIP_SPELL, 1, -1, 0, 0), (FOOD_SPELL, 0, 0, -1, -1)],
            0,
            ARENA
        ),
        LIT,
        "an equip block's charges are not the use block's"
    );
    assert_eq!(
        arena_answers(&[(0, 0, -1, 0, 0), (FOOD_SPELL, 0, 0, -1, -1)], 0, ARENA),
        LIT,
        "a block 0 without a spell is skipped, its charges with it"
    );
    assert_eq!(
        arena_answers(
            &[(EQUIP_SPELL, 1, 0, 0, 0), (FOOD_SPELL, 0, 0, 900_001, 0)],
            0,
            ARENA
        ),
        GREY,
        "the cooldowns come from the same block"
    );
    assert_eq!(
        arena_answers(&[(EQUIP_SPELL, 1, -1, 0, 0)], 0, ARENA),
        LIT,
        "no on-use block: charges 0, and the slot with no spell reads our control"
    );
}

/// The leg is skipped when the current map has no `Map.dbc` row (`0x5a9f16`, `0x51c532`), on the
/// bar and in `IsUsableItem`: a used-up item reads usable there. `IsUsableItem` skips it too when
/// the template isn't cached (the reference reads it with no callback, `0x51c519`).
#[test]
fn the_arena_leg_skips_a_missing_template_or_map_row() {
    const LIT: [&str; 3] = ["1,nil", "1,nil", "1,nil"];
    const GREY: [&str; 3] = ["nil,nil", "nil,nil", "nil,nil"];
    let used_up = || {
        let mut t = crate::items::test_template("Conjured Muffin");
        t.spells = vec![benilla_protocol::messages::ItemSpellEntry {
            index: 0,
            spell_id: FOOD_SPELL,
            trigger: 0,
            charges: -1,
            cooldown_ms: -1,
            category: 0,
            category_cooldown_ms: -1,
        }];
        t.spell_charges_0 = -1;
        t.use_spell = Some(benilla_protocol::messages::ItemUseSpell {
            spell_id: FOOD_SPELL,
            cooldown_ms: -1,
            category: 0,
            category_cooldown_ms: -1,
        });
        t
    };

    assert_eq!(
        answers_on_map(Some(used_up()), &[(ARENA_MAP, 4)]),
        GREY,
        "the rig's control: used up in the arena"
    );
    // The bar's two answers are left out here: with no template the bar skips the leg
    // (`0x5a9efd`), then in ordinary play finds no spell and greys the slot (`0x5a8c30`,
    // `0x5aa051`-`0x5aa069`), a rule of its own.
    assert_eq!(
        answers_on_map(None, &[(ARENA_MAP, 4)])[2],
        "1,nil",
        "no template cached: IsUsableItem skips the leg"
    );
    assert_eq!(
        answers_on_map(Some(used_up()), &[(ARENA_MAP + 1, 4)]),
        LIT,
        "no Map.dbc row for the current map: no arena"
    );
}

/// A totem call's button reads the summed cost in the usable walk (`0x5aa470`, `0x5a9e20`), again after a totem slot is swapped.
#[test]
fn a_totem_call_s_usable_bytes_follow_the_summed_bar_cost() {
    use crate::ui_host::script::live::UiEvents;
    use benilla_formats::{SpellCatalog, SpellDisplay};
    use benilla_protocol::messages::{ActionButton, ACTION_KIND_SPELL};
    const CALL: u32 = 900_401;
    const A: u32 = 900_402;
    const B: u32 = 900_403;
    const C: u32 = 900_404;
    let totem = |id: u32, mana_cost: u32| {
        (
            id,
            SpellDisplay {
                id,
                mana_cost,
                attributes_ex7: 0x20,
                ..Default::default()
            },
        )
    };
    let mut spells = Spells::empty_for_tests();
    spells.catalog = SpellCatalog::from_displays(
        [
            (
                CALL,
                SpellDisplay {
                    id: CALL,
                    mana_cost: 10,
                    effects: [97, 0, 0],
                    effect_misc_value: [0, 0, 0],
                    effect_misc_value_b: [2, 0, 0],
                    ..Default::default()
                },
            ),
            totem(A, 30),
            totem(B, 20),
            totem(C, 60),
        ]
        .into_iter()
        .collect(),
    );
    let (tx, _rx) = crossbeam_channel::unbounded();
    let mut actions = crate::windows::action::ActionSlots::default();
    for (slot, id) in [(0u8, CALL), (132, A), (133, B)] {
        actions.buttons.insert(
            slot,
            ActionButton {
                slot,
                action: id,
                kind: ACTION_KIND_SPELL,
            },
        );
    }
    let mut app = App::new();
    app.insert_resource(actions)
        .init_resource::<PlayerActions>()
        .init_resource::<crate::windows::macros::MacroBoundSpells>()
        .insert_resource(spells)
        .insert_resource(crate::spell::SpellModifiers::default())
        .init_resource::<Cooldowns>()
        .init_resource::<crate::ui_host::script::UiClock>()
        .init_resource::<AutoRepeatActive>()
        .init_resource::<crate::spell::PendingCast>()
        .init_resource::<crate::spell::QueuedMeleeSpell>()
        .init_resource::<crate::spell::ActiveChannel>()
        .init_resource::<crate::spell::SpellTargeting>()
        .init_resource::<crate::spell::HeldForPick>()
        .init_resource::<Selection>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .init_resource::<benilla_session::net::Reputations>()
        .init_resource::<Items>()
        .init_resource::<UiEvents>()
        .insert_resource(NetCommands(tx));
    let fields = benilla_protocol::ObjectFields::from_pairs(&[
        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
        (benilla_protocol::field::FIELD_OBJECT_GUID, ME as u32),
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
        (benilla_protocol::field::FIELD_UNIT_LEVEL, 80),
        (benilla_protocol::field::FIELD_UNIT_POWER1, 65),
    ]);
    let entity = app
        .world_mut()
        .spawn((SelfPlayer, ObjectStore(fields)))
        .id();
    register_self(&mut app, entity);
    full_pass(&mut app);
    let pair = |app: &mut App| -> (bool, bool) {
        live_eval(
            app,
            "local u, oom = IsUsableAction(1) \
             return u and true or false, oom and true or false",
        )
    };
    assert_eq!(pair(&mut app), (true, false), "60 cost against 65 mana");
    // The slot write (`0x5aae80`) fires `ACTIONBAR_SLOT_CHANGED` for the 1-based slot.
    let packed = u32::from(ACTION_KIND_SPELL) << 24 | C;
    crate::windows::action::slots::write(app.world_mut(), 133, packed);
    let names = app.world().resource::<UiEvents>().names();
    assert_eq!(names, ["ACTIONBAR_SLOT_CHANGED"]);
    // The full walk recomputes every slot: 100 now exceeds the 65 mana.
    full_pass(&mut app);
    assert_eq!(pair(&mut app), (false, true), "100 cost against 65 mana");
}

/// An item slot's `GetActionCooldown` (`0x5a8e40`) looks the template up with no ask
/// (`0x5a8e96`), and reads nothing without one cached (`0x5a8e9d`). With no on-use block a worn
/// copy, in any state (`0x5a86b0`, masks `0xa1` then `0x81`), is read by its own use spell
/// (`0x8090c0`): it has none, and spell 0 has no `Spell.dbc` row, so the history answers cold
/// (`0x807997`, `0x8079bf`). A copy only carried reads nothing (`0x809030`). Reading nothing
/// leaves the verb's enable at its 0 (`0x5a91fa`). A macro bound to the item answers the same,
/// with a category-0 GCD and the item's own record running throughout.
#[test]
fn an_item_slot_with_no_template_or_on_use_block_reads_as_12340() {
    use benilla_protocol::field::{
        FIELD_ITEM_DURABILITY, FIELD_ITEM_MAXDURABILITY, FIELD_ITEM_STACK_COUNT,
        FIELD_OBJECT_ENTRY, FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_PACK_SLOT_1,
    };
    use benilla_protocol::messages::{ActionButton, ItemInfo, ItemSpellEntry, ACTION_KIND_MACRO};
    use benilla_protocol::ObjectFields;

    const RING: u32 = 5_001;
    const RING_GUID: u64 = 0xF1;
    const EQUIP_SPELL: u32 = 7_597;
    const MACRO: u32 = 7;
    const BADGE: u32 = 9_159;
    #[derive(Clone, Copy)]
    enum Held {
        Carried,
        Worn,
        WornBroken,
    }
    let badge = || SpellDisplay {
        start_recovery_ms: 1500,
        ..Default::default()
    };
    let read = |cached: bool, held: Held| {
        let mut app = food_app(false);
        if cached {
            // An equip block only: no on-use spell (`0x706b90`).
            app.world_mut().resource_mut::<Items>().insert_template(
                RING,
                Some(ItemInfo {
                    spells: vec![ItemSpellEntry {
                        index: 0,
                        spell_id: EQUIP_SPELL,
                        trigger: 1,
                        charges: 0,
                        cooldown_ms: -1,
                        category: 0,
                        category_cooldown_ms: -1,
                    }],
                    use_spell: None,
                    ..crate::items::test_template("Probe Ring")
                }),
            );
        }
        let durability = match held {
            Held::WornBroken => 0,
            _ => 30,
        };
        crate::items::test_spawn_item(
            app.world_mut(),
            RING_GUID,
            ObjectFields::from_pairs(&[
                (FIELD_OBJECT_ENTRY, RING),
                (FIELD_ITEM_STACK_COUNT, 1),
                (FIELD_ITEM_DURABILITY, durability),
                (FIELD_ITEM_MAXDURABILITY, 30),
            ]),
            false,
        );
        // Backpack slot 2, or the first finger (doll slot 10).
        let field = match held {
            Held::Carried => FIELD_PLAYER_PACK_SLOT_1 + 2,
            Held::Worn | Held::WornBroken => FIELD_PLAYER_INV_SLOT_HEAD + 2 * 10,
        };
        let mut me = app
            .world_mut()
            .query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
        me.single_mut(app.world_mut())
            .expect("our player")
            .0
            .merge(ObjectFields::from_pairs(&[(field, RING_GUID as u32)]));
        let mut slots = app
            .world_mut()
            .resource_mut::<crate::windows::action::ActionSlots>();
        slots.buttons.insert(
            1,
            ActionButton {
                slot: 1,
                action: RING,
                kind: ACTION_KIND_ITEM,
            },
        );
        slots.buttons.insert(
            2,
            ActionButton {
                slot: 2,
                action: MACRO,
                kind: ACTION_KIND_MACRO,
            },
        );
        app.world_mut()
            .resource_mut::<crate::windows::macros::MacroBoundSpells>()
            .0
            .insert(
                MACRO,
                benilla_ui::frames::macros::run::BoundSpell::Item(RING),
            );
        app.world_mut().resource_mut::<Spells>().catalog =
            benilla_formats::SpellCatalog::from_displays(
                [(BADGE, badge()), (FOOD_SPELL, SpellDisplay::default())]
                    .into_iter()
                    .collect(),
            );
        let now = Instant::now();
        let mut cooldowns = app.world_mut().resource_mut::<Cooldowns>();
        assert!(cooldowns.start_gcd(
            BADGE,
            &badge(),
            now,
            &crate::spell::SpellModifiers::default(),
            1.0
        ));
        cooldowns.apply_wire_item_cooldown(RING, FOOD_SPELL, now);
        let mut script = UiScript::new().unwrap();
        script.set_now(100.0);
        app.insert_non_send_resource(script);
        live_eval::<Vec<String>>(
            &mut app,
            "local out = {} \
             local function put(s, d, e) out[#out + 1] = (s == 0 and '0' or 'armed') .. ',' \
               .. d .. ',' .. e end \
             put(GetActionCooldown(2)) \
             put(GetActionCooldown(3)) \
             return out",
        )
    };

    assert_eq!(
        read(false, Held::Carried),
        ["0,0,0", "0,0,0"],
        "no template, carried: nothing read"
    );
    assert_eq!(
        read(false, Held::Worn),
        ["0,0,0", "0,0,0"],
        "no template, worn: nothing read"
    );
    assert_eq!(
        read(true, Held::Carried),
        ["0,0,0", "0,0,0"],
        "no on-use block, carried: nothing read"
    );
    assert_eq!(
        read(true, Held::Worn),
        ["0,0,1", "0,0,1"],
        "no on-use block, worn: read by spell 0, cold"
    );
    assert_eq!(
        read(true, Held::WornBroken),
        ["0,0,1", "0,0,1"],
        "a broken worn copy is read too"
    );
}

/// Where [`use_enchant_answers`] puts the enchanted copy of the muffins' entry.
#[derive(Clone, Copy)]
enum EnchantedCopy {
    /// Worn in the hands slot, its use enchant in enchant slot 0.
    Worn,
    /// Worn with no enchant.
    WornPlain,
    /// In the backpack only: no worn copy.
    Carried,
    /// Worn, with a template that names its own on-use spell.
    WornTemplateSpell,
    /// Two copies worn: a plain one in the hands and, after it, the enchanted one on a finger
    /// (doll slot 10) with `charges` left in its enchant slot 0.
    TwoWorn { charges: u32 },
}

/// The muffins' entry with a template of no on-use block, a second copy placed as `copy` with the
/// use enchant `ENCHANT` (effect type 7) casting `rocket` (id `USE_ENCHANT_SPELL`), the history
/// of that spell armed by the item, the entry on bar slot 1 and a macro bound to it on slot 2, in
/// combat or not, on a map of `instance_type` (none for `None`). The answers, in order:
/// `IsUsableAction(1)`, `IsUsableAction(2)`, `IsUsableItem(1487)`, `GetActionCooldown(1)`,
/// `GetActionCooldown(2)`, `ActionHasRange(1)`, `ActionHasRange(2)`.
fn use_enchant_answers(
    copy: EnchantedCopy,
    in_combat: bool,
    rocket: SpellDisplay,
    instance_type: Option<u32>,
) -> Vec<String> {
    let mut app = use_enchant_app(copy, in_combat, rocket, instance_type);
    live_eval::<Vec<String>>(
        &mut app,
        "local out = {} \
         local function pair(u, oom) out[#out + 1] = tostring(u) .. ',' .. tostring(oom) end \
         local function cd(s, d, e) out[#out + 1] = (s == 0 and '0' or 'armed') .. ',' \
           .. string.format('%d', d) .. ',' .. e end \
         pair(IsUsableAction(1)) pair(IsUsableAction(2)) pair(IsUsableItem(1487)) \
         cd(GetActionCooldown(1)) cd(GetActionCooldown(2)) \
         out[#out + 1] = tostring(ActionHasRange(1) == 1) \
         out[#out + 1] = tostring(ActionHasRange(2) == 1) \
         return out",
    )
}

/// The app of [`use_enchant_answers`], after the bar's full pass.
fn use_enchant_app(
    copy: EnchantedCopy,
    in_combat: bool,
    rocket: SpellDisplay,
    instance_type: Option<u32>,
) -> App {
    use benilla_formats::{EnchantCatalog, EnchantEffect, GemPropertiesCatalog};
    use benilla_protocol::field::{
        FIELD_ITEM_ENCHANTMENT_1_1, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_INV_SLOT_HEAD, FIELD_PLAYER_PACK_SLOT_1,
    };
    use benilla_protocol::messages::{
        ActionButton, ItemInfo, ItemSpellEntry, ItemUseSpell, ACTION_KIND_MACRO,
    };
    use benilla_protocol::ObjectFields;

    const ENCHANT: u32 = 3_603;
    const PLAIN: u32 = 7_000;
    const COPY_GUID: u64 = 0xF1;
    const PLAIN_GUID: u64 = 0xF2;
    const MACRO: u32 = 7;
    const MAP: u32 = 559;
    let mut app = food_app(in_combat);
    let template = match copy {
        EnchantedCopy::WornTemplateSpell => ItemInfo {
            spells: vec![ItemSpellEntry {
                index: 0,
                spell_id: PLAIN,
                trigger: 0,
                charges: 0,
                cooldown_ms: -1,
                category: 0,
                category_cooldown_ms: -1,
            }],
            use_spell: Some(ItemUseSpell {
                spell_id: PLAIN,
                cooldown_ms: -1,
                category: 0,
                category_cooldown_ms: -1,
            }),
            ..crate::items::test_template("Gloves")
        },
        _ => ItemInfo {
            spells: Vec::new(),
            use_spell: None,
            ..crate::items::test_template("Gloves")
        },
    };
    app.world_mut()
        .resource_mut::<Items>()
        .insert_template(FOOD_ITEM, Some(template));
    let mut effects = [EnchantEffect::default(); 3];
    effects[0] = EnchantEffect {
        kind: 7,
        arg: USE_ENCHANT_SPELL,
        ..Default::default()
    };
    app.insert_resource(crate::items::Enchants(
        EnchantCatalog::from_rows(
            std::collections::HashMap::new(),
            std::collections::HashMap::new(),
            std::collections::HashMap::new(),
        )
        .with_row(ENCHANT, 0, effects),
        GemPropertiesCatalog::default(),
    ));
    let mut fields = vec![(FIELD_OBJECT_ENTRY, FOOD_ITEM), (FIELD_ITEM_STACK_COUNT, 1)];
    if !matches!(copy, EnchantedCopy::WornPlain) {
        fields.push((FIELD_ITEM_ENCHANTMENT_1_1, ENCHANT));
    }
    if let EnchantedCopy::TwoWorn { charges } = copy {
        fields.push((FIELD_ITEM_ENCHANTMENT_1_1 + 2, charges));
    }
    crate::items::test_spawn_item(
        app.world_mut(),
        COPY_GUID,
        ObjectFields::from_pairs(&fields),
        false,
    );
    // The hands (doll slot 9), a finger (10) after a plain pair in the hands, or backpack slot 2
    // beside the muffins.
    let mut placed = vec![];
    match copy {
        EnchantedCopy::Carried => placed.push((FIELD_PLAYER_PACK_SLOT_1 + 2, COPY_GUID as u32)),
        EnchantedCopy::TwoWorn { .. } => {
            crate::items::test_spawn_item(
                app.world_mut(),
                PLAIN_GUID,
                ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_ENTRY, FOOD_ITEM),
                    (FIELD_ITEM_STACK_COUNT, 1),
                ]),
                false,
            );
            placed.push((FIELD_PLAYER_INV_SLOT_HEAD + 2 * 9, PLAIN_GUID as u32));
            placed.push((FIELD_PLAYER_INV_SLOT_HEAD + 2 * 10, COPY_GUID as u32));
        }
        _ => placed.push((FIELD_PLAYER_INV_SLOT_HEAD + 2 * 9, COPY_GUID as u32)),
    }
    let mut me = app
        .world_mut()
        .query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
    me.single_mut(app.world_mut())
        .expect("our player")
        .0
        .merge(ObjectFields::from_pairs(&placed));
    app.world_mut()
        .resource_mut::<crate::windows::action::ActionSlots>()
        .buttons
        .insert(
            1,
            ActionButton {
                slot: 1,
                action: MACRO,
                kind: ACTION_KIND_MACRO,
            },
        );
    app.world_mut()
        .resource_mut::<crate::windows::macros::MacroBoundSpells>()
        .0
        .insert(
            MACRO,
            benilla_ui::frames::macros::run::BoundSpell::Item(FOOD_ITEM),
        );
    let food = SpellDisplay {
        attributes: 0x1800_0100,
        ..Default::default()
    };
    // The template's own on-use spell has the rocket's cooldowns and arena exemption, so that a
    // worn copy read for it (its row's `RecoveryTime`, `0x707e90`) answers apart from the
    // template's block (cooldown -1, `0x706c50`).
    let plain = SpellDisplay {
        recovery_ms: rocket.recovery_ms,
        category_recovery_ms: rocket.category_recovery_ms,
        attributes_ex4: rocket.attributes_ex4,
        ..Default::default()
    };
    {
        let mut spells = app.world_mut().resource_mut::<Spells>();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (FOOD_SPELL, food),
                (USE_ENCHANT_SPELL, rocket),
                (PLAIN, plain),
            ]
            .into_iter()
            .collect(),
        );
        spells.ranges = benilla_formats::SpellRangeCatalog::from_rows(
            [(
                4,
                benilla_formats::SpellRange {
                    min: 0.0,
                    max: 40.0,
                    friendly_min: 0.0,
                    friendly_max: 40.0,
                    flags: 0,
                },
            )]
            .into_iter()
            .collect(),
        );
    }
    if let Some(instance_type) = instance_type {
        app.insert_resource(benilla_world::world_map::CurrentMap(MAP))
            .insert_resource(benilla_assets::MapCatalogRes(
                benilla_formats::MapCatalog::from_instance_types([(MAP, instance_type)]),
            ));
    }
    app.world_mut()
        .resource_mut::<Cooldowns>()
        .apply_wire_item_cooldown(FOOD_ITEM, USE_ENCHANT_SPELL, Instant::now());
    full_pass(&mut app);
    // The clock past 0, so that a running cooldown's start reads non-zero.
    app.world_mut()
        .non_send_resource_mut::<UiScript>()
        .set_now(100.0);
    app
}

/// The use spell of the use enchant in [`use_enchant_answers`].
const USE_ENCHANT_SPELL: u32 = 54_757;

/// A spell that greys in combat (`ATTR_NOT_IN_COMBAT`, the walk's leg 8) and has a 40-yard range.
fn rocket() -> SpellDisplay {
    SpellDisplay {
        attributes: benilla_formats::ATTR_NOT_IN_COMBAT,
        range_index: 4,
        ..Default::default()
    }
}

/// For an item whose template names no on-use spell, a worn copy (`0x5a86b0`) lends its use
/// enchant's spell (`0x707c60`) to every bar reader through the slot's spell (`0x5a89b0`: the
/// usable walk, the range, an item slot and a macro bound to the item alike), to `IsUsableItem`'s
/// walk (`0x510ef0`) and to the bar's history read (`0x8090c0`). A carried copy lends nothing, a
/// worn copy with no use enchant reads no spell, and a template's own on-use spell comes first.
#[test]
fn a_worn_copys_use_enchant_stands_in_for_a_missing_use_spell() {
    use EnchantedCopy::*;
    let answers = |copy, in_combat| use_enchant_answers(copy, in_combat, rocket(), None).join(" ");

    assert_eq!(
        answers(Worn, false),
        "1,nil 1,nil 1,nil armed,30,1 armed,30,1 true true",
        "worn, out of combat: the enchant's spell walks, runs and has range"
    );
    assert_eq!(
        answers(Worn, true),
        "nil,nil nil,nil nil,nil armed,30,1 armed,30,1 true true",
        "worn, in combat: the enchant's spell greys every reader"
    );
    assert_eq!(
        answers(Carried, true),
        "1,nil 1,nil 1,nil 0,0,0 0,0,0 false false",
        "carried only: no spell, nothing read"
    );
    assert_eq!(
        answers(WornPlain, true),
        "1,nil 1,nil 1,nil 0,0,1 0,0,1 false false",
        "worn with no use enchant: spell 0, read cold"
    );
    assert_eq!(
        answers(WornTemplateSpell, true),
        "1,nil 1,nil 1,nil 0,0,1 0,0,1 false false",
        "the template's on-use spell first: the enchant is never read"
    );
    assert_eq!(
        answers(TwoWorn { charges: 1 }, true),
        "nil,nil nil,nil nil,nil armed,30,1 armed,30,1 true true",
        "two worn: the copy with a use spell and charges left first (mode 0xa1)"
    );
    assert_eq!(
        answers(TwoWorn { charges: 0 }, true),
        "1,nil 1,nil 1,nil 0,0,1 0,0,1 false false",
        "two worn, the enchant's charges spent: the first copy in any state (mode 0x81)"
    );
}

/// In an arena (`Map.dbc` instance type 4) a worn copy read for a template with no on-use spell
/// gives the arena leg its use enchant's reads (`0x706f40`, `0x707e90`): the enchant row's charges
/// and its spell's `RecoveryTime` and `CategoryRecoveryTime`, each refusing past 900 000 ms
/// (signed), on the bar and in `IsUsableItem`. A worn copy with no use enchant reads 0 and passes.
/// The spell is exempt from the walk's own arena leg (`AttributesEx4` `0x20000`, `0x80b668`), which
/// the item's leg does not read, so only the item's leg can refuse.
#[test]
fn the_arena_leg_reads_a_worn_copys_use_enchant() {
    use EnchantedCopy::*;
    const ARENA: u32 = 4;
    const ARENA_EXEMPT: u32 = 0x0002_0000;
    let usable = |copy, recovery_ms, category_recovery_ms, instance_type| {
        let rocket = SpellDisplay {
            recovery_ms,
            category_recovery_ms,
            attributes_ex4: ARENA_EXEMPT,
            ..rocket()
        };
        use_enchant_answers(copy, false, rocket, Some(instance_type))[..3].to_vec()
    };
    const LIT: [&str; 3] = ["1,nil", "1,nil", "1,nil"];
    const GREY: [&str; 3] = ["nil,nil", "nil,nil", "nil,nil"];

    assert_eq!(usable(Worn, 900_000, 900_000, ARENA), LIT, "at the cap");
    assert_eq!(
        usable(Worn, 900_001, 0, ARENA),
        GREY,
        "cooldown past the cap"
    );
    assert_eq!(
        usable(Worn, 0, 900_001, ARENA),
        GREY,
        "category cooldown past it"
    );
    assert_eq!(usable(Worn, 900_001, 0, 0), LIT, "out of an arena");
    assert_eq!(usable(WornPlain, 900_001, 0, ARENA), LIT, "no use enchant");
    assert_eq!(
        usable(WornTemplateSpell, 900_001, 0, ARENA),
        LIT,
        "a template's on-use spell: the template's reads (cooldown -1), no worn copy, though that \
         spell's own row is past the cap"
    );
}

/// The bar's other readers of an item slot's spell (`0x5a8c30` -> `0x5a89b0`) see a worn copy's use
/// enchant's spell as the usable walk and the range do: `IsConsumableAction`'s reagent leg
/// (`0x5a9403`: the spell takes reagents), `IsAttackAction` (`0x5a96d0`: its first effect is the
/// auto-attack) and `IsAutoRepeatAction` (`0x5a9470`: it is the auto-repeat spell). A carried copy
/// lends no spell, and a template's own on-use spell comes first. The answers, for bar slot 1:
/// `IsConsumableAction`, `IsAttackAction`, `IsAutoRepeatAction`.
#[test]
fn the_bars_other_spell_readers_see_a_worn_copys_use_enchant() {
    use EnchantedCopy::*;
    const EFFECT_ATTACK: u32 = 78;
    let reagent = || SpellDisplay {
        reagents: [
            (FOOD_ITEM, 1),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
            (0, 0),
        ],
        ..rocket()
    };
    let attack = || SpellDisplay {
        effects: [EFFECT_ATTACK, 0, 0],
        ..rocket()
    };
    let answers = |copy, rocket, repeating: bool| {
        let mut app = use_enchant_app(copy, false, rocket, None);
        if repeating {
            app.insert_resource(AutoRepeatActive(Some(USE_ENCHANT_SPELL), None, None));
        }
        live_eval::<String>(
            &mut app,
            "return tostring(IsConsumableAction(1) and true or false) .. ' ' \
               .. tostring(IsAttackAction(1) and true or false) .. ' ' \
               .. tostring(IsAutoRepeatAction(1) and true or false)",
        )
    };

    assert_eq!(
        answers(Worn, rocket(), false),
        "false false false",
        "a plain spell"
    );
    assert_eq!(
        answers(Worn, reagent(), false),
        "true false false",
        "worn: the enchant's spell takes reagents"
    );
    assert_eq!(
        answers(Worn, attack(), false),
        "false true false",
        "worn: the enchant's spell is the auto-attack"
    );
    assert_eq!(
        answers(Worn, rocket(), true),
        "false false true",
        "worn: the enchant's spell repeats"
    );
    for (copy, why) in [
        (Carried, "carried only: no spell"),
        (WornTemplateSpell, "the template's on-use spell first"),
    ] {
        assert_eq!(
            answers(copy, reagent(), false),
            "false false false",
            "{why}, reagents"
        );
        assert_eq!(
            answers(copy, attack(), false),
            "false false false",
            "{why}, attack"
        );
        assert_eq!(
            answers(copy, rocket(), true),
            "false false false",
            "{why}, repeating"
        );
    }
}

/// The item whose on-use spell is `ITEM_SPELL`, carried; the one whose only use is an enchant
/// casting `ENCHANT_SPELL`, worn; and the one with neither, worn.
const USE_ITEM: u32 = 60_001;
const ENCHANTED_ITEM: u32 = 60_002;
const PLAIN_ITEM: u32 = 60_003;
const ITEM_SPELL: u32 = 61_001;
const ENCHANT_SPELL: u32 = 61_002;
const USE_ENCHANT: u32 = 3_000;

/// A use enchant row casting `ENCHANT_SPELL`.
fn use_enchants() -> crate::items::Enchants {
    let mut effects = [benilla_formats::EnchantEffect::default(); 3];
    effects[0] = benilla_formats::EnchantEffect {
        kind: 7,
        arg: ENCHANT_SPELL,
        ..Default::default()
    };
    crate::items::Enchants(
        benilla_formats::EnchantCatalog::from_rows(
            Default::default(),
            Default::default(),
            Default::default(),
        )
        .with_row(USE_ENCHANT, 0, effects),
        Default::default(),
    )
}

/// Action 1 the item with a use spell, 2 a macro bound to it, 3 the enchanted item, 4 the plain
/// one, 5 a macro bound to the enchanted item; both items' spells read as `d`. The player has
/// `power`.
fn item_spell_app(d: impl Fn() -> SpellDisplay, power: u32) -> App {
    use crate::windows::macros::MacroBoundSpells;
    use benilla_protocol::field::{
        FIELD_ITEM_ENCHANTMENT_1_1, FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY,
        FIELD_PLAYER_INV_SLOT_HEAD,
    };
    use benilla_protocol::messages::{ActionButton, ACTION_KIND_MACRO};
    use benilla_protocol::ObjectFields;
    use benilla_ui::frames::macros::run::BoundSpell;

    let mut app = food_app(false);
    let mut actions = crate::windows::action::ActionSlots::default();
    for (slot, action, kind) in [
        (0, USE_ITEM, ACTION_KIND_ITEM),
        (1, 1, ACTION_KIND_MACRO),
        (2, ENCHANTED_ITEM, ACTION_KIND_ITEM),
        (3, PLAIN_ITEM, ACTION_KIND_ITEM),
        (4, 2, ACTION_KIND_MACRO),
    ] {
        actions
            .buttons
            .insert(slot, ActionButton { slot, action, kind });
    }
    let mut bound = MacroBoundSpells::default();
    bound.0.insert(1, BoundSpell::Item(USE_ITEM));
    bound.0.insert(2, BoundSpell::Item(ENCHANTED_ITEM));
    app.insert_resource(actions).insert_resource(bound);
    let mut items = app.world_mut().resource_mut::<Items>();
    for (entry, spell) in [
        (USE_ITEM, Some(ITEM_SPELL)),
        (ENCHANTED_ITEM, None),
        (PLAIN_ITEM, None),
    ] {
        items.insert_template(
            entry,
            Some(benilla_protocol::messages::ItemInfo {
                use_spell: spell.map(|spell_id| benilla_protocol::messages::ItemUseSpell {
                    spell_id,
                    cooldown_ms: -1,
                    category: 0,
                    category_cooldown_ms: -1,
                }),
                ..crate::items::test_template("Trinket")
            }),
        );
    }
    let mut me = vec![(
        benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1 + 2,
        0xE1_u32,
    )];
    // The trinket slot and the first finger.
    for (guid, doll, entry, enchant) in [
        (0xE2_u64, 12_u16, ENCHANTED_ITEM, USE_ENCHANT),
        (0xE3, 10, PLAIN_ITEM, 0),
        (0xE1, u16::MAX, USE_ITEM, 0),
    ] {
        crate::items::test_spawn_item(
            app.world_mut(),
            guid,
            ObjectFields::from_pairs(&[
                (FIELD_OBJECT_ENTRY, entry),
                (FIELD_ITEM_STACK_COUNT, 1),
                (FIELD_ITEM_ENCHANTMENT_1_1, enchant),
            ]),
            false,
        );
        if doll != u16::MAX {
            me.push((FIELD_PLAYER_INV_SLOT_HEAD + 2 * doll, guid as u32));
        }
    }
    me.push((benilla_protocol::field::FIELD_UNIT_POWER1, power));
    set_own_fields(&mut app, &me);
    app.world_mut().resource_mut::<Spells>().catalog = benilla_formats::SpellCatalog::from_displays(
        [(ITEM_SPELL, d()), (ENCHANT_SPELL, d())]
            .into_iter()
            .collect(),
    );
    app.insert_resource(use_enchants())
        .init_resource::<super::usable_cache::UsableCaches>()
        .init_resource::<crate::ui_host::script::live::UiEvents>()
        .init_resource::<crate::spell::SummonSlots>();
    app.insert_non_send_resource(UiScript::new().unwrap());
    live_eval::<()>(
        &mut app,
        "Seen = {} \
         local f = CreateFrame('Frame') f:RegisterEvent('ACTIONBAR_SLOT_CHANGED') \
         f:SetScript('OnEvent', function(_, _, a) Seen[#Seen + 1] = a end)",
    );
    app
}

fn set_own_fields(app: &mut App, fields: &[(u16, u32)]) {
    let mut me = app
        .world_mut()
        .query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
    me.single_mut(app.world_mut())
        .expect("our player")
        .0
        .merge(benilla_protocol::ObjectFields::from_pairs(fields));
}

/// The actions `update` signalled.
fn signalled(app: &mut App, update: impl FnOnce(&mut World)) -> Vec<i64> {
    update(app.world_mut());
    crate::ui_host::script::live::fire_handler_events(app.world_mut());
    live_eval::<Vec<i64>>(app, "local out = Seen Seen = {} return out")
}

/// The aura update (`0x5aab10`) reads an item slot's spell (`0x5a8c30`), through a macro and a use
/// enchant too.
#[test]
fn an_aura_of_an_items_spell_signals_its_slots() {
    use super::slots::aura_changed;
    let mut app = item_spell_app(SpellDisplay::default, 500);
    assert_eq!(signalled(&mut app, |w| aura_changed(w, ITEM_SPELL)), [1, 2]);
    assert_eq!(
        signalled(&mut app, |w| aura_changed(w, ENCHANT_SPELL)),
        [3, 5]
    );
}

/// The companion update (`0x5aac00`) reads it too.
#[test]
fn a_companion_an_items_spell_summons_signals_its_slots() {
    const CREATURE: u32 = 700;
    const ROW: u32 = 41;
    let mut app = item_spell_app(
        || SpellDisplay {
            effects: [28, 0, 0],
            effect_misc_value: [CREATURE as i32, 0, 0],
            effect_misc_value_b: [ROW as i32, 0, 0],
            ..Default::default()
        },
        500,
    );
    app.insert_resource(crate::spell::SummonSlots(
        benilla_formats::SummonPropertiesCatalog::from_slots([(ROW, 5)]),
    ));
    let seen = signalled(&mut app, |w| super::slots::critter_changed(w, CREATURE));
    assert_eq!(seen, [1, 2, 3, 5]);
}

/// The weapon faces' updates (`0x5aa4e0`, `0x5aa550`) test the slot's spell (`0x5a96d0`,
/// `0x5a9760`), an item's among them; `IsAttackAction` answers the same.
#[test]
fn an_items_attack_spell_takes_the_weapon_updates() {
    use super::slots::update_weapon_faces;
    let mut app = item_spell_app(
        || SpellDisplay {
            effects: [78, 0, 0],
            attributes: 0x2,
            attributes_ex2: 0x20,
            ..Default::default()
        },
        500,
    );
    for ranged in [false, true] {
        let seen = signalled(&mut app, |w| update_weapon_faces(w, ranged));
        assert_eq!(seen, [1, 2, 3, 5], "ranged {ranged}");
    }
    let attack = live_eval::<Vec<bool>>(
        &mut app,
        "local out = {} for a = 1, 5 do out[a] = IsAttackAction(a) and true or false end return out",
    );
    assert_eq!(attack, [true, true, true, false, true]);
}

/// The spell removal (`0x5aab90`) clears the item slots whose spell it is.
#[test]
fn removing_an_items_spell_clears_its_slots() {
    let mut app = item_spell_app(SpellDisplay::default, 500);
    let left = |app: &App| {
        let mut slots: Vec<u8> = app
            .world()
            .resource::<crate::windows::action::ActionSlots>()
            .buttons
            .keys()
            .copied()
            .collect();
        slots.sort_unstable();
        slots
    };
    super::slots::remove_spell(app.world_mut(), ITEM_SPELL);
    assert_eq!(left(&app), [2, 3, 4]);
    super::slots::remove_spell(app.world_mut(), ENCHANT_SPELL);
    assert_eq!(left(&app), [3]);
}

/// Each action's `IsUsableAction`, as `usable,noPower`.
fn usable_pairs(app: &mut App) -> Vec<String> {
    live_eval::<Vec<String>>(
        app,
        "local out = {} for a = 1, 5 do local u, oom = IsUsableAction(a) \
         out[a] = tostring(u) .. ',' .. tostring(oom) end return out",
    )
}

/// The bar's walk (`0x5aa051`) and the power update (`0x5a8d30`) read an item slot's spell, the
/// use enchant's too; an item with neither has no power to be short of.
#[test]
fn an_item_slot_is_short_of_its_spells_power() {
    use super::usable_cache::{step, Pass};
    let costly = || SpellDisplay {
        mana_cost: 600,
        ..Default::default()
    };
    const SHORT: &str = "nil,1";
    let expected = [SHORT, SHORT, SHORT, "1,nil", SHORT];

    let mut app = item_spell_app(costly, 500);
    step(Pass::Full)(app.world_mut());
    assert_eq!(usable_pairs(&mut app), expected, "the walk");

    let mut app = item_spell_app(costly, 1000);
    step(Pass::Full)(app.world_mut());
    assert_eq!(usable_pairs(&mut app), ["1,nil"; 5]);
    set_own_fields(
        &mut app,
        &[(benilla_protocol::field::FIELD_UNIT_POWER1, 500)],
    );
    step(Pass::Power)(app.world_mut());
    assert_eq!(usable_pairs(&mut app), expected, "the power update");
}

/// The per-slot verbs read a use enchant's spell (`0x5a89b0`), and `GetActionCooldown` reads the
/// worn copy by it (`0x5a8ea0`, `0x8090c0`).
#[test]
fn the_slot_verbs_read_a_use_enchants_spell() {
    let mut app = item_spell_app(
        || SpellDisplay {
            reagents: [
                (FOOD_ITEM, 1),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
                (0, 0),
            ],
            ..Default::default()
        },
        500,
    );
    app.world_mut()
        .resource_mut::<Cooldowns>()
        .apply_wire_item_cooldown(ENCHANTED_ITEM, ENCHANT_SPELL, Instant::now());
    let read = live_eval::<Vec<String>>(
        &mut app,
        "local out = {} for a = 1, 5 do local _, d = GetActionCooldown(a) \
         out[a] = tostring(IsConsumableAction(a)) .. ',' .. d end return out",
    );
    assert_eq!(read, ["1,0", "1,0", "1,30", "nil,0", "1,30"]);
}

/// The copy a use enchant is read through (`0x5a86b0`): the first worn with a use spell and
/// charges left, else the first worn.
#[test]
fn the_worn_copy_with_a_charged_enchant_is_picked_over_an_earlier_bare_one() {
    use benilla_protocol::field::{
        FIELD_ITEM_ENCHANTMENT_1_1, FIELD_OBJECT_ENTRY, FIELD_PLAYER_INV_SLOT_HEAD,
    };
    use benilla_protocol::ObjectFields;

    let mut app = item_spell_app(SpellDisplay::default, 500);
    // A bare second copy in doll slot 11, ahead of the enchanted one in 12.
    crate::items::test_spawn_item(
        app.world_mut(),
        0xE4,
        ObjectFields::from_pairs(&[(FIELD_OBJECT_ENTRY, ENCHANTED_ITEM)]),
        false,
    );
    set_own_fields(&mut app, &[(FIELD_PLAYER_INV_SLOT_HEAD + 2 * 11, 0xE4)]);
    let seen = signalled(&mut app, |w| super::slots::aura_changed(w, ENCHANT_SPELL));
    assert!(
        seen.is_empty(),
        "no charges left: the first worn, which is bare"
    );

    let copy = app.world().resource::<benilla_session::net::GuidIndex>().0[&0xE2];
    app.world_mut()
        .get_mut::<ObjectStore>(copy)
        .expect("the enchanted copy")
        .0
        .merge(ObjectFields::from_pairs(&[(
            FIELD_ITEM_ENCHANTMENT_1_1 + 2,
            1,
        )]));
    let seen = signalled(&mut app, |w| super::slots::aura_changed(w, ENCHANT_SPELL));
    assert_eq!(seen, [3, 5], "the later copy has the charged enchant");
}

/// The bar slot's count (`0x5a8a60`) and its two readers, `IsUsableAction` (`0x5a9eb4`, after the
/// full pass) and `GetActionCount` (`0x5a7d43`), as `usable,noMana|count`.
fn bar_count_answers(app: &mut App) -> String {
    full_pass(app);
    live_eval::<String>(
        app,
        "local u, oom = IsUsableAction(1) \
         return tostring(u) .. ',' .. tostring(oom) .. '|' .. GetActionCount(1)",
    )
}

/// The bar's count takes mask `0x80` (`0x5a8a9a`), which becomes `0x2c7`: the muffins count on
/// the bar in the keyring and in a currency token slot, and a broken copy counts too, which
/// `GetItemCount` and `IsUsableItem` (mask 0) pass over.
#[test]
fn the_bar_counts_an_item_in_any_place_and_any_state() {
    use benilla_protocol::field::{
        FIELD_ITEM_DURABILITY, FIELD_ITEM_MAXDURABILITY, FIELD_PLAYER_CURRENCY_TOKEN_SLOT_1,
        FIELD_PLAYER_KEYRING_SLOT_1,
    };
    for (field, place) in [
        (FIELD_PLAYER_KEYRING_SLOT_1, "the keyring"),
        (FIELD_PLAYER_CURRENCY_TOKEN_SLOT_1, "a token slot"),
    ] {
        let mut app = food_app_at(false, field);
        assert_eq!(bar_count_answers(&mut app), "1,nil|10", "{place}");
    }
    let mut app = food_app(false);
    merge_item_fields(
        &mut app,
        0xF0,
        &[(FIELD_ITEM_MAXDURABILITY, 50), (FIELD_ITEM_DURABILITY, 0)],
    );
    assert_eq!(
        bar_count_answers(&mut app),
        "1,nil|10",
        "broken, on the bar"
    );
    assert_eq!(
        live_eval::<String>(
            &mut app,
            "return GetItemCount(1487) .. ',' .. tostring(IsUsableItem(1487))"
        ),
        "0,nil",
        "broken, by id: mask 0 passes it over"
    );
}

/// An unstackable item whose base charges are below 0 counts the charges left on the copies held
/// under mask 0 (`0x5a8b08` -> `0x754d50`, `0x753f60`): the magnitude of each copy's charges at
/// its template's first on-use block, so a copy with none left reads 0 and greys the bar; a
/// broken copy's charges are not summed.
#[test]
fn a_used_up_item_counts_its_charges_left_on_the_bar() {
    use benilla_protocol::field::{
        FIELD_ITEM_DURABILITY, FIELD_ITEM_MAXDURABILITY, FIELD_ITEM_SPELL_CHARGES,
        FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY, FIELD_PLAYER_PACK_SLOT_1,
    };
    use benilla_protocol::messages::{ItemInfo, ItemSpellEntry, ItemUseSpell};
    use benilla_protocol::ObjectFields;

    let rig =
        |left: i32, second: Option<(i32, bool)>| {
            let mut app = food_app(false);
            // The on-use block second, behind an equip block, so that its own ordinal is read.
            let block = |index, trigger, charges| ItemSpellEntry {
                index,
                spell_id: if trigger == 0 { FOOD_SPELL } else { 7_597 },
                trigger,
                charges,
                cooldown_ms: -1,
                category: 0,
                category_cooldown_ms: -1,
            };
            app.world_mut().resource_mut::<Items>().insert_template(
                FOOD_ITEM,
                Some(ItemInfo {
                    spells: vec![block(0, 1, 0), block(1, 0, -3)],
                    use_spell: Some(ItemUseSpell {
                        spell_id: FOOD_SPELL,
                        cooldown_ms: -1,
                        category: 0,
                        category_cooldown_ms: -1,
                    }),
                    ..crate::items::test_template("Wand")
                }),
            );
            merge_item_fields(
                &mut app,
                0xF0,
                &[
                    (FIELD_ITEM_STACK_COUNT, 1),
                    (FIELD_ITEM_SPELL_CHARGES + 1, left as u32),
                ],
            );
            if let Some((charges, broken)) = second {
                let mut fields = vec![
                    (FIELD_OBJECT_ENTRY, FOOD_ITEM),
                    (FIELD_ITEM_STACK_COUNT, 1),
                    (FIELD_ITEM_SPELL_CHARGES + 1, charges as u32),
                ];
                if broken {
                    fields.extend([(FIELD_ITEM_MAXDURABILITY, 50), (FIELD_ITEM_DURABILITY, 0)]);
                }
                crate::items::test_spawn_item(
                    app.world_mut(),
                    0xF3,
                    ObjectFields::from_pairs(&fields),
                    false,
                );
                let mut me = app
                    .world_mut()
                    .query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
                me.single_mut(app.world_mut()).expect("our player").0.merge(
                    ObjectFields::from_pairs(&[(FIELD_PLAYER_PACK_SLOT_1 + 2, 0xF3)]),
                );
            }
            bar_count_answers(&mut app)
        };
    assert_eq!(
        rig(-2, None),
        "1,nil|2",
        "two charges left, spent ones read as their size"
    );
    assert_eq!(rig(0, None), "nil,nil|0", "none left: grey");
    assert_eq!(
        rig(-2, Some((-1, false))),
        "1,nil|3",
        "every copy held adds its own"
    );
    assert_eq!(
        rig(0, Some((-4, true))),
        "nil,nil|0",
        "a broken copy is held, but its charges are not summed: grey"
    );
}

/// An unstackable item whose use spell takes reagents counts its casts (`0x5a8b5d` ->
/// `0x7ffa30`): the least of each reagent held under mask 0 over its count per cast, the keyring
/// too; with too few for one cast it reads 0 and the bar greys.
#[test]
fn an_item_whose_use_spell_takes_reagents_counts_its_casts() {
    use benilla_protocol::field::{
        FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY, FIELD_PLAYER_KEYRING_SLOT_1,
        FIELD_PLAYER_PACK_SLOT_1,
    };
    use benilla_protocol::ObjectFields;
    const REAGENT: u32 = 17_020;
    let rig = |held: u32, field: u16| {
        let mut app = food_app(false);
        let mut reagents = [(0, 0); 8];
        reagents[0] = (REAGENT, 2);
        app.world_mut().resource_mut::<Spells>().catalog =
            benilla_formats::SpellCatalog::from_displays(
                [(
                    FOOD_SPELL,
                    SpellDisplay {
                        reagents,
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            );
        crate::items::test_spawn_item(
            app.world_mut(),
            0xF4,
            ObjectFields::from_pairs(&[
                (FIELD_OBJECT_ENTRY, REAGENT),
                (FIELD_ITEM_STACK_COUNT, held),
            ]),
            false,
        );
        let mut me = app
            .world_mut()
            .query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
        me.single_mut(app.world_mut())
            .expect("our player")
            .0
            .merge(ObjectFields::from_pairs(&[(field, 0xF4)]));
        bar_count_answers(&mut app)
    };
    assert_eq!(
        rig(5, FIELD_PLAYER_PACK_SLOT_1 + 2),
        "1,nil|2",
        "five reagents, two casts"
    );
    assert_eq!(
        rig(1, FIELD_PLAYER_PACK_SLOT_1 + 2),
        "nil,nil|0",
        "short of one cast: grey"
    );
    assert!(
        rig(4, FIELD_PLAYER_KEYRING_SLOT_1).ends_with("|2"),
        "the count reads the keyring's reagents too"
    );
}

/// A worn copy's use enchant gives the base charges (`0x5a86b0` -> `0x706f40`): a row with
/// negative charges counts the charges left in the enchant slot at the use effect's index
/// (`0x707dc0`), so the worn gloves with none left read 0 and grey, with three left read 3.
#[test]
fn a_worn_copys_use_enchant_charges_give_the_bar_count() {
    use benilla_formats::{EnchantCatalog, EnchantEffect, GemPropertiesCatalog};
    use benilla_protocol::field::FIELD_ITEM_ENCHANTMENT_1_1;
    let rig = |left: u32| {
        let mut app = use_enchant_app(EnchantedCopy::Worn, false, rocket(), None);
        let mut effects = [EnchantEffect::default(); 3];
        effects[0] = EnchantEffect {
            kind: 7,
            arg: USE_ENCHANT_SPELL,
            ..Default::default()
        };
        app.insert_resource(crate::items::Enchants(
            EnchantCatalog::from_rows(
                std::collections::HashMap::new(),
                std::collections::HashMap::new(),
                std::collections::HashMap::new(),
            )
            .with_row(3_603, u32::MAX, effects),
            GemPropertiesCatalog::default(),
        ));
        merge_item_fields(&mut app, 0xF1, &[(FIELD_ITEM_ENCHANTMENT_1_1 + 2, left)]);
        // Only the worn gloves: the muffins leave the backpack.
        let mut me = app
            .world_mut()
            .query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
        me.single_mut(app.world_mut()).expect("our player").0.merge(
            benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_PLAYER_PACK_SLOT_1,
                0,
            )]),
        );
        app.insert_non_send_resource(UiScript::new().unwrap());
        bar_count_answers(&mut app)
    };
    assert_eq!(rig(3), "1,nil|3", "three charges left in the enchant slot");
    assert_eq!(rig(0), "nil,nil|0", "none left: grey");
}

/// The reagent casts pass over the reagent entry `-2` and a count below 0 (`0x7ffa75`,
/// `0x7ffa81`), as Create Healthstone's row (5699: a Soul Shard and `-2`) has them: the bar's item
/// count (`0x5a8a60` -> `0x7ffa30`) reads the real reagent's casts. Where the casts are above 0,
/// only the count is asserted: whether the item is then lit is the usable walk's reagent test
/// (`0x80926e`-`0x80931f`), which reads the entry -2 as the free bag slots (`0x754d00` ->
/// `0x754470`) and compares signed; that walk rule is a separate fix.
#[test]
fn the_bars_item_count_passes_over_reagent_entry_minus_2() {
    use benilla_protocol::field::{
        FIELD_ITEM_STACK_COUNT, FIELD_OBJECT_ENTRY, FIELD_PLAYER_PACK_SLOT_1,
    };
    use benilla_protocol::ObjectFields;
    const SHARD: u32 = 6_265;
    let rig_row = |reagents: [(u32, u32); 8]| {
        let mut app = food_app(false);
        app.world_mut().resource_mut::<Spells>().catalog =
            benilla_formats::SpellCatalog::from_displays(
                [(
                    FOOD_SPELL,
                    SpellDisplay {
                        reagents,
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            );
        crate::items::test_spawn_item(
            app.world_mut(),
            0xF4,
            ObjectFields::from_pairs(&[(FIELD_OBJECT_ENTRY, SHARD), (FIELD_ITEM_STACK_COUNT, 3)]),
            false,
        );
        let mut me = app
            .world_mut()
            .query_filtered::<&mut ObjectStore, With<SelfPlayer>>();
        me.single_mut(app.world_mut())
            .expect("our player")
            .0
            .merge(ObjectFields::from_pairs(&[(
                FIELD_PLAYER_PACK_SLOT_1 + 2,
                0xF4,
            )]));
        bar_count_answers(&mut app)
    };
    let rig = |second: (u32, u32)| {
        let mut reagents = [(0, 0); 8];
        reagents[0] = (SHARD, 1);
        reagents[1] = second;
        rig_row(reagents)
    };
    let count = |answers: String| answers.rsplit('|').next().unwrap_or_default().to_owned();
    assert_eq!(
        count(rig((benilla_ui::frames::items::REAGENT_PASSED_OVER, 1))),
        "3",
        "entry -2 passed over: three shards, three casts"
    );
    assert_eq!(
        count(rig((SHARD + 1, (-1i32).cast_unsigned()))),
        "3",
        "a count of -1 takes nothing"
    );
    assert_eq!(
        rig((SHARD + 1, 1)),
        "nil,nil|0",
        "a real reagent not held: no cast, grey"
    );
    // The pre-loop (`0x5a8b61`-`0x5a8b7d`) takes the entry -2 as a reagent, so a row with only
    // that entry goes to the casts, which take none of it: 0, grey.
    let mut only = [(0, 0); 8];
    only[0] = (benilla_ui::frames::items::REAGENT_PASSED_OVER, 1);
    assert_eq!(
        rig_row(only),
        "nil,nil|0",
        "only entry -2: the use spell has a reagent, and no cast"
    );
}

/// `GetActionCount` of a spell slot reads its reagent casts (`0x5a7d10` -> `0x801770` ->
/// `0x7ffa30`), which pass over the reagent entry `-2` (`0x7ffa75`) and a count below 0
/// (`0x7ffa81`): the spell fed by the muffins' pairs still reads 5 casts.
#[test]
fn a_spell_slots_count_passes_over_reagent_entry_minus_2() {
    for (second, what) in [
        (
            (benilla_ui::frames::items::REAGENT_PASSED_OVER, 1),
            "entry -2",
        ),
        ((FOOD_ITEM + 1, (-1i32).cast_unsigned()), "a count of -1"),
    ] {
        let mut app = bar_app();
        // bar_app's two rows again, the muffin spell's with the second reagent.
        let mut reagents = [(0, 0); 8];
        reagents[0] = (FOOD_ITEM, 2);
        reagents[1] = second;
        app.world_mut().resource_mut::<Spells>().catalog =
            benilla_formats::SpellCatalog::from_displays(
                [
                    (
                        FOOD_SPELL,
                        SpellDisplay {
                            attributes: 0x1800_0100,
                            ..Default::default()
                        },
                    ),
                    (
                        MUFFIN_SPELL,
                        SpellDisplay {
                            reagents,
                            ..Default::default()
                        },
                    ),
                ]
                .into_iter()
                .collect(),
            );
        assert_eq!(
            live_eval::<i64>(&mut app, "return GetActionCount(2)"),
            5,
            "{what} is passed over"
        );
    }
}

/// The item update signals another item's slot whose use spell takes the updated item as a
/// reagent (`0x5aa73f`-`0x5aa7f3`), reading that item's base charges and use spell as its count
/// does: a worn copy's use enchant first (`0x5a86b0` -> `0x706f40`, `0x707c60`). The gloves'
/// template has no use spell; their enchant's spell takes the shard, so a shard's update signals
/// their two slots (the item and a macro bound to it); a spell that doesn't take it, or an enchant
/// whose charges are below 0 (`0x5aa76c`), leaves the slots alone.
#[test]
fn an_item_update_signals_a_worn_copys_use_enchant_spell_that_takes_it() {
    const SHARD: u32 = 6_265;
    let rig_charged = |takes: bool, spent_on_use: bool| {
        let mut rocket = rocket();
        if takes {
            rocket.reagents[0] = (SHARD, 1);
        }
        let mut app = use_enchant_app(EnchantedCopy::Worn, false, rocket, None);
        // The slot signal reaches Lua through the event queue, which the fixture lacks.
        app.init_resource::<crate::ui_host::script::live::UiEvents>();
        if spent_on_use {
            // The use enchant's row with charges below 0 (`0x706f40`): the leg skips it
            // (`0x5aa76c`).
            use benilla_formats::{EnchantCatalog, EnchantEffect, GemPropertiesCatalog};
            let mut effects = [EnchantEffect::default(); 3];
            effects[0] = EnchantEffect {
                kind: 7,
                arg: USE_ENCHANT_SPELL,
                ..Default::default()
            };
            app.insert_resource(crate::items::Enchants(
                EnchantCatalog::from_rows(
                    std::collections::HashMap::new(),
                    std::collections::HashMap::new(),
                    std::collections::HashMap::new(),
                )
                .with_row(3_603, u32::MAX, effects),
                GemPropertiesCatalog::default(),
            ));
        }
        live_eval::<()>(
            &mut app,
            "Seen = {} \
             local f = CreateFrame('Frame') f:RegisterEvent('ACTIONBAR_SLOT_CHANGED') \
             f:SetScript('OnEvent', function(_, _, a) Seen[#Seen + 1] = a end)",
        );
        super::slots::update_item(app.world_mut(), SHARD);
        crate::ui_host::script::live::fire_handler_events(app.world_mut());
        live_eval::<Vec<i64>>(&mut app, "return Seen")
    };
    let rig = |takes: bool| rig_charged(takes, false);
    assert_eq!(
        rig_charged(true, true),
        Vec::<i64>::new(),
        "base charges below 0: no signal"
    );
    assert_eq!(
        rig(true),
        [1, 2],
        "the gloves' item slot and macro slot signal"
    );
    assert_eq!(rig(false), Vec::<i64>::new(), "no reagent taken: no signal");
}
