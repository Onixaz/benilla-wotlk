//! The verbs that read a boolean argument through `0x815500`, swept over what it can be given.

use super::common::script;
use crate::script::live::{lending, TestView};
use crate::script::{
    ClassNames, ContainerSlot, ContainerState, SpellBookState, SpellSlotView, UiScript,
};

/// An argument as Lua source, none for the empty one, and its reading; `None` is the default.
const CASES: [(&str, Option<bool>); 11] = [
    ("", None),
    ("nil", Some(false)),
    ("0", Some(false)),
    ("0.5", Some(false)),
    (r#""0""#, Some(false)),
    (r#""false""#, Some(false)),
    ("1", Some(true)),
    (r#""1""#, Some(true)),
    (r#""yes""#, Some(true)),
    ("true", Some(true)),
    ("false", Some(false)),
];

/// The cases `ask` reads other than `0x815500` does with `default`. `call` holds the argument as
/// `<>`, or as `<,>` after another argument; each case starts from the opposite state.
fn misread(
    s: &mut UiScript,
    call: &str,
    default: bool,
    ask: impl Fn(&mut UiScript, &str) -> bool,
) -> Vec<String> {
    let with = |arg: &str| {
        let after = if arg.is_empty() {
            String::new()
        } else {
            format!(", {arg}")
        };
        call.replace("<,>", &after).replace("<>", arg)
    };
    let mut wrong = Vec::new();
    for (arg, want) in CASES {
        let want = want.unwrap_or(default);
        let opposite = with(if want { "false" } else { "true" });
        assert_eq!(ask(s, &opposite), !want, "{opposite}");
        let chunk = with(arg);
        if ask(s, &chunk) != want {
            wrong.push(chunk);
        }
    }
    wrong
}

/// Sweep chunks that answer how the flag was read.
fn sweep(s: &mut UiScript, default: bool, calls: &[&str]) {
    let wrong: Vec<String> = calls
        .iter()
        .flat_map(|call| misread(s, call, default, |s, chunk| s.eval::<bool>(chunk).unwrap()))
        .collect();
    assert!(wrong.is_empty(), "misread:\n{}", wrong.join("\n"));
}

/// Default 1 at `0x976b75`, `0x5ec9d0`, `0x5eca60`, `0x9738b0`, `0x9745a0`, `0x48c9d0` and
/// `0x4fc872`: no argument is on, nil is off.
#[test]
fn an_absent_flag_is_on_for_the_default_on_verbs() {
    let mut s = script();
    s.run(
        r#"
        CB = CreateFrame("CheckButton")
        CD = CreateFrame("Cooldown")
        MF = CreateFrame("MessageFrame")
        SMF = CreateFrame("ScrollingMessageFrame")
        TEX = CB:CreateTexture()
    "#,
    )
    .unwrap();
    sweep(
        &mut s,
        true,
        &[
            "CB:SetChecked(<>) return CB:GetChecked() == 1",
            "CD:SetReverse(<>) return CD:GetReverse()",
            "CD:SetDrawEdge(<>) return CD:GetDrawEdge()",
            "MF:SetFading(<>) return MF:GetFading() == 1",
            "SMF:SetFading(<>) return SMF:GetFading() == 1",
            "TEX:SetDesaturated(<>) return TEX:IsDesaturated() == 1",
            "SetChatWindowShown(3<,>) return (select(7, GetChatWindowInfo(3))) == 1",
        ],
    );
}

/// Default 0 at `0x4fc6c2`, `0x4fc742`, `0x60a53f`, `0x61d0a7`, `0x49d402`, `0x49d5a2` and
/// `0x568231`.
#[test]
fn an_absent_flag_is_off_for_the_default_off_verbs() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_class_names(vec![ClassNames {
        file: "MAGE".into(),
        name: "Mage".into(),
        female: "Magierin".into(),
        male: "Magier".into(),
    }]);
    s.run(
        r#"
        TT = CreateFrame("GameTooltip")
        F = CreateFrame("Frame")
        F:SetPoint("TOPLEFT", 10, -10)
        F:SetPoint("BOTTOMRIGHT", -10, 10)
    "#,
    )
    .unwrap();
    sweep(
        &mut s,
        false,
        &[
            "SetChatWindowLocked(3<,>) return (select(8, GetChatWindowInfo(3))) == 1",
            "SetChatWindowUninteractable(3<,>) return (select(10, GetChatWindowInfo(3))) == 1",
            "local t = {} FillLocalizedClassList(t<,>) return t.MAGE == 'Magierin'",
            "TT:SetMinimumWidth(90<,>) return (select(2, TT:GetMinimumWidth())) == 1",
            // The set size alone, 0, instead of the anchored span.
            "return F:GetWidth(<>) == 0",
            "return F:GetHeight(<>) == 0",
            "local i = CreateMacro('m', 1, ''<,>) DeleteMacro(i) return i > 36",
        ],
    );
}

/// `GetItemCount`'s bank and charges flags, default 0 (`0x51c2f1`, `0x51c2fd`).
#[test]
fn the_item_count_flags_are_off_when_absent() {
    let mut s = script();
    let holding = |count, durability| {
        let mut bag = ContainerState {
            num_slots: 16,
            ..Default::default()
        };
        bag.slots.insert(
            1,
            ContainerSlot {
                item_id: 25,
                count,
                durability,
                ..Default::default()
            },
        );
        Some(bag)
    };
    // One whole in the backpack, a broken one in the first bag, two in the bank.
    s.set_container(0, holding(1, None));
    s.set_container(1, holding(1, Some((0, 20))));
    s.set_container(-1, holding(2, None));
    sweep(
        &mut s,
        false,
        &[
            "return GetItemCount(25<,>) == 3",
            "return GetItemCount(25, nil<,>) == 2",
        ],
    );
}

/// `IsSpellKnown`'s pet flag, default 0 (`0x53c3e1`): the pet's book lacks the player's spell.
#[test]
fn the_known_spell_pet_flag_is_off_when_absent() {
    let mut s = script();
    lending(&mut TestView::default(), || {
        s.set_spellbook(SpellBookState {
            slots: vec![SpellSlotView {
                spell_id: 8071,
                ..Default::default()
            }],
            ..Default::default()
        });
        sweep(&mut s, false, &["return not IsSpellKnown(8071<,>)"]);
    });
}

/// The wrap flag of the tooltip's `AddLine` and `SetText`, default 0 (`0x6203bf`, `0x62055b`).
#[test]
fn the_tooltip_wrap_flags_are_off_when_absent() {
    let mut s = script();
    s.run(r#"TT = CreateFrame("GameTooltip") TT:SetOwner(CreateFrame("Frame"), "ANCHOR_NONE")"#)
        .unwrap();
    let wraps = |s: &mut UiScript, chunk: &str| {
        s.run(chunk).unwrap();
        let asked = s.fontstrings_needing_measure();
        let line = asked.iter().find(|r| r.text == "line");
        line.expect("the line is measured").wrap_width.is_some()
    };
    let wrong: Vec<String> = [
        "TT:ClearLines() TT:AddLine('line', 1, 1, 1<,>) TT:Show()",
        "TT:SetText('line', 1, 1, 1, 1<,>)",
    ]
    .iter()
    .flat_map(|call| misread(&mut s, call, false, wraps))
    .collect();
    assert!(wrong.is_empty(), "misread:\n{}", wrong.join("\n"));
}
