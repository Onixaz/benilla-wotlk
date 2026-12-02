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
//! on `/` and trimmed. An unknown name posts `ERR_UNKNOWN_MACRO_OPTION_S` and holds.
//!
//! A boolean condition given an argument holds when its truth equals the argument's number
//! (`0x5eeb00`): `[combat:0]` is out of combat.
//!
//! The state no unit snapshot carries arrives in [`OptionState`] and [`EquippedForMacros`].

use mlua::{Lua, MultiValue, Value};

use super::Model;

/// The player's state the conditions read that no unit snapshot carries, pushed by the app.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OptionState {
    /// `swimming`: the player's `MOVEMENTFLAG_SWIMMING` (`[unit+0xa30] & 0x200000`, `0x5efa63`).
    pub swimming: bool,
    /// `mounted`: the player's mount display (`[unit+0x9c0]`, `0x5efb23`).
    pub mounted: bool,
    /// `flyable` (`0x5eee70`): the area's flying flag, and [`Self::northrend`] takes the training
    /// as well (`0x7261b0`).
    pub flyable: bool,
    /// The player is on the Northrend continent.
    pub northrend: bool,
    /// `flying`: the mover's `0x2000000` (`0x5efaa0`).
    pub flying: bool,
    /// While the player is seated in a vehicle (passenger state 3), the vehicle's `0x2000000`,
    /// which `IsFlying` reads instead of the player's (`0x612500`); the macro condition does not.
    pub seated_vehicle_flying: Option<bool>,
    /// `indoors`, and `outdoors` its opposite: the object's WMO test (`0x71b7f0`).
    pub indoors: bool,
    /// `stealth`: `UNIT_FIELD_BYTES_1` byte 2 bit `0x2` (`0x5efb70`).
    pub stealthed: bool,
}

/// One equipped item as `equipped`/`worn` reads it, names folded to lowercase.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EquippedRow {
    pub inventory_type: u32,
    /// `ItemClass.dbc`'s name, then `ItemSubClass.dbc`'s verbose and display names.
    pub names: Vec<String>,
}

/// What `equipped`/`worn` (`0x5efd70`) compares: each slot token's name and localized text,
/// indexed by inventory type, and the equipped items.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EquippedForMacros {
    pub type_names: Vec<[String; 2]>,
    pub items: Vec<EquippedRow>,
}

impl EquippedForMacros {
    /// An argument naming a slot (type above 0) matches an item of that slot and nothing else;
    /// any other matches an item's class or subclass (`0x517740`). No argument never holds.
    fn matches(&self, args: &[&str]) -> bool {
        args.iter().any(|arg| {
            let arg = arg.to_lowercase();
            match self
                .type_names
                .iter()
                .position(|n| n[0] == arg || n[1] == arg)
            {
                Some(slot) if slot > 0 => {
                    self.items.iter().any(|i| i.inventory_type as usize == slot)
                }
                _ => self.items.iter().any(|i| i.names.contains(&arg)),
            }
        })
    }
}

impl super::UiScript {
    /// Push the player state [`OptionState`] carries.
    pub fn set_option_state(&mut self, state: OptionState) {
        set_field!(self, option_state, state);
    }

    /// Whether the book holds Cold Weather Flying, with no view lent.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_knows_cold_weather_flying(&mut self, knows: bool) {
        set_field!(self, knows_cold_weather_flying, knows);
    }

    /// Push what `equipped` and `worn` read.
    pub fn set_equipped_for_macros(&mut self, state: EquippedForMacros) {
        set_field!(self, equipped_for_macros, state);
    }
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

/// Evaluate one condition against `token`, the group's unit (`target` when it named none).
fn holds(model: &Model, token: &str, c: &Condition<'_>) -> Option<bool> {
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
        "swimming" => boolean(model.option_state.swimming, args),
        "mounted" => boolean(model.option_state.mounted, args),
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
        "flyable" => boolean(flyable(model), args),
        "flying" => boolean(model.option_state.flying, args),
        "indoors" => boolean(model.option_state.indoors, args),
        "outdoors" => boolean(!model.option_state.indoors, args),
        "stealth" => boolean(model.option_state.stealthed, args),
        "equipped" | "worn" => model.equipped_for_macros.matches(args),
        _ => return None,
    })
}

/// One group (`0x5ef5c0`): every condition holds, each negated by `no`, against the group's unit.
/// `Some(target)` when it passes. An unknown condition name holds, and goes onto `unknown` for its
/// line (`0x5f011a`).
fn group_passes<'a>(
    model: &mut Model,
    content: &'a str,
    unknown: &mut Vec<String>,
) -> Option<Option<&'a str>> {
    let (target, conditions) = parse_group(content);
    // An empty or absent target is the selection (`0x60b029`).
    let token = target.filter(|t| !t.is_empty()).unwrap_or("target");
    let token: String = token.chars().take(31).collect();
    for c in &conditions {
        let truth = match holds(model, &token, c) {
            Some(t) => t,
            None => {
                unknown.push(c.name.to_string());
                true
            }
        };
        if truth == c.negated {
            return None;
        }
    }
    Some(target)
}

/// Parse `options` as `0x5f0df0` does: the chosen option's text and its group's target, or
/// `None` when no option passes. Each unknown condition name met goes onto `unknown`, in order.
pub(crate) fn parse(
    model: &mut Model,
    options: &str,
    unknown: &mut Vec<String>,
) -> Option<(String, Option<String>)> {
    let bytes = options.as_bytes();
    let mut i = 0;
    loop {
        let mut text_start = i;
        let mut seen_group = false;
        let mut passed: Option<Option<&str>> = None;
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
                    passed = group_passes(model, trim(&options[open..close]), unknown);
                }
                i = (close + 1).min(bytes.len());
                text_start = i;
            } else {
                i += 1;
            }
        }
        if !seen_group || passed.is_some() {
            let text = trim(&options[text_start..i]).to_string();
            let target = passed
                .flatten()
                .filter(|t| !t.is_empty())
                .map(str::to_string);
            return Some((text, target));
        }
        if i >= bytes.len() {
            return None;
        }
        i += 1;
    }
}

/// The area's flying flag, and in Northrend the training too (`0x7261b0` with its flag set), the
/// book read at the call.
fn flyable(model: &Model) -> bool {
    model.option_state.flyable
        && (!model.option_state.northrend || knows_cold_weather_flying(model))
}

/// Whether the book holds Cold Weather Flying: the app's at the call, or the stand-in.
fn knows_cold_weather_flying(model: &Model) -> bool {
    match super::live::read_live(|l| l.knows_cold_weather_flying()).flatten() {
        Some(knows) => knows,
        None => stand_in_cold_weather(model),
    }
}

#[cfg(any(test, feature = "fixtures"))]
fn stand_in_cold_weather(model: &Model) -> bool {
    model.knows_cold_weather_flying
}

#[cfg(not(any(test, feature = "fixtures")))]
fn stand_in_cold_weather(_: &Model) -> bool {
    false
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    // `IsMounted()` (`0x6125a0`): the active player's mount, 1 or nil.
    lua.globals().set(
        "IsMounted",
        lua.create_function(|lua, ()| {
            let mounted = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data")
                .option_state
                .mounted;
            Ok(super::binding_abi::flag(mounted))
        })?,
    )?;
    // The player-state predicates, 1 or nil, each reading the state its macro condition reads:
    // `IsSwimming` (`0x6124a0`, the mover's `0x200000`), `IsFlying` (`0x612500`, `0x2000000`),
    // `IsStealthed` (`0x612610`, `UNIT_FIELD_BYTES_1` byte 2 bit `0x2`), `IsIndoors` and
    // `IsOutdoors` (`0x612300`, `0x612360`, the WMO test), and `IsFlyableArea` (`0x612260`), the
    // area's flag with Northrend's training, as `flyable` passes it (`0x7261b0` with 1). Seated in
    // a vehicle, `IsFlying` asks the vehicle's word, where the `flying` condition asks ours.
    type Pick = fn(&Model) -> bool;
    let predicates: [(&str, Pick); 6] = [
        ("IsSwimming", |m| m.option_state.swimming),
        ("IsFlying", |m| {
            m.option_state
                .seated_vehicle_flying
                .unwrap_or(m.option_state.flying)
        }),
        ("IsStealthed", |m| m.option_state.stealthed),
        ("IsIndoors", |m| m.option_state.indoors),
        ("IsOutdoors", |m| !m.option_state.indoors),
        ("IsFlyableArea", flyable),
    ];
    for (name, pick) in predicates {
        lua.globals().set(
            name,
            lua.create_function(move |lua, _: mlua::MultiValue| {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                Ok(super::binding_abi::flag(pick(&model)))
            })?,
        )?;
    }
    // SecureCmdOptionParse("options"): the option text and its target (nil when none), or nothing
    // when no option passes (`0x564b3f`). A non-string raises (`0x564b00`). An unknown condition
    // shows `ERR_UNKNOWN_MACRO_OPTION_S` inside the call (`0x5f011a`), once the parse lets go of
    // the model.
    lua.globals().set(
        "SecureCmdOptionParse",
        lua.create_function(|lua, options: Value| {
            let options = super::binding_abi::string_arg(
                lua,
                options,
                r#"Usage: SecureCmdOptionParse("options")"#,
            )?;
            let mut unknown = Vec::new();
            let parsed = {
                let mut model = crate::script::model_mut_of(lua);
                parse(&mut model, &options, &mut unknown)
            };
            for name in unknown {
                super::ui_errors::show_now_s(lua, "ERR_UNKNOWN_MACRO_OPTION_S", name);
            }
            let Some((text, target)) = parsed else {
                return Ok(MultiValue::new());
            };
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&text)?),
                match target {
                    Some(t) => Value::String(lua.create_string(&t)?),
                    None => Value::Nil,
                },
            ]))
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod state_condition_tests {
    use super::{EquippedForMacros, EquippedRow, OptionState};
    use crate::script::UiScript;

    fn verdict(s: &UiScript, options: &str) -> Option<String> {
        s.eval::<Option<String>>(&format!("return (SecureCmdOptionParse([[{options}]]))"))
            .unwrap()
    }

    #[test]
    fn the_player_state_conditions_read_the_pushed_state() {
        let mut s = UiScript::new().unwrap();
        for (cond, on) in [
            (
                "flyable",
                OptionState {
                    flyable: true,
                    ..Default::default()
                },
            ),
            (
                "flying",
                OptionState {
                    flying: true,
                    ..Default::default()
                },
            ),
            (
                "indoors",
                OptionState {
                    indoors: true,
                    ..Default::default()
                },
            ),
            (
                "stealth",
                OptionState {
                    stealthed: true,
                    ..Default::default()
                },
            ),
        ] {
            s.set_option_state(OptionState::default());
            assert_eq!(
                verdict(&s, &format!("[{cond}] a; b")).as_deref(),
                Some("b"),
                "{cond} off"
            );
            assert_eq!(
                verdict(&s, &format!("[{cond}:0] a; b")).as_deref(),
                Some("a"),
                "{cond}:0 off"
            );
            s.set_option_state(on);
            assert_eq!(
                verdict(&s, &format!("[{cond}] a; b")).as_deref(),
                Some("a"),
                "{cond} on"
            );
            assert_eq!(
                verdict(&s, &format!("[no{cond}] a; b")).as_deref(),
                Some("b"),
                "no{cond} on"
            );
        }
        s.set_option_state(OptionState::default());
        assert_eq!(verdict(&s, "[outdoors] a; b").as_deref(), Some("a"));
        s.set_option_state(OptionState {
            indoors: true,
            ..Default::default()
        });
        assert_eq!(verdict(&s, "[outdoors] a; b").as_deref(), Some("b"));
    }

    #[test]
    fn equipped_matches_a_slot_token_or_a_class_or_subclass_name() {
        let mut s = UiScript::new().unwrap();
        let mut type_names = vec![[String::new(), String::new()]; 29];
        type_names[14] = ["invtype_shield".into(), "off hand".into()];
        s.set_equipped_for_macros(EquippedForMacros {
            type_names,
            items: vec![EquippedRow {
                inventory_type: 14,
                names: vec!["armor".into(), "shields".into()],
            }],
        });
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
    }

    #[test]
    fn is_mounted_answers_one_or_nil() {
        let mut s = UiScript::new().unwrap();
        assert!(s
            .eval::<Option<i64>>("return IsMounted()")
            .unwrap()
            .is_none());
        s.set_option_state(OptionState {
            mounted: true,
            ..Default::default()
        });
        assert_eq!(s.eval::<i64>("return IsMounted()").unwrap(), 1);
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

    #[test]
    fn an_unknown_condition_holds_and_is_reported() {
        let mut s = script();
        assert_eq!(parse(&s, "[bogus] A; B"), "A|nil");
        assert_eq!(parse(&s, "[nobogus] A; B"), "B|nil");
        assert_eq!(
            parse(&s, "[Combat] A; B"),
            "A|nil",
            "names match case-sensitively"
        );
        assert_eq!(
            s.take_shown_s(),
            [
                ("ERR_UNKNOWN_MACRO_OPTION_S", "bogus".to_string()),
                ("ERR_UNKNOWN_MACRO_OPTION_S", "bogus".into()),
                ("ERR_UNKNOWN_MACRO_OPTION_S", "Combat".into()),
            ],
            "each shown inside its call"
        );
    }

    /// The line is a system chat row added inside the call (`0x5f011a` -> `0x5216f0`): its
    /// `CHAT_MSG_SYSTEM` has run before `SecureCmdOptionParse` returns.
    #[test]
    fn an_unknown_condition_adds_its_chat_line_inside_the_call() {
        let mut s = script();
        s.run(
            "ERR_UNKNOWN_MACRO_OPTION_S = 'Unknown macro option: %s' \
             Seen = nil local f = CreateFrame('Frame') f:RegisterEvent('CHAT_MSG_SYSTEM') \
             f:SetScript('OnEvent', function(_, _, msg) Seen = msg end)",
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
