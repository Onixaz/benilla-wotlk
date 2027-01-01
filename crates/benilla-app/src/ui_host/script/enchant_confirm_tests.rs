//! The stock enchant confirms, driven as the item gate in `spell::targeting` fires them.

use benilla_ui::script::{EnchantConfirm, ScriptValue, UiScript};

use super::test_ui::load_ui as load_xml;

fn setup() -> UiScript {
    let mut s = UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    load_xml(&s, r"Interface\FrameXML\GlobalStrings.lua");
    load_xml(&s, "Interface\\FrameXML\\Fonts.xml");
    load_xml(&s, r"Interface\FrameXML\BasicControls.xml");
    load_xml(&s, r"Interface\FrameXML\LocaleProperties.lua");
    load_xml(&s, r"Interface\FrameXML\UIParent.xml");
    load_xml(&s, r"Interface\FrameXML\MoneyFrame.lua");
    load_xml(&s, r"Interface\FrameXML\MoneyFrame.xml");
    load_xml(&s, r"Interface\FrameXML\UIPanelTemplates.lua");
    load_xml(&s, r"Interface\FrameXML\UIPanelTemplates.xml");
    load_xml(&s, r"Interface\FrameXML\StaticPopup.xml");
    s
}

/// The confirms' answers a fixture recorded with no host lent, in call order.
fn confirms(s: &mut UiScript) -> Vec<EnchantConfirm> {
    s.take_item_pick_calls()
        .into_iter()
        .filter_map(|p| match p {
            benilla_ui::script::ItemPick::Confirm(answer) => Some(answer),
            _ => None,
        })
        .collect()
}

/// `BIND_ENCHANT` (event 402) has no args; Yes re-enters the gate, sending nothing.
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn the_bind_confirm_shows_and_its_okay_queues_bind_enchant() {
    benilla_formats::wow_data_or_skip!();
    let mut s = setup();
    s.fire_event("BIND_ENCHANT", vec![]);
    assert!(
        s.eval::<bool>("return StaticPopup1:IsVisible()").unwrap(),
        "BIND_ENCHANT shows the bind warning"
    );
    assert_eq!(
        s.eval::<String>("return StaticPopup1Text:GetText()")
            .unwrap(),
        "Enchanting this item will bind it to you."
    );
    s.run("StaticPopup_OnClick(StaticPopup1, 1)").unwrap();
    assert_eq!(confirms(&mut s), vec![EnchantConfirm::Bind]);
    assert!(!s.eval::<bool>("return StaticPopup1:IsVisible()").unwrap());
}

/// `REPLACE_ENCHANT` pushes the item's current enchant, then the new one; Yes binds outright.
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn the_replace_confirm_names_the_old_enchant_first() {
    benilla_formats::wow_data_or_skip!();
    let mut s = setup();
    s.fire_event(
        "REPLACE_ENCHANT",
        vec![
            ScriptValue::Str("Crusader".into()),
            ScriptValue::Str("Agility +15".into()),
        ],
    );
    assert_eq!(
        s.eval::<String>("return StaticPopup1Text:GetText()")
            .unwrap(),
        "Do you want to replace \"Crusader\" with \"Agility +15\"?"
    );
    s.run("StaticPopup_OnClick(StaticPopup1, 1)").unwrap();
    assert_eq!(confirms(&mut s), vec![EnchantConfirm::Replace]);
}

/// The gate returned before the target bind, so declining sends nothing and the cursor stays up.
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn declining_either_confirm_queues_nothing() {
    benilla_formats::wow_data_or_skip!();
    let mut s = setup();
    s.fire_event("BIND_ENCHANT", vec![]);
    s.run("StaticPopup_OnClick(StaticPopup1, 2)").unwrap();
    assert_eq!(confirms(&mut s), vec![]);

    s.fire_event(
        "REPLACE_ENCHANT",
        vec![ScriptValue::Str("a".into()), ScriptValue::Str("b".into())],
    );
    s.run("ToggleGameMenu()").unwrap();
    assert_eq!(confirms(&mut s), vec![]);
    assert!(!s.eval::<bool>("return StaticPopup1:IsVisible()").unwrap());
}

/// `CURRENT_SPELL_CAST_CHANGED` is the confirms' only teardown (`UIParent.lua:449`).
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn a_changed_pending_cast_dismisses_both() {
    benilla_formats::wow_data_or_skip!();
    let mut s = setup();
    s.fire_event("BIND_ENCHANT", vec![]);
    s.fire_event("CURRENT_SPELL_CAST_CHANGED", vec![]);
    assert!(!s.eval::<bool>("return StaticPopup1:IsVisible()").unwrap());
    assert_eq!(confirms(&mut s), vec![]);

    s.fire_event(
        "REPLACE_ENCHANT",
        vec![ScriptValue::Str("a".into()), ScriptValue::Str("b".into())],
    );
    s.fire_event("CURRENT_SPELL_CAST_CHANGED", vec![]);
    assert!(!s.eval::<bool>("return StaticPopup1:IsVisible()").unwrap());
    assert_eq!(confirms(&mut s), vec![]);
}
