//! `SecureCmdOptionParse("options")` (`0x564ae0` → `0x5f0df0`), the macro-condition parser every
//! secure slash command runs its argument through: `/cast [target=player] Lesser Heal; Smite`.
//!
//! The grammar, as `0x5f0df0` scans it: options separated by `;`; each may lead with `[...]`
//! groups, which pass if any one does (the first that passes supplies the target); an option with
//! no group, or with a passing one, is the answer: its text after the last `]`, trimmed, and the
//! group's target, nil when it named none. Inside a group (`0x5f0bb0`), items split on `,` and
//! are trimmed: `target=X` or `@X` names the unit, anything else is a condition that must hold
//! (`0x5ef5c0`). A condition (`0x5f0040`) may lead with `no` (negated, the name longer than 2), is
//! named exactly, case and all, from the table at `0xad14d8`, and takes arguments after `:`, split
//! on `/` and trimmed. An unknown name holds; its group's first parse posts
//! `ERR_UNKNOWN_MACRO_OPTION_S` for it (`0x5f011a`), as parsed groups are kept by their text
//! (`0x5f0ed2`, parsed on a miss at `0x5f0f91`) until the macros unload (`0x566530`).
//!
//! A boolean condition given an argument holds when its truth equals the argument's number
//! (`0x5eeb00`): `[combat:0]` is out of combat.
//!
//! Each condition reads its state at the call, where 12340's does: the player tests through
//! [`PlayerTest`], the equipped items through the live view.

use mlua::{Lua, MultiValue, Value};

use super::Model;

/// A state test on our player object, each read where 12340's verb or condition reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlayerTest {
    /// `[unit+0xa30] & 0x200000` (`0x5efa63`, `0x6124c2`).
    Swimming,
    /// A mount copy above 0 and no held dismount, `[unit+0x9c0]` and `[unit+0xa30] & 0x10000000`
    /// (`0x5efb23`-`0x5efb2c`, `0x6125c2`-`0x6125cb`).
    Mounted,
    /// The mover's `0x2000000` (`0x5efac9`).
    Flying,
    /// `IsFlying`'s: seated in a vehicle (state 3), the vehicle's word, else ours
    /// (`0x612522`-`0x61255b`).
    FlyingOrVehicle,
    /// The outdoors test (`0x71b7f0`).
    Outdoors,
    /// `UNIT_FIELD_BYTES_1` byte 2 bit `0x2` (`0x5efb99`, `0x612638`).
    Stealthed,
    /// The flyable-zone test on a player with its Northrend leg (`0x7261b0` with 1): the area's
    /// flag, and on map 571 our book's Cold Weather Flying; answered with or without our player.
    FlyableZone,
    /// The area's flyable flag alone (`0x51a1d0`), which `IsFlyableArea` asks without our player
    /// object (`0x6122bd`); answered with or without it.
    FlyableArea,
}

/// One equipped item as `equipped`/`worn` reads it, names folded to lowercase.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EquippedRow {
    pub inventory_type: u32,
    /// `ItemClass.dbc`'s name, then `ItemSubClass.dbc`'s verbose and display names.
    pub names: Vec<String>,
}

/// `equipped`/`worn` (`0x5efd70`): an argument naming a slot token or its text (`0x5efe00`-
/// `0x5efe45`, type above 0) matches an item of that slot and nothing else; any other matches an
/// item's class or subclass (`0x517740`). No argument, or no player object, never holds.
fn equipped_matches(lua: &Lua, items: &[EquippedRow], args: &[&str]) -> bool {
    let globals = lua.globals();
    args.iter().any(|arg| {
        let arg = arg.to_lowercase();
        let slot = (0..29).find(|&i| {
            let token = super::equip_loc_token(i);
            if token.is_empty() {
                return arg.is_empty();
            }
            // The token's own name, then its text read at the call (`0x5efe2e`).
            token.to_lowercase() == arg
                || globals
                    .get::<Option<String>>(token)
                    .ok()
                    .flatten()
                    .is_some_and(|t| t.to_lowercase() == arg)
        });
        match slot {
            Some(slot) if slot > 0 => items.iter().any(|i| i.inventory_type == slot),
            _ => items.iter().any(|i| i.names.contains(&arg)),
        }
    })
}

/// Trim the reference's way: spaces only.
fn trim(s: &str) -> &str {
    s.trim_matches(' ')
}

/// `0x76e760` with a length: an ASCII case-insensitive prefix compare.
fn has_prefix_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// The leading digits of an argument as a number (`0x5eeb00`); none reads 0.
fn number(arg: &str) -> i64 {
    arg.bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i64, |n, b| {
            n.saturating_mul(10).saturating_add(i64::from(b - b'0'))
        })
}

/// One parsed condition.
struct Condition<'a> {
    negated: bool,
    name: &'a str,
    args: Vec<&'a str>,
}

fn parse_condition(item: &str) -> Condition<'_> {
    let (negated, rest) = if item.len() > 2 && has_prefix_ci(item, "no") {
        (true, &item[2..])
    } else {
        (false, item)
    };
    let (name, args) = match rest.find(':') {
        Some(colon) => {
            let tail = &rest[colon + 1..];
            let args = if tail.is_empty() {
                Vec::new()
            } else {
                tail.split('/').map(trim).collect()
            };
            (&rest[..colon], args)
        }
        None => (rest, Vec::new()),
    };
    Condition {
        negated,
        name,
        args,
    }
}

/// A group's target and conditions (`0x5f0bb0`).
fn parse_group(content: &str) -> (Option<&str>, Vec<Condition<'_>>) {
    let mut target = None;
    let mut conditions = Vec::new();
    for item in content.split(',').map(trim) {
        if item.len() >= 7 && has_prefix_ci(item, "target=") {
            target = Some(trim(&item[7..]));
        } else if let Some(t) = item.strip_prefix('@') {
            target = Some(trim(t));
        } else {
            conditions.push(parse_condition(item));
        }
    }
    (target, conditions)
}

/// Whether a boolean condition holds: its truth, or with an argument, its truth against the
/// argument's number.
fn boolean(truth: bool, args: &[&str]) -> bool {
    match args.first() {
        Some(arg) => i64::from(truth) == number(arg),
        None => truth,
    }
}

/// Any numeric argument equal to `value`; no argument holds as `empty` does.
fn any_number(value: i64, args: &[&str], empty: bool) -> bool {
    if args.is_empty() {
        empty
    } else {
        args.iter().any(|a| number(a) == value)
    }
}

/// The button name a number stands for (`0x5eec20`).
fn button_name(n: i64) -> String {
    match n {
        1 => "LeftButton".into(),
        2 => "RightButton".into(),
        3 => "MiddleButton".into(),
        n => format!("Button{n}"),
    }
}

/// The condition names the table at `0xad14d8` knows; any other parses as row 0 and holds.
const CONDITION_NAMES: &[&str] = &[
    "",
    "combat",
    "exists",
    "help",
    "harm",
    "dead",
    "party",
    "raid",
    "group",
    "stance",
    "form",
    "pet",
    "modifier",
    "mod",
    "button",
    "btn",
    "actionbar",
    "bar",
    "bonusbar",
    "channeling",
    "cursor",
    "swimming",
    "mounted",
    "spec",
    "vehicleui",
    "unithasvehicleui",
    "flyable",
    "flying",
    "indoors",
    "outdoors",
    "stealth",
    "equipped",
    "worn",
];

/// A player test at the call; false without our player object, as each condition's lookup fails
/// to 0 (`0x5ef9a1`, `0x5efa61`, `0x5efac1`, `0x5efb21`, `0x5efb91`).
fn player_test(test: PlayerTest) -> bool {
    super::read_live(|l| l.player_test(test))
        .flatten()
        .unwrap_or(false)
}

/// Evaluate one condition against `token`, the group's unit (`target` when it named none).
fn holds(lua: &Lua, model: &Model, token: &str, c: &Condition<'_>) -> Option<bool> {
    let unit = model.unit(token);
    let guid = model.token_guid(token);
    let args = &c.args[..];
    let tokens = model.tokens();
    let in_party = |g: u64| g == tokens.player() || tokens.in_party(g);
    let in_raid = |g: u64| tokens.in_raid(g);
    Some(match c.name {
        // Table row 0, `""`, and any unknown name's default: holds (`0x8c8de0`).
        "" => true,
        // The player or the pet in combat (`0x5ef710`).
        "combat" => boolean(
            ["player", "pet"]
                .iter()
                .any(|t| model.unit(t).is_some_and(|u| u.exists && u.in_combat)),
            args,
        ),
        "exists" => boolean(unit.is_some_and(|u| u.exists), args),
        "help" => boolean(unit.is_some_and(|u| u.exists && u.can_assist), args),
        "harm" => boolean(unit.is_some_and(|u| u.exists && u.can_attack), args),
        "dead" => boolean(unit.is_some_and(|u| u.exists && (u.dead || u.ghost)), args),
        "party" => boolean(guid.is_some_and(in_party), args),
        "raid" => boolean(guid.is_some_and(|g| in_party(g) || in_raid(g)), args),
        // `group`, `group:party`, `group:raid` (`0x5eeed0`).
        "group" => {
            let counts = tokens.counts();
            let party = counts.party != 0;
            let raid = counts.raid != 0;
            if args.is_empty() {
                party || raid
            } else {
                args.iter().any(|a| match *a {
                    "party" => party,
                    "raid" => raid,
                    _ => false,
                })
            }
        }
        // The form's 1-based stance index, shifted only (`0x5eefb0` → `0x53d4b0(1)`); no
        // argument: any form.
        "stance" | "form" => {
            let current = i64::from(super::shapeshift::current_form_index(model, true));
            any_number(current, args, current != 0)
        }
        // A pet, by name when arguments say (`0x5efbd0`).
        "pet" => {
            let pet = model.unit("pet").filter(|u| u.exists);
            match pet {
                None => false,
                Some(_) if args.is_empty() => true,
                // The name or the creature family, each without regard to case (`0x5efbd0`).
                Some(p) => args.iter().any(|a| {
                    let a = a.to_lowercase();
                    let family = model
                        .token_guid("pet")
                        .and_then(|g| super::read_live(|l| l.creature_family(g)).flatten());
                    let matched = [p.name.as_deref(), family.as_deref()]
                        .into_iter()
                        .flatten()
                        .any(|n| n.to_lowercase() == a);
                    matched
                }),
            }
        }
        // Each argument through `IsModifiedClick`'s test (`0x5ef0a2` → `0x55f940`).
        "modifier" | "mod" => {
            if args.is_empty() {
                super::modified_click::is_modified_click(model, None)
            } else {
                args.iter()
                    .any(|a| super::modified_click::is_modified_click(model, Some(a)))
            }
        }
        // The click's button, `LeftButton` outside a click (`0x5ef0f8`).
        "button" | "btn" => {
            let current = model.click_button.as_deref().unwrap_or("LeftButton");
            args.iter().any(|a| {
                let want = if a.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                    button_name(number(a))
                } else {
                    (*a).to_string()
                };
                want.eq_ignore_ascii_case(current)
            })
        }
        // The main bar's page (`[0xc1e598] + 1`, `0x5ef204`).
        "actionbar" | "bar" => any_number(i64::from(model.action_bar_page) + 1, args, false),
        // The bonus bar offset (`[0xc1e59c]`).
        "bonusbar" => any_number(
            i64::from(super::action::bonus_bar_offset(model)),
            args,
            false,
        ),
        // The player's running channel, by spell name when arguments say (`0x5efeb0`).
        "channeling" => {
            let player = model.player_guid();
            let channel = super::live::read_live(|l| l.unit_cast(player, true))
                .flatten()
                .filter(|c| model.now * 1000.0 < c.end_ms);
            match channel {
                None => false,
                Some(_) if args.is_empty() => true,
                Some(c) => args.iter().any(|a| c.name.eq_ignore_ascii_case(a)),
            }
        }
        "cursor" => boolean(model.cursor.is_some(), args),
        "swimming" => boolean(player_test(PlayerTest::Swimming), args),
        "mounted" => boolean(player_test(PlayerTest::Mounted), args),
        // The active talent group, 1-based; no argument never holds (`0x5ef2e0`).
        "spec" => any_number(
            i64::from(
                super::read_live(|l| l.talent_info().map(super::TalentInfo::active_group))
                    .flatten()
                    .unwrap_or(0),
            ) + 1,
            args,
            false,
        ),
        // The seat flag `0x20000000`: the player's seat (`0x5ef430`), the group's unit's
        // (`0x5ef470`).
        "vehicleui" => super::vehicle::has_vehicle_ui(model, "player"),
        "unithasvehicleui" => super::vehicle::has_vehicle_ui(model, token),
        // The group's unit looked up as a unit (`0x5eee8a`): a held player takes the zone test with
        // its Northrend leg, any other the area's flag (`0x7261c6`); none, the area (`0x5eeea1`).
        "flyable" => {
            let player =
                guid.is_some_and(|g| super::read_live(|l| l.player_flags(g)).flatten().is_some());
            let test = if player {
                PlayerTest::FlyableZone
            } else {
                PlayerTest::FlyableArea
            };
            boolean(player_test(test), args)
        }
        "flying" => boolean(player_test(PlayerTest::Flying), args),
        // Both false without our player object (`0x5ef9b5`, `0x5efa15`).
        "indoors" => boolean(outdoors() == Some(false), args),
        "outdoors" => boolean(outdoors() == Some(true), args),
        "stealth" => boolean(player_test(PlayerTest::Stealthed), args),
        "equipped" | "worn" => super::read_live(|l| l.equipped_for_macros())
            .flatten()
            .is_some_and(|items| equipped_matches(lua, &items, args)),
        _ => return None,
    })
}

/// The outdoors test on our player object (`0x71b7f0`); `None` without it.
fn outdoors() -> Option<bool> {
    super::read_live(|l| l.player_test(PlayerTest::Outdoors)).flatten()
}

/// `IsFlyableArea` (`0x612260`): with our player object the zone test with its Northrend leg
/// (`0x612286`), else the area's flag (`0x6122bd`).
fn flyable_area() -> bool {
    let held = super::read_live(|l| l.active_player_held()).unwrap_or(false);
    player_test(if held {
        PlayerTest::FlyableZone
    } else {
        PlayerTest::FlyableArea
    })
}

/// `0x5ef5e4`: the group's unit token, at most 31 bytes.
fn token_prefix(s: &str) -> &str {
    if s.len() <= 31 {
        return s;
    }
    let mut n = 31;
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

/// One group: the first parse of its text posts each unknown condition's line in its order
/// (`0x5f0f91` -> `0x5f011a`), then every condition holds, each negated by `no`, against the
/// group's unit (`0x5ef5c0`). `Some(target)` when it passes; an unknown name holds.
fn group_passes<'a>(lua: &Lua, content: &'a str) -> Option<Option<&'a str>> {
    let (target, conditions) = parse_group(content);
    let first = {
        let mut model = crate::script::model_mut_of(lua);
        !model.macro_condition_groups.contains(content)
            && model.macro_condition_groups.insert(content.to_string())
    };
    if first {
        for c in conditions
            .iter()
            .filter(|c| !CONDITION_NAMES.contains(&c.name))
        {
            super::ui_errors::show_now_s(lua, "ERR_UNKNOWN_MACRO_OPTION_S", c.name.to_string());
        }
    }
    // An empty or absent target is the selection (`0x60b029`).
    let token = target.filter(|t| !t.is_empty()).unwrap_or("target");
    let token = token_prefix(token);
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    for c in &conditions {
        let truth = holds(lua, &model, token, c).unwrap_or(true);
        if truth == c.negated {
            return None;
        }
    }
    Some(target)
}

/// What the chosen option leaves in the target cell (`0x5ef676`, `0x5f0fb5`).
pub(crate) enum ChosenTarget<'a> {
    /// The chosen option named no group: the cell keeps what it held (`0x5f0fb5` writes the text cell alone).
    Unchanged,
    /// A group passed and wrote its target token (`0x5ef676`), `None` for a group that named none.
    Written(Option<&'a str>),
}

/// Parse `options` as `0x5f0df0` does: the chosen option's text and what it leaves in the target cell, or
/// `None` when no option passes.
pub(crate) fn parse<'a>(lua: &Lua, options: &'a str) -> Option<(&'a str, ChosenTarget<'a>)> {
    let bytes = options.as_bytes();
    let mut i = 0;
    loop {
        let mut text_start = i;
        let mut seen_group = false;
        let mut passed: Option<Option<&'a str>> = None;
        // Scan one option: groups, then text, up to `;` or the end.
        while i < bytes.len() && bytes[i] != b';' {
            if bytes[i] == b'[' {
                seen_group = true;
                let open = i + 1;
                let close = bytes[open..]
                    .iter()
                    .position(|&b| b == b']')
                    .map_or(bytes.len(), |p| open + p);
                if passed.is_none() {
                    passed = group_passes(lua, trim(&options[open..close]));
                }
                i = (close + 1).min(bytes.len());
                text_start = i;
            } else {
                i += 1;
            }
        }
        if !seen_group || passed.is_some() {
            let text = trim(&options[text_start..i]);
            let cell = match passed {
                Some(Some(target)) if !target.is_empty() => ChosenTarget::Written(Some(target)),
                Some(_) => ChosenTarget::Written(None),
                None => ChosenTarget::Unchanged,
            };
            return Some((text, cell));
        }
        if i >= bytes.len() {
            return None;
        }
        i += 1;
    }
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    // The player-state predicates, 1 or nil, each a test on our player object at the call, nil
    // without it: `IsMounted` (`0x6125a0`), `IsSwimming` (`0x6124a0`), `IsFlying` (`0x612500`,
    // the seated vehicle's word where the `flying` condition asks ours), `IsStealthed`
    // (`0x612610`), `IsIndoors` and `IsOutdoors` (`0x612300`, `0x612360`), and `IsFlyableArea`
    // (`0x612260`, which falls back to the area's flag without our player).
    type Pick = fn() -> bool;
    let predicates: [(&str, Pick); 7] = [
        ("IsMounted", || player_test(PlayerTest::Mounted)),
        ("IsSwimming", || player_test(PlayerTest::Swimming)),
        ("IsFlying", || player_test(PlayerTest::FlyingOrVehicle)),
        ("IsStealthed", || player_test(PlayerTest::Stealthed)),
        ("IsIndoors", || outdoors() == Some(false)),
        ("IsOutdoors", || outdoors() == Some(true)),
        ("IsFlyableArea", flyable_area),
    ];
    for (name, pick) in predicates {
        lua.globals().set(
            name,
            lua.create_function(move |_, _: mlua::MultiValue| {
                Ok(super::binding_abi::flag(pick()))
            })?,
        )?;
    }
    // SecureCmdOptionParse("options"): the option text and its target (nil when none), or nothing
    // when no option passes (`0x564b3f`). A non-string raises (`0x564b00`).
    lua.globals().set(
        "SecureCmdOptionParse",
        lua.create_function(|lua, options: Value| {
            let options = super::binding_abi::string_arg(
                lua,
                options,
                r#"Usage: SecureCmdOptionParse("options")"#,
            )?;
            let parsed = parse(lua, &options);
            let Some((text, cell)) = parsed else {
                return Ok(MultiValue::new());
            };
            let target = match cell {
                ChosenTarget::Written(target) => target,
                ChosenTarget::Unchanged => None,
            };
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(text)?),
                match target {
                    Some(t) => Value::String(lua.create_string(t)?),
                    None => Value::Nil,
                },
            ]))
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod state_condition_tests {
    use super::{EquippedRow, PlayerTest};
    use crate::script::live::{lending, TestView};
    use crate::script::UiScript;

    fn verdict(s: &UiScript, options: &str) -> Option<String> {
        s.eval::<Option<String>>(&format!("return (SecureCmdOptionParse([[{options}]]))"))
            .unwrap()
    }

    /// A view whose player object holds `on` true and every other test false.
    fn player(on: &[PlayerTest]) -> TestView {
        TestView {
            player_tests: Some(on.iter().map(|&t| (t, true)).collect()),
            ..Default::default()
        }
    }

    /// Each state condition reads its player test at the call (`0x5efa40`, `0x5efaa0`,
    /// `0x5efb00`, `0x5efb70`), a numeric argument comparing the truth (`0x5eeb00`).
    #[test]
    fn the_player_state_conditions_read_the_live_tests() {
        let s = UiScript::new().unwrap();
        for (cond, test) in [
            ("flying", PlayerTest::Flying),
            ("swimming", PlayerTest::Swimming),
            ("mounted", PlayerTest::Mounted),
            ("stealth", PlayerTest::Stealthed),
        ] {
            lending(&mut player(&[]), || {
                assert_eq!(verdict(&s, &format!("[{cond}] a; b")).as_deref(), Some("b"));
                assert_eq!(
                    verdict(&s, &format!("[{cond}:0] a; b")).as_deref(),
                    Some("a")
                );
            });
            lending(&mut player(&[test]), || {
                assert_eq!(verdict(&s, &format!("[{cond}] a; b")).as_deref(), Some("a"));
                assert_eq!(
                    verdict(&s, &format!("[no{cond}] a; b")).as_deref(),
                    Some("b")
                );
            });
        }
    }

    /// `indoors` and `outdoors` are each other's opposite with our player object, and both false
    /// without it (`0x5ef9b5`, `0x5efa15`).
    #[test]
    fn indoors_and_outdoors_are_both_false_without_our_player() {
        let s = UiScript::new().unwrap();
        lending(&mut player(&[PlayerTest::Outdoors]), || {
            assert_eq!(verdict(&s, "[outdoors] a; b").as_deref(), Some("a"));
            assert_eq!(verdict(&s, "[indoors] a; b").as_deref(), Some("b"));
        });
        lending(&mut player(&[]), || {
            assert_eq!(verdict(&s, "[outdoors] a; b").as_deref(), Some("b"));
            assert_eq!(verdict(&s, "[indoors] a; b").as_deref(), Some("a"));
        });
        lending(&mut TestView::default(), || {
            assert_eq!(verdict(&s, "[outdoors] a; b").as_deref(), Some("b"));
            assert_eq!(verdict(&s, "[indoors] a; b").as_deref(), Some("b"));
        });
    }

    /// `flyable` looks the group's unit up (`0x5eee8a`): a held player takes the zone test with its
    /// Northrend leg, anyone else, or nobody, the area's flag alone (`0x5eeea1`).
    #[test]
    fn flyable_takes_the_zone_test_only_for_a_held_player() {
        let s = UiScript::new().unwrap();
        let mut view = TestView {
            player_tests: Some([(PlayerTest::FlyableArea, true)].into_iter().collect()),
            ..Default::default()
        };
        lending(&mut view, || {
            assert_eq!(
                verdict(&s, "[flyable] a; b").as_deref(),
                Some("a"),
                "no unit"
            );
        });
    }

    #[test]
    fn equipped_matches_a_slot_token_or_a_class_or_subclass_name() {
        let s = UiScript::new().unwrap();
        s.eval::<()>("INVTYPE_SHIELD = 'Off Hand'").unwrap();
        let mut view = TestView {
            equipped: Some(vec![EquippedRow {
                inventory_type: 14,
                names: vec!["armor".into(), "shields".into()],
            }]),
            ..Default::default()
        };
        lending(&mut view, || {
            for hit in [
                "[equipped:Shields] a; b",
                "[worn:Armor] a; b",
                "[equipped:INVTYPE_SHIELD] a; b",
                "[equipped:Off Hand] a; b",
                "[equipped:Plate/Shields] a; b",
            ] {
                assert_eq!(verdict(&s, hit).as_deref(), Some("a"), "{hit}");
            }
            assert_eq!(verdict(&s, "[equipped:Plate] a; b").as_deref(), Some("b"));
            assert_eq!(
                verdict(&s, "[equipped] a; b").as_deref(),
                Some("b"),
                "no argument never holds"
            );
        });
        lending(&mut TestView::default(), || {
            assert_eq!(
                verdict(&s, "[equipped:Shields] a; b").as_deref(),
                Some("b"),
                "no player object never holds (`0x5efd99`)"
            );
        });
    }

    #[test]
    fn is_mounted_answers_one_or_nil() {
        let s = UiScript::new().unwrap();
        assert!(s
            .eval::<Option<i64>>("return IsMounted()")
            .unwrap()
            .is_none());
        lending(&mut player(&[PlayerTest::Mounted]), || {
            assert_eq!(s.eval::<i64>("return IsMounted()").unwrap(), 1);
        });
    }
}

#[cfg(test)]
mod tests {
    use crate::script::{UiScript, UnitGuids, UnitState};

    const ME: u64 = 0x10;
    const MOB: u64 = 0xF130_0000_0000_0001;

    fn script() -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_unit_guids(&UnitGuids {
            player: ME,
            target: MOB,
            ..Default::default()
        });
        s
    }

    fn parse(s: &UiScript, options: &str) -> String {
        s.eval::<String>(&format!(
            "local a, t = SecureCmdOptionParse({options:?}) return tostring(a) .. '|' .. tostring(t)"
        ))
        .unwrap()
    }

    #[test]
    fn plain_text_and_targets() {
        let s = script();
        assert_eq!(parse(&s, "Lesser Heal"), "Lesser Heal|nil");
        assert_eq!(parse(&s, "  Lesser Heal  "), "Lesser Heal|nil");
        assert_eq!(
            parse(&s, "[target=player] Lesser Heal"),
            "Lesser Heal|player"
        );
        assert_eq!(parse(&s, "[@player] Lesser Heal"), "Lesser Heal|player");
        assert_eq!(parse(&s, "[ TARGET= focus ] Heal"), "Heal|focus");
        assert_eq!(parse(&s, "[] Heal"), "Heal|nil", "an empty group passes");
        assert_eq!(parse(&s, ""), "|nil");
    }

    #[test]
    fn options_fall_through_to_the_first_that_passes() {
        let mut s = script();
        s.set_unit(
            "target",
            Some(UnitState {
                exists: true,
                can_attack: true,
                ..Default::default()
            }),
        );
        assert_eq!(parse(&s, "[help] Heal; [harm] Smite"), "Smite|nil");
        assert_eq!(parse(&s, "[help] Heal; [noharm] Smite; Wand"), "Wand|nil");
        assert_eq!(
            parse(&s, "[help] Heal"),
            "nil|nil",
            "no option passes: nothing returned"
        );
        assert_eq!(
            parse(&s, "[help][harm,@target] Smite"),
            "Smite|target",
            "groups are OR'd; the passing one names the target"
        );
        assert_eq!(parse(&s, "[harm:1] A; B"), "A|nil", "a numeric argument");
        assert_eq!(parse(&s, "[harm:0] A; B"), "B|nil");
    }

    #[test]
    fn stance_counts_only_while_shifted() {
        let mut s = script();
        let form = |active| crate::script::ShapeshiftFormView {
            active,
            ..Default::default()
        };
        // A lit paladin aura leaves the form byte clear: no stance.
        s.set_shapeshift_forms(vec![form(true), form(false)]);
        assert_eq!(parse(&s, "[stance] A; B"), "B|nil");
        assert_eq!(parse(&s, "[stance:1] A; B"), "B|nil");
        assert_eq!(parse(&s, "[nostance] A; B"), "A|nil");

        s.set_shapeshift_forms(vec![form(false), form(true)]);
        s.set_shapeshift_form_byte(18);
        assert_eq!(parse(&s, "[stance:2] A; B"), "A|nil");
        assert_eq!(parse(&s, "[form:1/2] A; B"), "A|nil");
        assert_eq!(parse(&s, "[stance] A; B"), "A|nil");
    }

    /// An unknown name holds; its group's first parse shows its line inside the call
    /// (`0x5f0f91` -> `0x5f011a`), and a group parsed before shows nothing (`0x5f0ed2`).
    #[test]
    fn an_unknown_condition_holds_and_its_groups_first_parse_shows_it() {
        let s = script();
        let shown = |s: &UiScript| {
            std::mem::take(&mut crate::script::model_mut_of(s.lua()).shown_lines)
                .into_iter()
                .map(|(key, arg)| format!("{key}:{}", arg.unwrap_or_default()))
                .collect::<Vec<_>>()
        };
        assert_eq!(parse(&s, "[bogus] A; B"), "A|nil");
        assert_eq!(shown(&s), ["ERR_UNKNOWN_MACRO_OPTION_S:bogus"]);
        assert_eq!(parse(&s, "[bogus] A; B"), "A|nil");
        assert!(shown(&s).is_empty(), "the same group text is parsed once");
        assert_eq!(parse(&s, "[nobogus] A; B"), "B|nil");
        assert_eq!(shown(&s), ["ERR_UNKNOWN_MACRO_OPTION_S:bogus"]);
        assert_eq!(
            parse(&s, "[Combat, zz] A; B"),
            "A|nil",
            "names match case-sensitively"
        );
        assert_eq!(
            shown(&s),
            [
                "ERR_UNKNOWN_MACRO_OPTION_S:Combat",
                "ERR_UNKNOWN_MACRO_OPTION_S:zz"
            ]
        );
        assert_eq!(parse(&s, "[][bogus2] A; B"), "A|nil");
        assert!(
            shown(&s).is_empty(),
            "a group after the passing one is not parsed"
        );
    }

    /// The line is a system chat row added inside the call (`0x5f011a` -> `0x5216f0`): its
    /// `CHAT_MSG_SYSTEM` has run before `SecureCmdOptionParse` returns.
    #[test]
    fn an_unknown_condition_adds_its_chat_line_inside_the_call() {
        let mut s = script();
        s.run(
            "ERR_UNKNOWN_MACRO_OPTION_S = 'Unknown macro option: %s'              Seen = nil local f = CreateFrame('Frame') f:RegisterEvent('CHAT_MSG_SYSTEM')              f:SetScript('OnEvent', function(_, _, msg) Seen = msg end)",
        )
        .unwrap();
        let mut view = crate::script::live::TestView::default();
        let in_call = s.with_live(&mut view, |s| {
            s.eval::<(String, String)>(
                "local a = SecureCmdOptionParse('[bogus] A; B') return a, Seen",
            )
            .unwrap()
        });
        assert_eq!(in_call, ("A".into(), "Unknown macro option: bogus".into()));
        assert_eq!(view.chat_lines, [(0, "Unknown macro option: bogus".into())]);
    }

    #[test]
    fn modifier_and_button_and_bars() {
        let mut s = script();
        assert_eq!(parse(&s, "[mod] A; B"), "B|nil");
        s.set_modifiers(true, false, false);
        assert_eq!(parse(&s, "[mod] A; B"), "A|nil");
        assert_eq!(parse(&s, "[mod:shift] A; B"), "A|nil");
        assert_eq!(parse(&s, "[mod:ctrl] A; B"), "B|nil");
        assert_eq!(
            parse(&s, "[button:1] A; B"),
            "A|nil",
            "LeftButton outside a click"
        );
        assert_eq!(parse(&s, "[button:2] A; B"), "B|nil");
        assert_eq!(parse(&s, "[bar:1] A; B"), "A|nil");
        assert_eq!(parse(&s, "[bar] A; B"), "B|nil", "no argument never holds");
        assert_eq!(parse(&s, "[bonusbar:0] A; B"), "A|nil");
    }
}
