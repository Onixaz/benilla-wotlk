//! The pet-usability predicate `0x5d3e80` and every verb it gates, whole client headless: each of
//! its exits alone must grey `GetPetActionsUsable`, and must stop a press, an order, both autocast
//! toggles and the drag's writes, while a pet that trips none of them takes all of it as before.

use bevy::prelude::*;

use benilla_formats::SpellDisplay;
use benilla_protocol::messages::{
    PetActionEntry, PET_ACT_COMMAND, PET_ACT_ENABLED, PET_ACT_REACTION, PET_COMMAND_ATTACK,
    PET_COMMAND_FOLLOW, PET_COMMAND_STAY, PET_REACT_AGGRESSIVE, PET_STATE_VEHICLE,
};

use crate::target::UNIT_FLAG_POSSESSED;
use benilla_session::net::{ClientCommand, Guid, GuidIndex};

use super::press_tests::{
    claw, latched, owned_pet, owned_pet_with, pet_actions, player_with, rig, Rig, CHARMEDBY, CLAW,
    FLAGS, ME, PET, SUMMONEDBY,
};
use super::PetBar;

/// `PLAYER_FARSIGHT`, low word: the view's anchor, the guid `0x5d3ec0`-`0x5d3ef3` holds against the
/// pet's.
const FARSIGHT: u16 = benilla_protocol::field::FIELD_PLAYER_FARSIGHT;
/// Some other guid than ours or the pet's.
const OTHER: u64 = 0x99;
/// A foe the Attack order can be aimed at.
const FOE: u64 = 0x77;

fn guid_pair(field: u16, guid: u64) -> [(u16, u32); 2] {
    [(field, guid as u32), (field + 1, (guid >> 32) as u32)]
}

/// The player, replaced: player-controlled, so the Attack order's validator needs no faction
/// table, and carrying `extra`.
fn set_player(rig: &mut Rig, extra: &[(u16, u32)]) {
    let world = rig.app.world_mut();
    let me = world.resource::<GuidIndex>().0[&ME];
    let mut fields = vec![(FLAGS, 0x8)];
    fields.extend_from_slice(extra);
    world.entity_mut(me).insert(player_with(&fields));
}

/// The pet, replaced by [`owned_pet_with`] `extra`: alive, so the Attack order's validator passes.
fn set_pet(rig: &mut Rig, extra: &[(u16, u32)]) {
    let world = rig.app.world_mut();
    let pet = world.resource::<GuidIndex>().0[&PET];
    let mut fields = vec![
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
        (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
    ];
    fields.extend_from_slice(extra);
    world.entity_mut(pet).insert(owned_pet_with(&fields));
}

const ATTACK: u32 = PET_COMMAND_ATTACK | ((PET_ACT_COMMAND as u32) << 24);
const FOLLOW: u32 = PET_COMMAND_FOLLOW | ((PET_ACT_COMMAND as u32) << 24);
const STAY: u32 = PET_COMMAND_STAY | ((PET_ACT_COMMAND as u32) << 24);
const AGGRESSIVE: u32 = PET_REACT_AGGRESSIVE | ((PET_ACT_REACTION as u32) << 24);
const CLAW_WORD: u32 = CLAW | ((PET_ACT_ENABLED as u32) << 24);

/// A usable pet on a bar with Claw (autocast on) in slot 1, and in the pet's book, with the foe
/// selected for the Attack order. Fed once, so the VM holds what the bar last pushed.
fn scene() -> Rig {
    let mut rig = rig(vec![(CLAW, claw())], &[CLAW], Some(owned_pet()));
    set_player(&mut rig, &[]);
    set_pet(&mut rig, &[]);
    let world = rig.app.world_mut();
    world.resource_mut::<PetBar>().spells.spells = vec![PetActionEntry::from(CLAW_WORD)];
    let foe = world
        .spawn((
            Guid(FOE),
            Transform::default(),
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            ])),
        ))
        .id();
    world.resource_mut::<GuidIndex>().0.insert(FOE, foe);
    *world.resource_mut::<crate::target::Selection>() = crate::target::Selection {
        target: Some(foe),
        guid: Some(FOE),
        ..Default::default()
    };
    rig.frame();
    rig
}

/// One state of the world to try every verb in.
struct Case {
    name: &'static str,
    apply: fn(&mut Rig),
    /// What `0x5d3e80` answers.
    usable: bool,
    /// Whether `PickupPetAction`'s own gate lets the drag start: the pet's object must resolve and
    /// not be `UNIT_FLAG_POSSESSED`, which is no exit of the predicate, whose possession never
    /// blocks and whose unresolved pet is one of its exits.
    draggable: bool,
}

/// One way `0x5d3e80` answers zero, and nothing else changed.
type Exit = (&'static str, fn(&mut Rig));

/// Every exit of the predicate, each alone, in the order the bytes take them.
const EXITS: [Exit; 11] = [
    ("the active player does not resolve (0x5d3ea4)", |rig| {
        rig.app
            .world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .remove(&ME);
    }),
    ("the player is charmed (0x5d3eb0)", |rig| {
        set_player(rig, &guid_pair(CHARMEDBY, OTHER));
    }),
    (
        "the player's far sight is on another unit (0x5d3ec0)",
        |rig| set_player(rig, &guid_pair(FARSIGHT, OTHER)),
    ),
    ("the pet does not resolve (0x5d3f3c)", |rig| {
        rig.app
            .world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .remove(&PET);
    }),
    ("the pet is summoned by another (0x5d3f5b)", |rig| {
        set_pet(rig, &guid_pair(SUMMONEDBY, OTHER));
    }),
    (
        "the pet has no summoner, whatever created it (0x5d3f5b)",
        |rig| set_pet(rig, &guid_pair(SUMMONEDBY, 0)),
    ),
    (
        "the pet is charmed by another, summoned by us (0x5d3f4f)",
        |rig| set_pet(rig, &guid_pair(CHARMEDBY, OTHER)),
    ),
    ("the pet is stunned (0x5d3310)", |rig| {
        set_pet(rig, &[(FLAGS, 0x0004_0000)]);
    }),
    ("the pet is confused (0x5d3310)", |rig| {
        set_pet(rig, &[(FLAGS, 0x0040_0000)]);
    }),
    ("the pet is fleeing (0x5d3310)", |rig| {
        set_pet(rig, &[(FLAGS, 0x0080_0000)]);
    }),
    ("a vehicle's bar we do not ride (0x5d3f77)", |rig| {
        rig.app.world_mut().resource_mut::<PetBar>().spells.state |= PET_STATE_VEHICLE;
    }),
];

/// Pets that trip none of the exits, however much like one: each still works.
const USABLE: [Exit; 5] = [
    ("an untouched pet", |_| {}),
    ("far sight on the pet itself, Eyes of the Beast", |rig| {
        set_player(rig, &guid_pair(FARSIGHT, PET));
    }),
    (
        "the pet charmed by us and summoned by another: the charmed-by wins",
        |rig| {
            let mut fields = guid_pair(CHARMEDBY, ME).to_vec();
            fields.extend(guid_pair(SUMMONEDBY, OTHER));
            set_pet(rig, &fields);
        },
    ),
    ("the pet possessed, which greys nothing", |rig| {
        set_pet(rig, &[(FLAGS, UNIT_FLAG_POSSESSED)]);
    }),
    ("the pet in combat", |rig| set_pet(rig, &[(FLAGS, 0x0800)])),
];

/// Every exit alone, then every pet that trips none: the cases the rest of the file runs each
/// verb over.
fn all_cases() -> impl Iterator<Item = Case> {
    let usable = USABLE.iter().map(|&(name, apply)| Case {
        name,
        apply,
        usable: true,
        draggable: !name.contains("possessed"),
    });
    let exits = EXITS.iter().map(|&(name, apply)| Case {
        name,
        apply,
        usable: false,
        // Every other exit still lifts the action; only a pet that does not resolve returns first.
        draggable: !name.starts_with("the pet does not resolve"),
    });
    usable.chain(exits)
}

/// What a press did, by name, so one assert says which effect leaked and for which case.
fn effects(rig: &Rig, sent: Vec<ClientCommand>) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = sent
        .iter()
        .map(|c| match c {
            ClientCommand::PetAction { .. } => "PetAction",
            ClientCommand::PetCancelAura { .. } => "PetCancelAura",
            _ => "another command",
        })
        .collect();
    if !rig.pet_list_untouched() {
        out.push("a GCD armed");
    }
    out
}

/// `f` on the rig's VM with the world lent, as every call into Lua is.
fn ui<R>(rig: &mut Rig, f: impl FnOnce(&mut benilla_ui::script::UiScript) -> R) -> R {
    crate::ui_host::script::live::with_live_world(rig.app.world_mut(), f).expect("the rig's VM")
}

/// `GetPetActionsUsable()` as the Lua reads it after the feed ran.
fn usable_answer(rig: &mut Rig) -> bool {
    rig.frame();
    ui(rig, |s| {
        s.eval::<bool>("return GetPetActionsUsable() ~= nil")
            .unwrap()
    })
}

/// `0x5d53c0`: the display answers nil for each exit alone, and 1 for every pet that trips none.
#[test]
fn each_exit_alone_makes_get_pet_actions_usable_nil() {
    for Case {
        name,
        apply,
        usable,
        ..
    } in all_cases()
    {
        let mut rig = scene();
        apply(&mut rig);
        assert_eq!(usable_answer(&mut rig), usable, "{name}");
    }
}

/// `0x5d4210`: a spell press, and the orders: every one leaves at the gate, before the aura cancel,
/// the latch, the GCD and the send.
#[test]
fn each_exit_alone_stops_a_press_and_every_order() {
    for Case {
        name,
        apply,
        usable,
        ..
    } in all_cases()
    {
        let mut rig = scene();
        apply(&mut rig);
        rig.frame();
        let before = latched(&rig);

        let cast = rig.press(1);
        let sent = rig.sent();
        let got = effects(&rig, sent);
        if usable {
            // A possessed unit's press forks to the cast ladder (`0x5d4413`), sending nothing here.
            let forked = matches!(cast, super::PetCast::CastAsPet { .. });
            assert!(
                got.contains(&"PetAction") || forked,
                "{name}: a spell press: {got:?}"
            );
        } else {
            assert_eq!(got, Vec::<&str>::new(), "{name}: a spell press");
            assert_eq!(latched(&rig), before, "{name}: nothing latched");
        }

        for (word, order) in [
            (FOLLOW, "Follow"),
            (STAY, "Stay"),
            (AGGRESSIVE, "Aggressive"),
            (ATTACK, "Attack"),
        ] {
            let before = latched(&rig);
            rig.order(word);
            let sent = rig.sent();
            let went = sent
                .iter()
                .any(|c| matches!(c, ClientCommand::PetAction { packed, .. } if *packed == word));
            assert_eq!(went, usable, "{name}: {order} sends only on a usable pet");
            if !usable {
                assert_eq!(latched(&rig), before, "{name}: {order} latched nothing");
            }
        }
    }
}

/// `0x5d66f0`: the bar toggle flips and sends inside the call, only for a usable pet.
#[test]
fn each_exit_alone_stops_the_bars_autocast_toggle() {
    for Case {
        name,
        apply,
        usable,
        ..
    } in all_cases()
    {
        let mut rig = scene();
        apply(&mut rig);
        rig.frame();
        let word = rig.app.world().resource::<PetBar>().spells.bar[0];

        ui(&mut rig, |s| s.run("TogglePetAutocast(1)").unwrap());

        let sent = rig.sent();
        let flipped = rig.app.world().resource::<PetBar>().spells.bar[0] != word;
        assert_eq!(flipped, usable, "{name}: the word flips only when usable");
        assert_eq!(
            sent.iter()
                .filter(|c| matches!(c, ClientCommand::PetSetAction { .. }))
                .count(),
            usize::from(usable),
            "{name}: the toggle is sent only when usable"
        );
    }
}

/// `0x5d5e10`: the book toggle flips, sends and repaints inside the call, only for a usable pet.
#[test]
fn each_exit_alone_stops_the_pet_books_autocast_toggle() {
    for Case {
        name,
        apply,
        usable,
        ..
    } in all_cases()
    {
        let mut rig = scene();
        apply(&mut rig);
        rig.frame();
        let word = rig.app.world().resource::<PetBar>().spells.spells[0];

        ui(&mut rig, |s| {
            s.run("ToggleSpellAutocast(1, BOOKTYPE_PET)").unwrap()
        });

        let sent = rig.sent();
        let repainted = rig.frame().iter().any(|e| e == "PET_BAR_UPDATE");
        let bar = rig.app.world().resource::<PetBar>();
        assert_eq!(
            bar.spells.spells[0] != word,
            usable,
            "{name}: the book's word flips only when usable"
        );
        assert_eq!(
            repainted, usable,
            "{name}: the bar repaints only when usable (`0x5d5fe8`)"
        );
        assert_eq!(
            sent.iter()
                .filter(|c| matches!(c, ClientCommand::PetSpellAutocast { .. }))
                .count(),
            usize::from(usable),
            "{name}: the toggle is sent only when usable"
        );
    }
}

/// Both toggles send, then signal inside the call (`0x5d5deb` then `0x5d5e01`, `0x5d5fdc` then `0x5d5fe8`): the next verb reads the new bit, and a handler's own send follows on the wire.
#[test]
fn both_toggles_send_then_signal_inside_the_call() {
    for (toggle, read, nested, first) in [
        (
            "ToggleSpellAutocast(1, BOOKTYPE_PET)",
            "select(2, GetSpellAutocast(1, BOOKTYPE_PET))",
            "TogglePetAutocast(1)",
            "book",
        ),
        (
            "TogglePetAutocast(1)",
            "select(7, GetPetActionInfo(1))",
            "ToggleSpellAutocast(1, BOOKTYPE_PET)",
            "bar",
        ),
    ] {
        let mut rig = scene();
        rig.frame();
        let _ = rig.sent();
        let (before, in_handler) = ui(&mut rig, |s| {
            s.run(&format!(
                "NESTED = nil local f = CreateFrame('Frame') f:RegisterEvent('PET_BAR_UPDATE')                  f:SetScript('OnEvent', function() if NESTED == nil then NESTED = {read} or 0 {nested} end end)"
            ))
            .unwrap();
            s.eval::<(i64, i64)>(&format!("local b = {read} or 0 {toggle} return b, NESTED"))
                .unwrap()
        });
        assert_ne!(
            before, in_handler,
            "{first}: the handler inside the call reads the new bit"
        );
        let kinds: Vec<&str> = rig
            .sent()
            .iter()
            .filter_map(|c| match c {
                ClientCommand::PetSpellAutocast { .. } => Some("book"),
                ClientCommand::PetSetAction { .. } => Some("bar"),
                _ => None,
            })
            .collect();
        let second = if first == "book" { "bar" } else { "book" };
        assert_eq!(
            kinds,
            vec![first, second],
            "the toggle's packet leads its handler's"
        );
    }
}

/// `0x5d46f0`: the pet menu's Dismiss hands its command word to the dispatcher, so it is refused
/// at `0x5d4210` like any other order.
#[test]
fn each_exit_alone_stops_the_menus_dismiss() {
    const DISMISS: u32 = 0x0700_0003;
    for Case {
        name,
        apply,
        usable,
        ..
    } in all_cases()
    {
        let mut rig = scene();
        apply(&mut rig);
        rig.frame();

        ui(&mut rig, |s| s.run("PetDismiss()").unwrap());

        let went = rig
            .sent()
            .iter()
            .any(|c| matches!(c, ClientCommand::PetAction { packed, .. } if *packed == DISMISS));
        assert_eq!(went, usable, "{name}: Dismiss sends only on a usable pet");
    }
}

/// From the drop and the pickup's blank: lifting Claw and dropping it on the next slot writes and
/// sends nothing on an unusable pet, and two writes on a usable one.
#[test]
fn each_exit_alone_stops_the_drags_writes() {
    for Case {
        name,
        apply,
        usable,
        draggable,
    } in all_cases()
    {
        let writes = usable && draggable;
        let mut rig = scene();
        apply(&mut rig);
        rig.frame();
        let bar_before = rig.app.world().resource::<PetBar>().spells.bar;

        ui(&mut rig, |s| {
            s.run("PickupPetAction(1) PickupPetAction(2)").unwrap();
        });

        let sent = rig.sent();
        let bar = rig.app.world().resource::<PetBar>().spells.bar;
        assert_eq!(
            sent.iter()
                .filter(|c| matches!(c, ClientCommand::PetSetAction { .. }))
                .count(),
            if writes { 2 } else { 0 },
            "{name}: the pickup's blank and the drop send only when usable"
        );
        assert_eq!(
            bar != bar_before,
            writes,
            "{name}: the bar's words move only when usable"
        );
    }
}

/// `PickupPetAction` looks the pet up and returns at once with no object, then again on
/// `UNIT_FLAG_POSSESSED`, so a drag from an unstreamed or a possessed pet's bar lifts nothing.
/// Every other state lifts the action, an unusable pet included: the bar write refuses only the
/// pickup's blank, never the lift.
#[test]
fn the_pickup_lifts_only_with_the_pets_object_held_and_not_possessed() {
    for Case {
        name,
        apply,
        draggable,
        ..
    } in all_cases()
    {
        let mut rig = scene();
        apply(&mut rig);
        rig.frame();

        ui(&mut rig, |s| s.run("PickupPetAction(1)").unwrap());
        let held = ui(&mut rig, |s| {
            matches!(
                s.cursor_payload(),
                Some(benilla_ui::script::CursorPayload::PetAction(c)) if c.src_slot == 1
            )
        });
        assert_eq!(
            held, draggable,
            "{name}: the action is lifted onto the cursor"
        );
    }
}

/// The same lookup sits above the cursor fork, so a held action is neither dropped nor cleared
/// while the pet's object is gone: the drop's `ClearCursor` is past it.
#[test]
fn a_held_action_stays_held_while_the_pet_is_out_of_view() {
    let mut rig = scene();
    ui(&mut rig, |s| s.run("PickupPetAction(1)").unwrap());
    rig.app
        .world_mut()
        .resource_mut::<GuidIndex>()
        .0
        .remove(&PET);
    rig.frame();
    let _ = rig.sent();

    ui(&mut rig, |s| s.run("PickupPetAction(2)").unwrap());

    assert!(
        matches!(
            ui(&mut rig, |s| s.cursor_payload()),
            Some(benilla_ui::script::CursorPayload::PetAction(c)) if c.src_slot == 1
        ),
        "the payload is still on the cursor"
    );
    assert!(
        !rig.sent()
            .iter()
            .any(|c| matches!(c, ClientCommand::PetSetAction { .. })),
        "and nothing was written"
    );
}

/// The whole default UI on the rig's world in place of its listening VM: the stock pet bar, and
/// the fed pet under it.
fn with_stock_ui(rig: &mut Rig) {
    let mut script = benilla_ui::script::UiScript::new().expect("a VM");
    script.set_screen_size(1024.0, 768.0);
    // The in-game UI loads on world entry, so a player exists.
    crate::ui_host::script::test_ui::load_stock_ui(&mut script);
    rig.app.world_mut().insert_non_send_resource(script);
    // The stock bar shows only while `UnitIsVisible("pet")` (`PetActionBarFrame.lua`): our summon names the pet (`0x60acd0`), read at the call.
    set_player(
        rig,
        &guid_pair(benilla_protocol::field::FIELD_UNIT_SUMMON, PET),
    );
    // The bar arrives by its packet, whose setter fires `UNIT_PET` and `PET_BAR_UPDATE`.
    let spells = std::mem::take(&mut rig.app.world_mut().resource_mut::<PetBar>().spells);
    crate::net::handlers::dispatch(
        rig.app.world_mut(),
        vec![benilla_protocol::SessionEvent::PetSpells(Box::new(spells))],
    );
}

/// The pet's flags field moved: its unit watch fires `UNIT_FLAGS` for the `"pet"` token (#1266 builds it from the values update), and the stock bar repaints off it, reading at that call.
fn flags_moved(rig: &mut Rig) {
    rig.feed.run(rig.app.world_mut());
    ui(rig, |s| {
        s.fire_event(
            "UNIT_FLAGS",
            vec![benilla_ui::script::ScriptValue::Str("pet".into())],
        );
    });
}

/// The feeds, then the VM's clock and layout, so the bar's slide and repaint have happened.
fn settle(rig: &mut Rig) {
    rig.feed.run(rig.app.world_mut());
    ui(rig, |s| {
        for _ in 0..3 {
            s.tick(0.05);
        }
        s.resolve();
    });
}

/// Whether the button's icon quad draws greyscale: `PetActionBar_Update`'s `SetDesaturation` on
/// `PetActionButton1Icon` (`PetActionBarFrame.lua:129-134`).
fn icon_is_grey(rig: &mut Rig, icon: &str) -> bool {
    ui(rig, |s| {
        s.extract()
            .iter()
            .find_map(|q| match &q.content {
                benilla_ui::script::QuadContent::Texture {
                    path: Some(p),
                    desaturated,
                    ..
                } if p == icon => Some(*desaturated),
                _ => None,
            })
            .unwrap_or_else(|| panic!("the icon {icon} is on screen"))
    })
}

/// A left click on `PetActionButton1`, at its own centre, its calls applied inside it.
fn click_first_button(rig: &mut Rig) {
    let (x, y): (f32, f32) = ui(rig, |s| {
        s.eval("return PetActionButton1:GetCenter()").unwrap()
    });
    ui(rig, |s| {
        s.mouse_button(x, y, "LeftButton", true);
        s.mouse_button(x, y, "LeftButton", false);
    });
}

/// With the default UI loaded, the stock bar reads `GetPetActionsUsable` for its icons and clicks
/// `CastPetAction` whatever it answered, so the engine's gate is the only one: a stunned pet's bar
/// greys, and clicking it sends nothing (`0x5d4210`), where the same click on the pet before it was
/// stunned went out.
#[test]
fn the_stock_bar_greys_a_stunned_pet_and_its_click_sends_nothing() {
    benilla_formats::wow_data_or_skip!();
    const ICON: &str = "Interface\\Icons\\Ability_Druid_Rake";
    let display = benilla_formats::SpellDisplay {
        icon: Some(ICON.into()),
        ..claw()
    };
    let mut rig = rig(vec![(CLAW, display)], &[CLAW], Some(owned_pet()));
    with_stock_ui(&mut rig);
    settle(&mut rig);

    assert!(
        !icon_is_grey(&mut rig, ICON),
        "a usable pet's icon is in colour"
    );
    click_first_button(&mut rig);
    assert_eq!(
        pet_actions(&rig.sent()),
        1,
        "and its button presses, as before"
    );

    set_pet(&mut rig, &[(FLAGS, 0x0004_0000)]);
    flags_moved(&mut rig);
    settle(&mut rig);
    assert!(icon_is_grey(&mut rig, ICON), "a stunned pet's bar greys");
    let before = latched(&rig);
    click_first_button(&mut rig);
    assert!(
        rig.sent().is_empty(),
        "the click on the greyed button sends nothing"
    );
    assert_eq!(latched(&rig), before);

    // The same click again once the stun ends.
    set_pet(&mut rig, &[]);
    flags_moved(&mut rig);
    settle(&mut rig);
    assert!(!icon_is_grey(&mut rig, ICON));
    click_first_button(&mut rig);
    assert_eq!(pet_actions(&rig.sent()), 1);
}

/// `0x5d3310` reads three flags and never the pet's health: a dead pet's bar is usable, its press
/// goes out, and only the Attack order's own validator refuses it.
#[test]
fn a_dead_pet_is_still_usable() {
    let mut rig = scene();
    set_pet(&mut rig, &[(benilla_protocol::field::FIELD_UNIT_HEALTH, 0)]);

    assert!(usable_answer(&mut rig));
    rig.press(1);
    assert_eq!(pet_actions(&rig.sent()), 1, "the spell press goes out");
    rig.order(FOLLOW);
    assert_eq!(pet_actions(&rig.sent()), 1, "and so does Follow");
    rig.order(ATTACK);
    assert_eq!(
        pet_actions(&rig.sent()),
        0,
        "the attack validator refuses the dead actor, past the gate"
    );
}

/// The predicate on its own, over every field it reads, so the exit table above is what the
/// function says and not what the rig happens to build.
#[test]
fn the_predicate_reads_exactly_the_reference_fields() {
    use super::usable::actions_usable;
    let store = |fields: &[(u16, u32)]| {
        benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(fields))
    };
    let bar = PetBar {
        spells: benilla_protocol::messages::PetSpells {
            pet_guid: PET,
            ..Default::default()
        },
        ..Default::default()
    };
    let me = Some(ME);
    let player = store(&[(benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19)]);
    let pet = owned_pet();

    assert!(actions_usable(&bar, me, Some(&player), Some(&pet), None));
    assert!(!actions_usable(&bar, None, Some(&player), Some(&pet), None));
    assert!(!actions_usable(&bar, me, None, Some(&pet), None));
    assert!(!actions_usable(&bar, me, Some(&player), None, None));

    // The owner is `CHARMEDBY` when set, else `SUMMONEDBY`, and never `CREATEDBY`.
    let created_only = store(&[
        (benilla_protocol::field::FIELD_UNIT_CREATEDBY, ME as u32),
        (benilla_protocol::field::FIELD_UNIT_CREATEDBY + 1, 0),
    ]);
    assert!(!actions_usable(
        &bar,
        me,
        Some(&player),
        Some(&created_only),
        None
    ));
    let unowned = store(&[]);
    assert!(!actions_usable(
        &bar,
        me,
        Some(&player),
        Some(&unowned),
        None
    ));

    // A far-sight guid of zero is no view; the pet's own guid is the one that stays usable.
    let zero_view = store(&[(FARSIGHT, 0), (FARSIGHT + 1, 0)]);
    assert!(actions_usable(&bar, me, Some(&zero_view), Some(&pet), None));
    let on_pet = store(&[(FARSIGHT, PET as u32), (FARSIGHT + 1, 0)]);
    assert!(actions_usable(&bar, me, Some(&on_pet), Some(&pet), None));
    let elsewhere = store(&[(FARSIGHT, OTHER as u32), (FARSIGHT + 1, 0)]);
    assert!(!actions_usable(
        &bar,
        me,
        Some(&elsewhere),
        Some(&pet),
        None
    ));
    // The high word counts: a view whose low word is the pet's and whose high word is not.
    let high_only = store(&[(FARSIGHT, PET as u32), (FARSIGHT + 1, 1)]);
    assert!(!actions_usable(
        &bar,
        me,
        Some(&high_only),
        Some(&pet),
        None
    ));

    // Each of the three flags alone, and no other.
    for flag in [0x0004_0000, 0x0040_0000, 0x0080_0000] {
        let hurt = owned_pet_with(&[(FLAGS, flag)]);
        assert!(
            !actions_usable(&bar, me, Some(&player), Some(&hurt), None),
            "flag {flag:#x} disables"
        );
    }
    let possessed = owned_pet_with(&[(FLAGS, UNIT_FLAG_POSSESSED)]);
    assert!(actions_usable(
        &bar,
        me,
        Some(&player),
        Some(&possessed),
        None
    ));

    let mut disabled = PetBar {
        spells: bar.spells.clone(),
        ..Default::default()
    };
    disabled.spells.state |= PET_STATE_VEHICLE;
    assert!(!actions_usable(
        &disabled,
        me,
        Some(&player),
        Some(&pet),
        None
    ));
    // A vehicle's bar works only while we ride that very pet (`0x5d3f77`).
    assert!(actions_usable(
        &disabled,
        me,
        Some(&player),
        Some(&pet),
        Some(PET)
    ));
    assert!(!actions_usable(
        &disabled,
        me,
        Some(&player),
        Some(&pet),
        Some(OTHER)
    ));
    assert!(actions_usable(
        &bar,
        me,
        Some(&player),
        Some(&pet),
        Some(OTHER)
    ));
}

/// `0x5d3fd0` per slot: an order follows the bar's predicate; a spell asks it without the control
/// test, then refuses a stun, fear or confusion its `AttributesEx5` does not exempt, then asks the
/// usable walk.
#[test]
fn a_slot_is_usable_as_its_kind_and_the_spells_exemptions_say() {
    use super::usable::slot_usable;
    let order = PetActionEntry::from(PET_COMMAND_FOLLOW | (u32::from(PET_ACT_COMMAND) << 24));
    let spell = PetActionEntry::from(CLAW | (u32::from(PET_ACT_ENABLED) << 24));
    let mut d = benilla_formats::SpellDisplay::default();
    let pet = owned_pet();
    let walk_ok = |_: &benilla_formats::SpellDisplay, _: &benilla_session::net::ObjectStore| true;

    assert!(slot_usable(order, None, true, None, walk_ok));
    assert!(!slot_usable(order, None, false, Some(&pet), walk_ok));
    assert!(slot_usable(spell, Some(&d), false, Some(&pet), walk_ok));
    assert!(
        !slot_usable(spell, Some(&d), true, None, walk_ok),
        "no pet past the gate"
    );
    assert!(
        !slot_usable(spell, None, true, Some(&pet), walk_ok),
        "no record"
    );
    assert!(!slot_usable(spell, Some(&d), true, Some(&pet), |_, _| {
        false
    }));

    // Each state alone greys a spell, unless its own exemption bit is set.
    for (flag, exempt) in [
        (0x4_0000, 0x8),
        (0x80_0000, 0x2_0000),
        (0x40_0000, 0x4_0000),
    ] {
        let hurt = owned_pet_with(&[(FLAGS, flag)]);
        d.attributes_ex5 = 0;
        assert!(
            !slot_usable(spell, Some(&d), true, Some(&hurt), walk_ok),
            "{flag:#x}"
        );
        d.attributes_ex5 = exempt;
        assert!(
            slot_usable(spell, Some(&d), true, Some(&hurt), walk_ok),
            "{flag:#x} exempt"
        );
    }
}

/// `PetAbandon` (`0x5d4900`) sends `CMSG_PET_ABANDON`, then lists the stable again while a stable
/// master is held, and only then.
#[test]
fn an_abandon_at_a_stable_master_lists_the_stable_again() {
    const MASTER: u64 = 0x5_0000;
    for at_stable in [false, true] {
        let mut rig = scene();
        if at_stable {
            rig.app
                .world_mut()
                .resource_mut::<crate::windows::stable::StableOpen>()
                .open(MASTER, 0, Vec::new());
        }
        rig.frame();
        ui(&mut rig, |s| s.run("PetAbandon()").unwrap());
        let sent = rig.sent();
        assert!(sent
            .iter()
            .any(|c| matches!(c, ClientCommand::PetAbandon { pet_guid } if *pet_guid == PET)));
        let relisted = sent
            .iter()
            .any(|c| matches!(c, ClientCommand::ListStabledPets { npc } if *npc == MASTER));
        assert_eq!(relisted, at_stable, "at a stable master: {at_stable}");
    }
}

/// The bar's words with `word` in slot 3 and `state` as the pet's mode and orders word, fed once.
fn scene_with(word: u32, state: u32) -> Rig {
    let mut rig = scene();
    let mut bar = rig.app.world_mut().resource_mut::<PetBar>();
    bar.spells.bar[2] = PetActionEntry::from(word);
    bar.spells.state = state;
    rig.frame();
    let _ = rig.sent();
    rig
}

/// A Stay, Follow or reaction order latches, signals and sends inside the call (`0x5d453b`, `0x5d448e`, `0x5d4530`, `0x5d4556`): a handler of its `PET_BAR_UPDATE` and the next verb in the chunk both read the new word, and the packet is out before the verb returns.
#[test]
fn an_order_latches_signals_and_sends_inside_the_call() {
    let follow_state = PET_COMMAND_FOLLOW << 8;
    for (verb, word, state) in [
        ("PetFollow()", FOLLOW, 0),
        ("PetWait()", STAY, follow_state),
        ("PetAggressiveMode()", AGGRESSIVE, 0),
        ("CastPetAction(3)", FOLLOW, 0),
    ] {
        let mut rig = scene_with(word, state);
        let read = "(select(5, GetPetActionInfo(3)) and 1 or 0)";
        let (before, nested, after, queued) = ui(&mut rig, |s| {
            s.run(&format!(
                "NESTED = nil local f = CreateFrame('Frame') f:RegisterEvent('PET_BAR_UPDATE') f:SetScript('OnEvent', function() if NESTED == nil then NESTED = {read} end end)"
            ))
            .unwrap();
            let got = s
                .eval::<(i64, i64, i64)>(&format!(
                    "local b = {read} {verb} return b, NESTED or -1, {read}"
                ))
                .unwrap();
            (got.0, got.1, got.2, s.take_script_calls().len())
        });
        assert_eq!((before, nested, after), (0, 1, 1), "{verb}");
        assert_eq!(queued, 0, "{verb}: nothing is left to the script calls");
        let sent = rig.sent();
        assert!(
            matches!(
                sent.as_slice(),
                [ClientCommand::PetAction { pet_guid: PET, packed, target_guid: FOE }] if *packed == word
            ),
            "{verb}: {sent:?}"
        );
    }
}

/// The latch signals the bar before the press sends (`0x5d300c`, `0x5d3041`, `0x5d4530` before `0x5d4556`): a press a `PET_BAR_UPDATE` listener makes goes out ahead of the press that signalled, inside the verb or through its script call.
#[test]
fn a_pet_bar_listeners_press_sends_before_the_press_that_signalled() {
    for (verb, word) in [("PetFollow()", FOLLOW), ("PetAttack()", ATTACK)] {
        let mut rig = scene_with(word, 0);
        ui(&mut rig, |s| {
            s.run(
                "NESTED = nil local f = CreateFrame('Frame') f:RegisterEvent('PET_BAR_UPDATE') f:SetScript('OnEvent', function() if NESTED == nil then NESTED = 1 PetAggressiveMode() end end)",
            )
            .unwrap();
            s.run(verb).unwrap();
        });
        let words: Vec<u32> = rig
            .sent()
            .into_iter()
            .filter_map(|c| match c {
                ClientCommand::PetAction { packed, .. } => Some(packed),
                _ => None,
            })
            .collect();
        assert_eq!(words, [AGGRESSIVE, word], "{verb}");
    }
}

/// `/target` then `/petfollow` in one chunk: the selection setter commits before `TargetUnit`
/// returns (`0x524bf0`), so the follow sends at the new selection (`0x5d4240` reads it then).
#[test]
fn an_order_after_a_select_sends_at_the_new_selection() {
    let mut rig = scene_with(FOLLOW, 0);
    let queued = ui(&mut rig, |s| {
        s.run("TargetUnit('player') PetFollow()").unwrap();
        s.take_script_calls()
    });
    assert!(
        queued.is_empty(),
        "both applied inside their calls: {queued:?}"
    );
    let sent = rig.sent();
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::PetAction {
                packed: FOLLOW,
                target_guid: ME,
                ..
            }
        )),
        "{sent:?}"
    );
}

/// Attack applies inside its call: its validator's pick writes the selection and the TAB history
/// (`0x5d4500`), then any pet's pass raises the global (`0x5d4509`), so `IsPetAttackActive` after it
/// in the same chunk reads true.
#[test]
fn an_attack_order_raises_the_global_inside_the_call() {
    let mut rig = scene_with(ATTACK, 0);
    let (in_call, queued) = ui(&mut rig, |s| {
        let a = s
            .eval::<bool>("PetAttack() return IsPetAttackActive()")
            .unwrap();
        (a, s.take_script_calls())
    });
    assert!(in_call, "the global is up before the verb returns");
    assert!(queued.is_empty(), "{queued:?}");
    assert!(rig.app.world().resource::<PetBar>().attacking);
    let sent = rig.sent();
    assert!(
        sent.iter().any(|c| matches!(
            c,
            ClientCommand::PetAction {
                packed: ATTACK,
                target_guid: FOE,
                ..
            }
        )),
        "{sent:?}"
    );
}

/// `PetDismiss` acts inside its call (`0x5d46f0`): the Dismiss order is out and `PET_DISMISS_START` fired, with its 10 s, before the verb returns (`0x5d48be`, `0x5d48c3`); `PetAbandon` sends under the head and `PetRename` checks and sends inside theirs (`0x5d4900`, `0x5d5670`), and a refused rename's message is queued in the call.
#[test]
fn the_menu_verbs_act_inside_the_call() {
    let mut rig = scene();
    let _ = rig.sent();
    let (started, queued) = ui(&mut rig, |s| {
        s.run("STARTED = nil local f = CreateFrame('Frame') f:RegisterEvent('PET_DISMISS_START') f:SetScript('OnEvent', function(_, _, ms) STARTED = ms end)")
            .unwrap();
        let started = s
            .eval::<Option<i64>>("PetDismiss() return STARTED")
            .unwrap();
        (started, s.take_pet_gives_up())
    });
    assert_eq!(started, Some(10_000));
    assert_eq!(queued, (0, 0), "nothing is left to the drain");
    let dismiss = 3 | ((PET_ACT_COMMAND as u32) << 24);
    let sent = rig.sent();
    assert!(
        matches!(
            sent.as_slice(),
            [ClientCommand::PetAction { pet_guid: PET, packed, target_guid: 0 }] if *packed == dismiss
        ),
        "{sent:?}"
    );

    ui(&mut rig, |s| s.run("PetAbandon()").unwrap());
    let sent = rig.sent();
    assert!(
        matches!(
            sent.as_slice(),
            [ClientCommand::PetAbandon { pet_guid: PET }]
        ),
        "{sent:?}"
    );

    // Not renameable: the pet-flags byte's bit 0 is clear (`0x5d5710`).
    ui(&mut rig, |s| s.run("PetRename('Bruce')").unwrap());
    assert!(rig.sent().is_empty());
    set_pet(
        &mut rig,
        &[(benilla_protocol::field::FIELD_UNIT_BYTES_2, 0x01 << 16)],
    );
    ui(&mut rig, |s| {
        s.run("PetRename('Bruce') PetRename('')").unwrap()
    });
    let sent = rig.sent();
    assert!(
        matches!(
            sent.as_slice(),
            [ClientCommand::PetRename { pet_guid: PET, name }] if name == "Bruce"
        ),
        "{sent:?}"
    );
    assert!(ui(&mut rig, |s| s.take_pet_renames()).is_empty());
}

/// A second foe, under a player guid so it takes a name.
const NAMED: u64 = 0x88;

/// [`two_foes_with`] the Attack order.
fn two_foes() -> Rig {
    two_foes_with(ATTACK)
}

/// [`scene_with`] `word`, plus `NAMED`, called Murloc, under the mouse; `FOE` stays the selection.
fn two_foes_with(word: u32) -> Rig {
    let mut rig = scene_with(word, 0);
    let world = rig.app.world_mut();
    let foe = world
        .spawn((
            Guid(NAMED),
            Transform::from_xyz(5.0, 0.0, 0.0),
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                // `OBJECT_FIELD_TYPE`, a player's: the mouseover token takes a unit.
                (2, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            ])),
        ))
        .id();
    world.resource_mut::<GuidIndex>().0.insert(NAMED, foe);
    world
        .resource_mut::<crate::units::names::NameCache>()
        .insert_player(NAMED, "Murloc".into(), None);
    world.insert_resource(crate::target::MouseoverGuid(Some(NAMED)));
    rig
}

/// The target of each `CMSG_PET_ACTION` `chunk` sends, inside its calls, the selection left on `FOE`.
fn attacked(rig: &mut Rig, chunk: &str) -> Vec<u64> {
    let queued = ui(rig, |s| {
        s.run(chunk).unwrap();
        s.take_script_calls()
    });
    assert!(
        queued.is_empty(),
        "{chunk}: applied inside the call: {queued:?}"
    );
    let selection = rig.app.world().resource::<crate::target::Selection>();
    assert_eq!(selection.guid, Some(FOE), "{chunk}");
    rig.sent()
        .into_iter()
        .filter_map(|c| match c {
            ClientCommand::PetAction { target_guid, .. } => Some(target_guid),
            _ => None,
        })
        .collect()
}

/// `CastPetAction` with a token sends its slot at that unit (`0x5d68ca`-`0x5d68dd`), one naming nobody at the token's own guid (`0x60b00c`); without one, or with an empty one, at the selection (`0x60b029`).
#[test]
fn cast_pet_action_goes_at_the_unit_passed() {
    for (chunk, target) in [
        ("CastPetAction(3, 'mouseover')", NAMED),
        ("CastPetAction(3, 'player')", ME),
        ("CastPetAction(3, 'focus')", u64::MAX - 1),
        ("CastPetAction(3, 'target')", FOE),
        ("CastPetAction(3, '')", FOE),
        ("CastPetAction(3, nil)", FOE),
        ("CastPetAction(3)", FOE),
    ] {
        assert_eq!(
            attacked(&mut two_foes_with(FOLLOW), chunk),
            [target],
            "{chunk}"
        );
    }
}

/// A string that is no unit makes no press (`0x5d68d2`), a unit's name around us included: no packet, and the order stays off.
#[test]
fn cast_pet_action_with_a_string_that_is_no_unit_does_nothing() {
    for word in [FOLLOW, ATTACK] {
        let mut rig = two_foes_with(word);
        let before = rig.app.world().resource::<PetBar>().spells.state;
        assert!(attacked(&mut rig, "CastPetAction(3, 'Murloc')").is_empty());
        let bar = rig.app.world().resource::<PetBar>();
        assert_eq!((bar.spells.state, bar.attacking), (before, false));
    }
}

/// The Attack slot at a unit selects it, then attacks the selection (`0x72c183`), where `PetAttack` leaves the target alone.
#[test]
fn cast_pet_action_attack_selects_its_unit() {
    let mut rig = two_foes();
    ui(&mut rig, |s| {
        s.run("CastPetAction(3, 'mouseover')").unwrap()
    });
    let selection = rig.app.world().resource::<crate::target::Selection>();
    assert_eq!(selection.guid, Some(NAMED));
    let sent = rig.sent();
    let selected = sent
        .iter()
        .position(|c| matches!(c, ClientCommand::SetSelection { guid: NAMED }));
    let attacked = sent.iter().position(|c| {
        matches!(c, ClientCommand::PetAction { packed, target_guid: NAMED, .. } if *packed == ATTACK)
    });
    assert!(selected.is_some() && selected < attacked, "{sent:?}");
}

/// The Attack slot at a unit we hold no object of selects it with the select sound (`0x524eef`), once, and sends nothing (`0x72c1c3`).
#[test]
fn cast_pet_action_attack_sounds_a_new_selection_it_does_not_hold() {
    let mut rig = two_foes();
    let mut heard = |chunk: &str| {
        crate::sound::ui::played::take();
        let waiting = ui(&mut rig, |s| {
            s.run(chunk).unwrap();
            s.take_sounds()
        });
        let selection = rig.app.world().resource::<crate::target::Selection>().guid;
        let mut kits = crate::sound::ui::played::take();
        kits.extend(waiting.iter().map(|s| format!("{s:?}")));
        let orders = rig
            .sent()
            .iter()
            .filter(|c| matches!(c, ClientCommand::PetAction { .. }))
            .count();
        (selection, kits, orders)
    };
    // The press's own click follows (`0x5d68e8`).
    let click = r#"KitName("GAMEABILITYACTIVATE")"#.to_string();
    let select = vec![r#"KitName("igCharacterSelect")"#.to_string(), click.clone()];
    let nobody = Some(u64::MAX - 1);
    let at_focus = "CastPetAction(3, 'focus')";
    assert_eq!(heard(at_focus), (nobody, select, 0));
    assert_eq!(
        heard(at_focus),
        (nobody, vec![click.clone()], 0),
        "already selected"
    );
    let (selection, kits, _) = heard("CastPetAction(3, 'mouseover')");
    assert_eq!(selection, Some(NAMED));
    assert_eq!(kits, [click], "a held unit");
}

/// The Attack slot at a friendly unit goes at the selection the pick leaves (`0x72c11f`-`0x72c13e`), also when that is refused and the pet already attacks (`0x5d451e`).
#[test]
fn cast_pet_action_attack_at_a_friend_goes_at_the_selection() {
    for refused in [false, true] {
        let mut rig = two_foes();
        if refused {
            let world = rig.app.world_mut();
            world.resource_mut::<PetBar>().attacking = true;
            for guid in [FOE, NAMED] {
                let foe = world.resource::<GuidIndex>().0[&guid];
                let dead = [
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 0),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                ];
                world
                    .entity_mut(foe)
                    .insert(benilla_session::net::ObjectStore(
                        benilla_protocol::ObjectFields::from_pairs(&dead),
                    ));
            }
        }
        ui(&mut rig, |s| s.run("CastPetAction(3, 'player')").unwrap());
        let selection = rig.app.world().resource::<crate::target::Selection>();
        let at = selection.guid.expect("a foe stays selected");
        assert_ne!(at, ME);
        let sent = rig.sent();
        assert!(
            sent.iter().any(
                |c| matches!(c, ClientCommand::PetAction { target_guid, .. } if *target_guid == at)
            ),
            "{sent:?}"
        );
    }
}

/// `PetAttack` with a token or a name goes at that unit (`0x5d55e1`, `0x5d560c`), whole names only when the second argument is true (`0x5d55fe`); with none it goes at the selection (`0x5d4240`).
#[test]
fn pet_attack_goes_at_the_unit_or_name_passed() {
    for (chunk, target) in [
        ("PetAttack('mouseover')", NAMED),
        ("PetAttack('Murloc')", NAMED),
        ("PetAttack('murl')", NAMED),
        ("PetAttack('Murloc', true)", NAMED),
        ("PetAttack()", FOE),
        ("PetAttack('')", FOE),
    ] {
        assert_eq!(attacked(&mut two_foes(), chunk), [target], "{chunk}");
    }
}

/// A passed unit never falls back to the selection (`0x5d4235`, `0x72c0d6`): one that names nobody or cannot be attacked sends nothing while the pet is not attacking (`0x5d4524`).
#[test]
fn pet_attack_with_nothing_to_attack_leaves_the_selection_alone() {
    for chunk in [
        "PetAttack('Nobody')",
        "PetAttack('murl', true)",
        "PetAttack('focus')",
        "PetAttack('none')",
        "PetAttack('player')",
        "PetAttack('pet')",
    ] {
        let mut rig = two_foes();
        assert!(attacked(&mut rig, chunk).is_empty(), "{chunk}");
        assert!(!rig.app.world().resource::<PetBar>().attacking, "{chunk}");
    }
}

/// With the pet already attacking the refused press still sends (`0x5d451e`), with the guid the argument left: 0 for no match, the token's own for nobody (`0x60b00c`, `0x60afc9`), else the unit's.
#[test]
fn a_refused_pet_attack_sends_its_own_guid_while_the_pet_attacks() {
    for (chunk, target) in [
        ("PetAttack('Nobody')", 0),
        ("PetAttack('focus')", u64::MAX - 1),
        ("PetAttack('none')", u64::MAX),
        ("PetAttack('player')", ME),
    ] {
        let mut rig = two_foes();
        rig.app.world_mut().resource_mut::<PetBar>().attacking = true;
        assert_eq!(attacked(&mut rig, chunk), [target], "{chunk}");
    }
}

/// The pet slot's walk (`0x80b5d0` from `0x5d413b`) reads the required and excluded caster aura
/// spells (`[spell+0x60]`, `[spell+0x68]`) on the pet and the target ones (`[spell+0x64]`,
/// `[spell+0x6c]`) on its target; the player's auras answer neither while a target is locked.
#[test]
fn a_pet_slot_reads_the_aura_spells_of_the_pet_and_its_target() {
    const MARK: u32 = 6788;
    // Slot by slot: the pet needs it, the pet bars it, the target needs it, the target bars it.
    let rows: [fn(&mut benilla_formats::SpellDisplay); 4] = [
        |d| d.caster_aura_spell = MARK,
        |d| d.exclude_caster_aura_spell = MARK,
        |d| d.target_aura_spell = MARK,
        |d| d.exclude_target_aura_spell = MARK,
    ];
    let catalog = (1u32..)
        .zip(rows)
        .map(|(id, set)| {
            let mut d = claw();
            set(&mut d);
            (id, d)
        })
        .collect();
    let mut rig = rig(catalog, &[1, 2, 3, 4], Some(owned_pet()));
    set_pet(
        &mut rig,
        &[(benilla_protocol::field::FIELD_OBJECT_GUID, PET as u32)],
    );
    let world = rig.app.world_mut();
    let foe = world
        .spawn((
            Guid(FOE),
            Transform::default(),
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_HEALTH,
                100,
            )])),
        ))
        .id();
    world.resource_mut::<GuidIndex>().0.insert(FOE, foe);
    world.resource_mut::<crate::target::Selection>().guid = Some(FOE);

    let mut usable = |holder: Option<u64>| -> Vec<bool> {
        let world = rig.app.world_mut();
        for guid in [ME, PET, FOE] {
            let unit = world.resource::<GuidIndex>().0[&guid];
            let held: &[u32] = if holder == Some(guid) { &[MARK] } else { &[] };
            crate::units::unit_auras::set_auras_for_test(world, unit, held);
        }
        crate::ui_host::script::live::with_live_world(world, |s| {
            (1..=4)
                .map(|slot| {
                    s.eval::<bool>(&format!("return GetPetActionSlotUsable({slot}) == 1"))
                        .unwrap()
                })
                .collect()
        })
        .expect("the rig's VM")
    };
    assert_eq!(usable(None), [false, true, false, true], "nobody holds it");
    assert_eq!(usable(Some(PET)), [true, false, false, true], "the pet");
    assert_eq!(usable(Some(FOE)), [false, true, true, false], "its target");
    assert_eq!(usable(Some(ME)), [false, true, false, true], "the player");
}

/// The pet slot's walk (`0x5d413b`) reads the map for its map legs and passes ignore-control
/// (`0x5d4122`), so the slot stays lit without control.
#[test]
fn a_pet_slot_walk_ignores_control_and_reads_the_map() {
    const ARENA_BARRED: u32 = 0x1_0000;
    let d = SpellDisplay {
        attributes_ex4: ARENA_BARRED,
        ..claw()
    };
    let mut rig = rig(vec![(CLAW, d)], &[CLAW], Some(owned_pet()));
    set_pet(
        &mut rig,
        &[(benilla_protocol::field::FIELD_OBJECT_GUID, PET as u32)],
    );
    let lit = |rig: &mut Rig| {
        ui(rig, |s| {
            s.eval::<bool>("return GetPetActionSlotUsable(1) == 1")
                .unwrap()
        })
    };
    let world = rig.app.world_mut();
    world.insert_resource(benilla_session::net::ControlFlag(false));
    world.insert_resource(benilla_assets::MapCatalogRes(
        benilla_formats::MapCatalog::from_instance_types([(0, 0), (559, 4)]),
    ));
    world.insert_resource(benilla_world::world_map::CurrentMap(0));
    assert!(lit(&mut rig), "no control");
    rig.app
        .world_mut()
        .insert_resource(benilla_world::world_map::CurrentMap(559));
    assert!(!lit(&mut rig), "in the arena");
}
