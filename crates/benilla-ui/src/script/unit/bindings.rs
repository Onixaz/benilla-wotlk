//! The `Unit*` global registrations, over the per-token [`UnitState`](super::UnitState) snapshots.
//! Every predicate answers the number 1 or nil through [`super::unit_predicate`] or
//! [`flag`](super::super::binding_abi::flag): no binding in the reference's unit table calls
//! `lua_pushboolean`, though `IsPetAttackActive` outside it does.

use mlua::{Lua, MultiValue, Value};

use super::super::binding_abi::{bool_or_default, flag};
use super::super::calls::ScriptCall;
use super::{
    classification_word, grey_band, level_reads_unknown, pair_reaction, parse_unit_token,
    pick_unit_token, unit_is_grey, unit_predicate, unknownobject, with_unit, PlayerRecord,
    SelectionRequest, UnitBase, UnitTokenParse,
};

/// Bit 19 of a unit's flags word, the combat state `UnitAffectingCombat` tests (`0x60f8ac`).
const UNIT_FLAG_IN_COMBAT: u32 = 1 << 19;

/// The type `UnitPower` and `UnitPowerMax` read with no type argument, the unit's own display
/// power (`0x60ed72`, `0x60effd`).
const OWN_POWER_TYPE: i64 = 7;

/// The integer of `predictedHealth` or `predictedPower`, read at every call (`0x71c2c5`,
/// `0x71c2e8`); both are registered "1".
fn predicting(model: &crate::script::model::Model, name: &str) -> bool {
    model
        .cvars
        .get(name)
        .is_none_or(|slot| super::super::instance::atoi(&slot.value) != 0)
}

/// `UnitPower`/`UnitPowerMax`: the token must pass `lua_isstring`, else the usage line raises. A
/// numeric type goes through `lua_tointeger` (`0x84e070`, `fistp` at the default round-to-nearest)
/// and outside `0..=7` answers 0; 7 or no type is the unit's display type. A held unit answers
/// its own type, and another type only for the local player's current power (`0x4cee50`); the
/// maximum of any type answers for any held unit. A unit the client holds no object for answers
/// its party record's type alone (`0x513c30`), and an unknown token reads nobody, 0.
fn unit_power(
    lua: &Lua,
    token: Value,
    ty: Value,
    usage: &'static str,
    max: bool,
) -> mlua::Result<i64> {
    let token = super::super::binding_abi::string_arg(lua, token, usage)?;
    let ty = match ty {
        Value::Number(_) | Value::Integer(_) | Value::String(_) => lua
            .coerce_number(ty)?
            .map_or(OWN_POWER_TYPE, |n| n.round_ties_even() as i64),
        _ => OWN_POWER_TYPE,
    };
    if !(0..=OWN_POWER_TYPE).contains(&ty) {
        return Ok(0);
    }
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    let player = model.player_guid();
    let Some(u) = model.unit(&token) else {
        return Ok(0);
    };
    let own = i64::from(u.power_type);
    let ty = if ty == OWN_POWER_TYPE { own } else { ty };
    let field = u
        .field_powers
        .filter(|_| !predicting(&model, "predictedpower"));
    let shown = if ty == own {
        if max {
            u.max_power
        } else if let Some(powers) = field {
            usize::try_from(ty)
                .ok()
                .and_then(|i| powers.get(i))
                .copied()
                .unwrap_or(0)
        } else {
            u.power
        }
    } else if !u.has_object || (!max && (player == 0 || u.guid != player)) {
        0
    } else {
        let table = if max {
            &u.shown_max_powers
        } else {
            field.as_ref().unwrap_or(&u.shown_powers)
        };
        usize::try_from(ty)
            .ok()
            .and_then(|i| table.get(i))
            .copied()
            .unwrap_or(0)
    };
    Ok(i64::from(shown))
}

/// Our `PLAYER_XP` and `PLAYER_NEXT_LEVEL_XP` read at the call (`0x60ea60`, `0x60eae0`), zeros
/// with no player object; where no view holds units, a fixture's push.
fn player_xp(model: &crate::script::model::Model) -> (u32, u32) {
    match crate::script::read_live(|l| l.player_xp()).flatten() {
        Some(xp) => xp.unwrap_or_default(),
        #[cfg(any(test, feature = "fixtures"))]
        None => (model.player_xp, model.player_next_level_xp),
        #[cfg(not(any(test, feature = "fixtures")))]
        None => {
            let _ = model;
            (0, 0)
        }
    }
}

/// Our rest byte and rested pool read at the call (`0x51b8b0`, `0x51b960`), state 0 and an empty
/// pool with no player object; where no view holds units, a fixture's push.
fn player_rest(model: &crate::script::model::Model) -> (u8, u32) {
    match crate::script::read_live(|l| l.player_rest()).flatten() {
        Some(rest) => rest.unwrap_or_default(),
        #[cfg(any(test, feature = "fixtures"))]
        None => (model.rest_state, model.rest_pool),
        #[cfg(not(any(test, feature = "fixtures")))]
        None => {
            let _ = model;
            (0, 0)
        }
    }
}

/// Our player object's `PLAYER_FLAGS` read at the call, `None` with no object; where no view holds
/// units, a fixture's pushed bits.
fn player_flags(model: &crate::script::model::Model) -> Option<u32> {
    match crate::script::read_live(|l| l.active_player_flags()).flatten() {
        Some(flags) => flags,
        #[cfg(any(test, feature = "fixtures"))]
        None => model.unit("player").filter(|u| u.exists).map(|_| {
            (u32::from(model.resting) * 0x20)
                | (u32::from(model.partial_play_time) * 0x1000)
                | (u32::from(model.no_play_time) * 0x2000)
                | (u32::from(model.xp_user_disabled) * 0x0200_0000)
        }),
        #[cfg(not(any(test, feature = "fixtures")))]
        None => {
            let _ = model;
            None
        }
    }
}

/// A `PLAYER_FLAGS` bit of our player object read at the call, clear with none.
fn player_flag(bit: u32, model: &crate::script::model::Model) -> bool {
    player_flags(model).unwrap_or(0) & bit != 0
}

/// The `"player"` fast path of `UnitName`, `UnitRace`, `UnitClass`, `UnitClassBase`, `UnitSex` and
/// `UnitFactionGroup` (`0x60d0a0`): the record's answer when the token equals `"player"` whole and
/// case-insensitively; any other token, `"playerfoo"` included, goes to the resolver.
fn player_record_arm<T>(
    lua: &Lua,
    token: &Option<String>,
    f: impl FnOnce(&PlayerRecord) -> T,
) -> Option<T> {
    if !token
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("player"))
    {
        return None;
    }
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    Some(f(&model.player_record))
}

/// The class ids `GetComboPoints` (`0x611670`) accepts: it compares the class, `UNIT_FIELD_BYTES_0`
/// byte 1, with 4 and 0xb (`0x611712`).
const CLASS_ROGUE: u32 = 4;
const CLASS_DRUID: u32 = 11;

/// Register the `Unit*` globals.
pub(in crate::script) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    g.set(
        "UnitExists",
        lua.create_function(|lua, token: Option<String>| {
            unit_predicate(lua, &token, |u| u.exists)
        })?,
    )?;

    // `UnitIsVisible(unit)`: whether the client holds the unit's object, nothing else. Not
    // `UnitExists`: an out-of-range party member exists through its roster entry, unseen.
    g.set(
        "UnitIsVisible",
        lua.create_function(|lua, token: Option<String>| {
            unit_predicate(lua, &token, |u| u.has_object)
        })?,
    )?;

    // `GetUnitSpeed(unit)` (`0x613290`): the held unit's current movement speed in yd/s, else 0.
    g.set(
        "GetUnitSpeed",
        lua.create_function(|lua, token: Value| {
            let token = crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: GetUnitSpeed("unit")"#,
            )?;
            let guid = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                model.token_guid(&token)
            };
            let live =
                guid.and_then(|g| crate::script::live::read_live(|l| l.unit_speed(g)).flatten());
            let speed = match live {
                Some(s) => s,
                None => with_unit(lua, &Some(token), 0.0f32, |u| {
                    if u.has_object {
                        u.speed
                    } else {
                        0.0
                    }
                })?,
            };
            Ok(f64::from(speed))
        })?,
    )?;

    // `GetUnitPitch(unit)` (`0x613330`): the held unit's movement pitch in radians, else 0.
    g.set(
        "GetUnitPitch",
        lua.create_function(|lua, token: Value| {
            let token = crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: GetUnitPitch("unit")"#,
            )?;
            let guid = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                model.token_guid(&token)
            };
            let live =
                guid.and_then(|g| crate::script::live::read_live(|l| l.unit_pitch(g)).flatten());
            let pitch = match live {
                Some(p) => p,
                None => with_unit(lua, &Some(token), 0.0f32, |u| {
                    if u.has_object {
                        u.pitch
                    } else {
                        0.0
                    }
                })?,
            };
            Ok(f64::from(pitch))
        })?,
    )?;

    // `UnitIsTapped`/`UnitIsTappedByPlayer`: the object is present and its `UNIT_DYNAMIC_FLAGS` has
    // the mask bit, nothing more. Unlike `UnitIsVisible` they gate with `lua_isstring`: another
    // type raises `Usage:`, and a number raises `Unknown unit name`.
    for (name, usage, by_player) in [
        ("UnitIsTapped", r#"Usage: UnitIsTapped("unit")"#, false),
        (
            "UnitIsTappedByPlayer",
            r#"Usage: UnitIsTappedByPlayer("unit")"#,
            true,
        ),
    ] {
        g.set(
            name,
            lua.create_function(move |lua, token: Value| {
                let token = Some(crate::script::binding_abi::string_arg(lua, token, usage)?);
                let hit = with_unit(lua, &token, false, |u| {
                    if by_player {
                        u.tapped_by_player
                    } else {
                        u.tapped
                    }
                })?;
                Ok(flag(hit))
            })?,
        )?;
    }
    // `UnitIsTappedByAllThreatList(unit)` (`0x611230`): 1 or nil, the held object's
    // `UNIT_DYNAMIC_FLAGS` bit `0x80` (`0x611276`), every attacker credited; the same
    // `lua_isstring` gate.
    g.set(
        "UnitIsTappedByAllThreatList",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitIsTappedByAllThreatList("unit")"#,
            )?);
            let hit = with_unit(lua, &token, false, |u| {
                u.has_object && u.dynamic_flags & 0x80 != 0
            })?;
            Ok(flag(hit))
        })?,
    )?;

    // `IsReferAFriendLinked(unit)` (`0x51d1b0`): 1 or nil, never raising, and nil with no player
    // object; the token resolves to a guid (`0x60c1c0`) that the refer-a-friend test (`0x6d7590`)
    // asks.
    g.set(
        "IsReferAFriendLinked",
        lua.create_function(|lua, token: Value| {
            let token = crate::script::binding_abi::optional_string(lua, &token);
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            if model.player_guid() == 0 {
                return Ok(Value::Nil);
            }
            let unit = token.as_deref().and_then(|t| model.unit(t));
            let guid = token
                .as_deref()
                .and_then(|t| model.token_guid(t))
                .or_else(|| unit.as_deref().map(|u| u.guid))
                .unwrap_or(0);
            Ok(flag(crate::script::unit_menu::is_raf_player(
                &model,
                guid,
                unit.as_deref(),
            )))
        })?,
    )?;

    // `UnitIsPartyLeader(unit)`: a held player's `PLAYER_FLAGS` bit 0x1, for a stranger leading
    // their own party, or a GUID equal to the group leader's, for a member not held. No zero guard
    // (unlike `IsPartyLeader`): GUID 0 matches the zeroed leader, so `UnitIsPartyLeader(nil)`
    // answers 1 while ungrouped. No `Usage:` gate; a bad token or a number raises
    // `Unknown unit name`.
    g.set(
        "UnitIsPartyLeader",
        lua.create_function(|lua, token: Option<String>| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let by_flag = token
                .as_ref()
                .and_then(|t| model.unit(t))
                .is_some_and(|u| u.group_leader);
            // A token with no snapshot is GUID 0, the reference's `0:0`.
            let guid = token
                .as_ref()
                .and_then(|t| model.unit(t))
                .map_or(0, |u| u.guid);
            Ok(flag(by_flag || guid == model.group_cells().leader_guid))
        })?,
    )?;

    g.set(
        "UnitGUID",
        lua.create_function(|lua, token: Value| {
            let token =
                crate::script::binding_abi::string_arg(lua, token, r#"Usage: UnitGUID("unit")"#)?;
            // `0x60e630`: the token, or a roster name, to its guid (`0x60abf0` with `false`); 0 and
            // the no-focus sentinel read nil, anything else `0x` and sixteen upper-case hex digits,
            // a counter-hidden creature's low 24 bits zeroed.
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let Some(guid) = crate::script::unit_menu::guid_of(&model, &token)
                .filter(|&g| g != 0 && g != crate::script::focus::NOBODY)
            else {
                return Ok(Value::Nil);
            };
            let hidden = model
                .unit_named(&token, guid)
                .is_some_and(|u| u.counter_hidden);
            let shown = if hidden { guid & !0xff_ffff } else { guid };
            Ok(Value::String(lua.create_string(format!("0x{shown:016X}"))?))
        })?,
    )?;

    g.set(
        "UnitName",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitName("unit")"#,
            )?);
            // Two values: the name, and the realm, nil for a same-realm player or a non-player, so
            // always nil in single-realm benilla. A second argument (stock `UnitPopup.lua:106`
            // passes `true`) is not read. The name is nil only for an empty `"player"` buffer or
            // GUID 0; otherwise a string, `UNKNOWNOBJECT` until the name cache answers, as for a
            // new pet. A seated snapshot answers even where `exists` is false; the `"player"` arm
            // reads the local name buffer, never the unit.
            if let Some(seeded) = player_record_arm(lua, &token, |r| r.name.clone()) {
                let name = if seeded.is_empty() {
                    Value::Nil
                } else {
                    Value::String(lua.create_string(&seeded)?)
                };
                return Ok((name, Value::Nil));
            }
            let name = with_unit(lua, &token, None, |u| Some((u.guid, u.name.clone())))?;
            // A held unit's name through the name cache, asked for on a miss (`0x60e824`); the
            // other getters read with no ask.
            let name = name.map(|(guid, name)| {
                crate::script::world_loan::read_unit_name(guid)
                    .flatten()
                    .flatten()
                    .or(name)
            });
            let name = match name {
                None => Value::Nil,
                Some(Some(n)) => Value::String(lua.create_string(&n)?),
                Some(None) => Value::String(unknownobject(lua)?),
            };
            Ok((name, Value::Nil))
        })?,
    )?;

    g.set(
        "UnitHealth",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitHealth("unit")"#,
            )?);
            let predicted = predicting(
                &lua.app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data"),
                "predictedhealth",
            );
            with_unit(lua, &token, 0i64, |u| {
                let field = u.field_health.filter(|_| !predicted);
                i64::from(field.unwrap_or(u.health))
            })
        })?,
    )?;

    g.set(
        "UnitHealthMax",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitHealthMax("unit")"#,
            )?);
            with_unit(lua, &token, 0i64, |u| i64::from(u.max_health))
        })?,
    )?;

    // UnitLevel: the raw level (a raw 0 stays 0), or -1 for a world boss or a hostile unit 10 or
    // more levels above the player. The reference's attackable-decay override
    // (`max(1, raw - round(min(b, 100) * 0.05))`, `b` an untraced byte not seen set) is not built.
    g.set(
        "UnitLevel",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitLevel("unit")"#,
            )?);
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let Some(u) = token.as_ref().and_then(|t| model.unit(t)) else {
                return Ok(0i64);
            };
            // The hostile and boss legs run before the level test (`0x60fa83`-`0x60fabd`): a boss
            // at level 0 reads -1, any other level 0 reads 0 (`0x60face`).
            Ok(
                if u.is_boss
                    || (u.level != 0
                        && level_reads_unknown(&u, crate::script::item_stats::player_level()))
                {
                    -1
                } else {
                    i64::from(u.level)
                },
            )
        })?,
    )?;

    // UnitIsCorpse: the token names a corpse object, a released player's remains; a dead unit is
    // not one. No feed sets `corpse_object`, so this answers nil.
    g.set(
        "UnitIsCorpse",
        lua.create_function(|lua, token: Option<String>| {
            unit_predicate(lua, &token, |u| u.corpse_object)
        })?,
    )?;

    // UnitCanAttack delegates to the attack check. The snapshot holds only whether the player can
    // attack the unit, fed for `target`, `targettarget` and `npc`, and that answers both argument
    // orders; the reverse direction stock FrameXML also asks (`TargetFrame.lua:147`) is not built.
    g.set(
        "UnitCanAttack",
        lua.create_function(|lua, (a, b): (Value, Value)| {
            // Both arguments are `lua_isstring`-gated, so either one nil raises.
            let a = Some(crate::script::binding_abi::string_arg(
                lua,
                a,
                r#"Usage: UnitCanAttack("unit", "otherUnit")"#,
            )?);
            let b = Some(crate::script::binding_abi::string_arg(
                lua,
                b,
                r#"Usage: UnitCanAttack("unit", "otherUnit")"#,
            )?);
            let token = pick_unit_token(&a, &b);
            unit_predicate(lua, &token, |u| u.can_attack)
        })?,
    )?;

    // GetQuestGreenRange: the green-to-grey boundary `QuestLogFrame.lua:593` buckets by, from the
    // client's level table. The reference answers 0 with no player object; here a level of 0 reads
    // the table's first entry, 4.
    g.set(
        "GetQuestGreenRange",
        lua.create_function(|_, ()| {
            Ok(i64::from(grey_band(
                crate::script::item_stats::player_level(),
            )))
        })?,
    )?;

    // UnitIsDead (`0x60f480`), UnitIsGhost (`0x60f580`) and UnitIsDeadOrGhost (`0x60f680`) read
    // the held unit at call time; a unit the client holds no object for answers its party record.
    for (name, ask) in [
        ("UnitIsDead", DeathAsk::Dead),
        ("UnitIsGhost", DeathAsk::Ghost),
        ("UnitIsDeadOrGhost", DeathAsk::DeadOrGhost),
    ] {
        g.set(
            name,
            lua.create_function(move |lua, token: Value| {
                let usage = match ask {
                    DeathAsk::Dead => r#"Usage: UnitIsDead("unit")"#,
                    DeathAsk::Ghost => r#"Usage: UnitIsGhost("unit")"#,
                    DeathAsk::DeadOrGhost => r#"Usage: UnitIsDeadOrGhost("unit")"#,
                };
                let token = crate::script::binding_abi::string_arg(lua, token, usage)?;
                Ok(flag(unit_reads_dead(lua, &token, ask)))
            })?,
        )?;
    }

    // UnitReaction(unit, other) (12340 `0x60d280`): both tokens resolved (`0x60c1f0`), then
    // `0x7251c0(unit, other)` plus one (`0x60d2dc`), so 1-based, 5 for a unit toward itself; nil
    // (`0x60d300`) when either names no unit. Our reaction 0 means "not fed" and also answers nil,
    // where the reference answers a number. [`pair_reaction`] reads the pair.
    g.set(
        "UnitReaction",
        lua.create_function(|lua, (a, b): (Value, Value)| {
            // Both arguments are `lua_isstring`-gated, so either one nil raises.
            let usage = r#"Usage: UnitReaction("unit", "otherUnit")"#;
            let a = crate::script::binding_abi::string_arg(lua, a, usage)?;
            let b = crate::script::binding_abi::string_arg(lua, b, usage)?;
            Ok(pair_reaction(lua, &a, &b).map_or(Value::Nil, |r| Value::Integer(i64::from(r))))
        })?,
    )?;

    // UnitIsEnemy (12340 `0x60d330`) asks the same `0x7251c0(unit, other)` and answers 1 at 0 or 1
    // (`0x60d38b`), 1 or 2 on `UnitReaction`'s scale; UnitIsFriend (`0x60d3d0`) through `0x514050`
    // at 4 and up, 5 on that scale. An unfed or unresolved pair is neither. Not built:
    // UnitIsFriend's creature-template leg (`0x715df0`, type flag bit 26) and its party-roster
    // leg for a unit with no object (`0x512a30`).
    g.set(
        "UnitIsEnemy",
        lua.create_function(|lua, (a, b): (Value, Value)| {
            // Both arguments are `lua_isstring`-gated, so either one nil raises.
            let usage = r#"Usage: UnitIsEnemy("unit", "otherUnit")"#;
            let a = crate::script::binding_abi::string_arg(lua, a, usage)?;
            let b = crate::script::binding_abi::string_arg(lua, b, usage)?;
            Ok(flag(pair_reaction(lua, &a, &b).is_some_and(|r| r <= 2)))
        })?,
    )?;
    g.set(
        "UnitIsFriend",
        lua.create_function(|lua, (a, b): (Value, Value)| {
            // Both arguments are `lua_isstring`-gated, so either one nil raises.
            let usage = r#"Usage: UnitIsFriend("unit", "otherUnit")"#;
            let a = crate::script::binding_abi::string_arg(lua, a, usage)?;
            let b = crate::script::binding_abi::string_arg(lua, b, usage)?;
            Ok(flag(pair_reaction(lua, &a, &b).is_some_and(|r| r >= 5)))
        })?,
    )?;

    // UnitSelectionColor(unit) (12340 `0x60da00`): `lua_isstring`-gated, then the ARGB dword
    // `0x521bf0` resolves for the unit's guid, pushed as r, g, b, a, each byte times 1/255
    // (`[0x9ead78]`). The app resolves the dword ([`UnitState::selection_color`]); a token naming
    // no fed unit reads the resolver's no-object answer, blue `0xFF0000FF` (`0x522093`).
    g.set(
        "UnitSelectionColor",
        lua.create_function(|lua, token: Value| {
            let token = crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitSelectionColor("unit")"#,
            )?;
            let argb = with_unit(lua, &Some(token), 0, |u| u.selection_color)?;
            let argb = if argb == 0 { 0xFF00_00FF } else { argb };
            let channel = |shift: u32| f64::from((argb >> shift) & 0xff) / 255.0;
            Ok((channel(16), channel(8), channel(0), channel(24)))
        })?,
    )?;

    // UnitIsCivilian(unit): killing the unit would be dishonorable, the predicate. It shares
    // `is_civilian_kill` with the tooltip's civilian line and `UnitPVPName`, so all agree.
    g.set(
        "UnitIsCivilian",
        lua.create_function(|lua, unit: Value| {
            let unit = Some(crate::script::binding_abi::string_arg(
                lua,
                unit,
                r#"Usage: UnitIsCivilian("unit")"#,
            )?);
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let player_level = crate::script::item_stats::player_level();
            Ok(flag(unit.and_then(|u| model.unit(&u)).is_some_and(|u| {
                super::is_civilian_kill(&u, player_level)
            })))
        })?,
    )?;
    // UnitPlayerControlled(unit): `UNIT_FIELD_FLAGS` bit 0x8, vmangos
    // `UNIT_FLAG_PLAYER_CONTROLLED`, so a player's pet or a charmed creature answers 1 where
    // `UnitIsPlayer` answers nil. An unrecognised token answers nil here; the reference raises.
    g.set(
        "UnitPlayerControlled",
        lua.create_function(|lua, unit: Option<String>| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(flag(
                unit.and_then(|u| model.unit(&u))
                    .is_some_and(|u| u.player_controlled),
            ))
        })?,
    )?;
    g.set(
        "UnitIsPlayer",
        lua.create_function(|lua, token: Option<String>| {
            unit_predicate(lua, &token, |u| u.is_player)
        })?,
    )?;
    // `UnitIsTrivial(unit)` (`0x6112b0`): 1 or nil, the held object's grey test (`0x6de130`), never
    // for a player; the same `lua_isstring` gate as `UnitIsTapped`.
    g.set(
        "UnitIsTrivial",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitIsTrivial("unit")"#,
            )?);
            let player_level = crate::script::item_stats::player_level();
            let hit = with_unit(lua, &token, false, |u| {
                u.has_object && !u.is_player && unit_is_grey(player_level, u.level)
            })?;
            Ok(flag(hit))
        })?,
    )?;
    // UnitIsPlusMob(unit): `UNIT_FIELD_FLAGS` bit 0x40, never the creature rank. The server sets it
    // for a non-pet above normal rank (`Creature.cpp:637`), so a rare answers 1, and an uncached
    // creature still answers from its flags.
    g.set(
        "UnitIsPlusMob",
        lua.create_function(|lua, token: Option<String>| {
            // No `lua_isstring` gate, so nil answers nil; an unrecognised token still raises in the
            // resolver.
            unit_predicate(lua, &token, |u| u.flags & 0x40 != 0)
        })?,
    )?;

    // UnitIsUnit(a, b): both units exist and are the same token or share a nonzero GUID.
    g.set(
        "UnitIsUnit",
        lua.create_function(|lua, (a, b): (Value, Value)| {
            // Both arguments are `lua_isstring`-gated, so either one nil raises.
            let a = Some(crate::script::binding_abi::string_arg(
                lua,
                a,
                r#"Usage: UnitIsUnit("unit", "otherUnit")"#,
            )?);
            let b = Some(crate::script::binding_abi::string_arg(
                lua,
                b,
                r#"Usage: UnitIsUnit("unit", "otherUnit")"#,
            )?);
            // Both go through the resolver, so either one unrecognised raises.
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let (Some(a), Some(b)) = (a, b) else {
                return Ok(Value::Nil);
            };
            let (Some(ua), Some(ub)) = (model.unit(&a), model.unit(&b)) else {
                return Ok(Value::Nil);
            };
            if !ua.exists || !ub.exists {
                return Ok(Value::Nil);
            }
            Ok(flag(a == b || (ua.guid != 0 && ua.guid == ub.guid)))
        })?,
    )?;

    // UnitAffectingCombat(unit): 1 in combat, else nil. No such unit takes the same arm as a unit
    // out of combat, so it cannot probe existence. A missing argument, or one neither string nor
    // number, raises `Usage:`, unlike `UnitInRaid`. Bit 19 of the named unit's live flags word
    // (`0x60f8ac`).
    g.set(
        "UnitAffectingCombat",
        lua.create_function(|lua, token: Value| {
            let token = super::super::binding_abi::string_arg(
                lua,
                token,
                "Usage: UnitAffectingCombat(\"unit\")",
            )?;
            let guid = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data")
                .token_guid(&token);
            let hot = crate::script::read_live(|live| {
                guid.and_then(|g| live.unit_flags(g))
                    .is_some_and(|f| f & UNIT_FLAG_IN_COMBAT != 0)
            });
            Ok(flag(hot == Some(true)))
        })?,
    )?;

    // HasFullControl(): the active player held (type mask 0x10 at `0x611612`), not looking through
    // far sight, with health above zero and the control flag set (`0x611603`-`0x611637`); with no
    // view lent, the game start's in-control default (`0x52b8a0`). The stock unit menu greys Trade
    // and Duel on it.
    g.set(
        "HasFullControl",
        lua.create_function(|_, ()| {
            let full = crate::script::read_live(|live| {
                live.active_player()
                    .and_then(|p| live.unit_health(p))
                    .is_some_and(|h| h > 0)
                    && !live.far_sight()
                    && live.has_control()
            });
            Ok(flag(full.unwrap_or(true)))
        })?,
    )?;

    // UnitPlayerOrPetInParty/InRaid(unit): the unit or its owner (`UnitState::owner`) is in the
    // group. The reference's predicate behind is untraced; the owner reading is benilla's.
    for (name, raid) in [
        ("UnitPlayerOrPetInParty", false),
        ("UnitPlayerOrPetInRaid", true),
    ] {
        g.set(
            name,
            lua.create_function(move |lua, token: Option<String>| {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let Some(u) = token.as_ref().and_then(|t| model.unit(t)) else {
                    return Ok(Value::Nil);
                };
                if !u.exists || u.guid == 0 {
                    return Ok(Value::Nil);
                }
                let me = model.unit("player").map(|p| p.guid).unwrap_or(0);
                let in_group = |guid: u64| {
                    guid != 0 && {
                        let at = model.group_membership(guid);
                        if raid {
                            at.raid_row.is_some()
                        } else {
                            guid == me || at.party_slot.is_some()
                        }
                    }
                };
                let cells = model.group_cells();
                let grouped = if raid {
                    cells.raid_count != 0
                } else {
                    cells.party_count != 0
                };
                let hit = grouped && (in_group(u.guid) || in_group(u.owner));
                Ok(flag(hit))
            })?,
        )?;
    }

    // UnitInRaid(unit): the constant 1 on a hit, never an index. The reference never raises
    // `Usage:`: a missing or uncoercible argument is GUID 0, a miss. The roster holds the player,
    // unlike `UnitInParty`'s.
    g.set(
        "UnitInRaid",
        lua.create_function(|lua, token: Option<String>| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let hit = token
                .as_ref()
                .and_then(|t| model.unit(t))
                .filter(|u| u.exists && u.guid != 0)
                .is_some_and(|u| model.group_membership(u.guid).raid_row.is_some());
            Ok(flag(hit))
        })?,
    )?;

    // UnitInBattleground(unit) (`0x60caa0`): the unit's 0-based raid roster row (`0x608130`), but
    // only on a battleground or arena map (`InstanceType` 3 or 4, `0x572f50`); nil otherwise. The
    // token is never checked: a missing or unknown one is GUID 0, a miss.
    g.set(
        "UnitInBattleground",
        lua.create_function(|lua, token: Option<String>| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            if !matches!(super::super::instance::current_instance_type(), Some(3 | 4)) {
                return Ok(Value::Nil);
            }
            let row = token
                .as_ref()
                .and_then(|t| model.unit(t))
                .filter(|u| u.exists && u.guid != 0)
                .and_then(|u| model.group_membership(u.guid).raid_row);
            Ok(row.map_or(Value::Nil, |i| Value::Number(i as f64)))
        })?,
    )?;

    // UnitInParty(unit): the grouped player or a party member, by token or by roster GUID.
    g.set(
        "UnitInParty",
        lua.create_function(|lua, token: Option<String>| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let Some(t) = token else {
                return Ok(Value::Nil);
            };
            let Some(u) = model.unit(&t) else {
                return Ok(Value::Nil);
            };
            let grouped = model.group_cells().party_count != 0;
            if !u.exists || !grouped {
                return Ok(Value::Nil);
            }
            // A `partyN` token itself names a member; a chain off one (`party1target`) names
            // whoever that member targets, which the guid arms below judge.
            let party_slot = matches!(
                parse_unit_token(&t),
                UnitTokenParse::Unit {
                    base: UnitBase::Party(_),
                    hops
                } if hops.is_empty()
            );
            let hit = party_slot
                || t.eq_ignore_ascii_case("player")
                || (u.guid != 0
                    && (model.unit("player").is_some_and(|p| p.guid == u.guid)
                        || model.group_membership(u.guid).party_slot.is_some()));
            Ok(flag(hit))
        })?,
    )?;

    // UnitCanAssist("unit", "otherUnit") (`0x60d690` -> `0x7293d0`): the player toward the other
    // token, as `UnitCanAttack`
    // pairs them; the stock secure click asks it of the clicked unit (`SecureTemplates.lua:491`).
    g.set(
        "UnitCanAssist",
        lua.create_function(|lua, (a, b): (Value, Value)| {
            let usage = r#"Usage: UnitCanAssist("unit", "otherUnit")"#;
            let a = Some(crate::script::binding_abi::string_arg(lua, a, usage)?);
            let b = Some(crate::script::binding_abi::string_arg(lua, b, usage)?);
            let token = pick_unit_token(&a, &b);
            unit_predicate(lua, &token, |u| u.can_assist)
        })?,
    )?;

    // Deviation: UnitCanCooperate answers 1 for a friendly (5 and up) player, because the engine
    // carries no faction templates; the reference resolves their cooperation masks. The verdict
    // matches for the unit popup's invite and whisper gates.
    g.set(
        "UnitCanCooperate",
        lua.create_function(|lua, (a, b): (Value, Value)| {
            // Both arguments are `lua_isstring`-gated, so either one nil raises.
            let a = Some(crate::script::binding_abi::string_arg(
                lua,
                a,
                r#"Usage: UnitCanCooperate("unit", "otherUnit")"#,
            )?);
            let b = Some(crate::script::binding_abi::string_arg(
                lua,
                b,
                r#"Usage: UnitCanCooperate("unit", "otherUnit")"#,
            )?);
            let token = pick_unit_token(&a, &b);
            let ok = with_unit(lua, &token, false, |u| {
                u.exists && u.is_player && u.reaction >= 5
            })?;
            Ok(flag(ok))
        })?,
    )?;

    // GetRaidTargetIndex(unit): the mark, 1 to 8, or nil.
    g.set(
        "GetRaidTargetIndex",
        lua.create_function(|lua, token: Value| {
            // Gated; the unquoted `unit` is the reference's spelling.
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                "Usage: GetRaidTargetIndex(unit)",
            )?);
            // The token's guid against the board at the call (`0x572ab0` -> `0x5728c0`): the walk has no zero guard, so a token naming nobody matches the first unset icon, as in 12340.
            let idx = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let guid = model
                    .token_guid(token.as_deref().unwrap_or_default())
                    .unwrap_or(0);
                model
                    .raid_targets()
                    .iter()
                    .position(|&m| m == guid)
                    .map_or(0, |i| i as u8 + 1)
            };
            Ok(if idx > 0 {
                Value::Integer(i64::from(idx))
            } else {
                Value::Nil
            })
        })?,
    )?;

    // The party frame's status predicates; 1.12 has no unit AFK or DND predicate.
    g.set(
        "UnitIsConnected",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitIsConnected("unit")"#,
            )?);
            unit_predicate(lua, &token, |u| u.is_connected)
        })?,
    )?;
    // UnitIsAFK(unit) (`0x60cc30`) answers nil for a held player the player can attack, before
    // the flag (`0x60cccd`); UnitIsDND(unit) (`0x60cd50`) has no such gate.
    g.set(
        "UnitIsAFK",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitIsAFK("unit")"#,
            )?);
            unit_predicate(lua, &token, |u| u.afk && !u.can_attack)
        })?,
    )?;
    g.set(
        "UnitIsDND",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitIsDND("unit")"#,
            )?);
            unit_predicate(lua, &token, |u| u.dnd)
        })?,
    )?;
    // UnitGroupRolesAssigned(unit) (`0x60c810`): three booleans off the role bits, tank, healer,
    // damage (`0x60c869` on). No usage gate: a bad token is GUID 0, no role.
    g.set(
        "UnitGroupRolesAssigned",
        lua.create_function(|lua, token: Option<String>| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let roles = token
                .as_deref()
                .and_then(|t| model.unit(t))
                .map_or(0, |u| u.group_roles);
            Ok((roles & 0x2 != 0, roles & 0x4 != 0, roles & 0x8 != 0))
        })?,
    )?;
    g.set(
        "UnitIsPVP",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitIsPVP("unit")"#,
            )?);
            unit_predicate(lua, &token, |u| u.pvp)
        })?,
    )?;
    g.set(
        "UnitIsPVPFreeForAll",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitIsPVPFreeForAll("unit")"#,
            )?);
            unit_predicate(lua, &token, |u| u.is_pvp_ffa)
        })?,
    )?;
    // UnitIsPVPSanctuary(unit) (`0x60cf20`): the held unit's sanctuary bit, 1 or nil. The reference
    // reads its argument with no type check, so anything that names no unit is a miss, unraised.
    g.set(
        "UnitIsPVPSanctuary",
        lua.create_function(|lua, token: Value| {
            let token = lua.coerce_string(token)?.map(|s| s.to_string_lossy());
            let hit = with_unit(lua, &token, false, |u| u.has_object && u.pvp_sanctuary)?;
            Ok(flag(hit))
        })?,
    )?;
    // UnitIsFeignDeath(unit) (`0x60f3d0`): 1 when a held unit of the player's own group shows dead
    // by its dynamic flags (`UNIT_DYNAMIC_FLAGS` bit `0x20`), else nil. The group test
    // (`0x512a30`) takes the player, a party or raid member, or a pet of one; a feigning stranger
    // reads nil.
    g.set(
        "UnitIsFeignDeath",
        lua.create_function(|lua, token: Value| {
            let token = crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitIsFeignDeath("unit")"#,
            )?;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let Some(u) = model.unit(&token).filter(|u| u.exists && u.has_object) else {
                return Ok(Value::Nil);
            };
            let me = model.group_cells().own_guid;
            let ours = |guid: u64| {
                guid != 0
                    && (guid == me || {
                        let at = model.group_membership(guid);
                        at.party_slot.is_some() || at.raid_row.is_some()
                    })
            };
            Ok(flag(
                (ours(u.guid) || ours(u.owner)) && u.dynamic_flags & 0x20 != 0,
            ))
        })?,
    )?;
    // UnitFactionGroup(unit) (`0x60d0a0`) → FactionGroup.dbc's `InternalName` (field 2), which
    // stock FrameXML builds texture paths from (`PlayerFrame.lua:68`), and its localized `Name0`
    // (field 3); nil, nil for a unit with no side or no snapshot. The `"player"` arm reads the
    // character-select record's race byte (`0x6b1070`), never the unit resolver or live template.
    g.set(
        "UnitFactionGroup",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitFactionGroup("unit")"#,
            )?);
            if let Some(pair) = player_record_arm(lua, &token, |r| r.faction_group.clone()) {
                return match pair {
                    Some((english, localized)) => {
                        let a = Value::String(lua.create_string(&english)?);
                        let b = if localized.is_empty() {
                            a.clone()
                        } else {
                            Value::String(lua.create_string(&localized)?)
                        };
                        Ok((a, b))
                    }
                    None => Ok((Value::Nil, Value::Nil)),
                };
            }
            let pair = with_unit(lua, &token, (None, None), |u| {
                (u.faction_group.clone(), u.faction_group_localized.clone())
            })?;
            match pair {
                (Some(english), localized) => {
                    let a = Value::String(lua.create_string(&english)?);
                    let b = match localized {
                        Some(l) if !l.is_empty() => Value::String(lua.create_string(&l)?),
                        _ => a.clone(),
                    };
                    Ok((a, b))
                }
                (None, _) => Ok((Value::Nil, Value::Nil)),
            }
        })?,
    )?;

    // UnitRace(unit) → localized, raceFile; UnitClass(unit) → localized, classFileName; nil, nil
    // for a unit without one.
    g.set(
        "UnitRace",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitRace("unit")"#,
            )?);
            // The `"player"` arm reads the character-select record's race byte, never the unit
            // resolver.
            if let Some(pair) = player_record_arm(lua, &token, |r| r.race.clone()) {
                return match pair {
                    Some((loc, file)) => Ok((
                        Value::String(lua.create_string(&loc)?),
                        Value::String(lua.create_string(&file)?),
                    )),
                    None => Ok((Value::Nil, Value::Nil)),
                };
            }
            let pair = with_unit(lua, &token, None, |u| {
                u.race.clone().zip(u.race_file.clone())
            })?;
            match pair {
                Some((loc, file)) => Ok((
                    Value::String(lua.create_string(&loc)?),
                    Value::String(lua.create_string(&file)?),
                )),
                None => Ok((Value::Nil, Value::Nil)),
            }
        })?,
    )?;
    // UnitClassBase(unit) (`0x610040`): `ChrClasses.dbc`'s name and file for the class byte,
    // the player's from the record (`0x610094`); the pair `UnitClass` answers.
    g.set(
        "UnitClassBase",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitClassBase("unit")"#,
            )?);
            class_pair(lua, &token)
        })?,
    )?;
    g.set(
        "UnitClass",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitClass("unit")"#,
            )?);
            class_pair(lua, &token)
        })?,
    )?;
    // UnitHasRelicSlot(unit): a player unit's class has a relic slot, `ChrClasses.dbc` field 16
    // (`ds:`), which the app resolves; no class id is compared in code. Field 16 is in the
    // `patch.MPQ` copy only, set for Paladin, Shaman and Druid. No `"player"` fast path, so any
    // token answers, as stock `InspectPaperDollFrame.lua:123` needs.
    g.set(
        "UnitHasRelicSlot",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitHasRelicSlot("unit")"#,
            )?);
            let has = with_unit(lua, &token, false, |u| u.has_relic_slot)?;
            Ok(flag(has))
        })?,
    )?;

    // GetDamageBonusStat(): the active player's `ChrClasses.dbc` field 2 plus one, the 1-based
    // `UnitStat` index its melee damage scales with; 0 with no player or no class row. No stock
    // caller.
    g.set(
        "GetDamageBonusStat",
        lua.create_function(|lua, ()| {
            let stat = with_unit(lua, &Some("player".to_string()), None, |u| {
                u.damage_bonus_stat
            })?;
            Ok(stat.map_or(0, |s| i64::from(s) + 1))
        })?,
    )?;

    // UnitSex(unit): 2 male, 3 female, or 1 neuter, which no feed sends. A unit that does not
    // resolve answers 2, never nil.
    g.set(
        "PlayerCanTeleport",
        lua.create_function(|lua, ()| {
            // `0x60d8f0`: stunned, confused and fleeing players cannot.
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let flags = model.unit("player").map_or(0, |u| u.flags);
            Ok(flags & (0x40000 | 0x800000 | 0x400000) == 0)
        })?,
    )?;
    g.set(
        "UnitIsControlling",
        lua.create_function(|lua, token: Value| {
            // `0x613c90`: a held unit with its charm or summon field set, 1 or nil.
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let held = crate::script::binding_abi::optional_string(lua, &token).and_then(|t| {
                model
                    .unit(&t)
                    .filter(|u| u.exists && u.has_object)
                    .map(std::borrow::Cow::into_owned)
            });
            Ok(crate::script::binding_abi::flag(
                held.is_some_and(|u| u.controlling),
            ))
        })?,
    )?;
    g.set(
        "UnitSex",
        lua.create_function(|lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitSex("unit")"#,
            )?);
            // The `"player"` arm reads the record's byte into `{2, 3, 1, 6}` unchecked, so an unset
            // record answers 2 there too.
            let sex = match player_record_arm(lua, &token, |r| r.sex) {
                Some(sex) => sex,
                None => with_unit(lua, &token, 0u8, |u| u.sex)?,
            };
            Ok(Value::Integer(i64::from(if sex == 0 { 2 } else { sex })))
        })?,
    )?;

    // UnitCreatureType(unit): one string, nil for a token naming no unit and for a type of 0. The
    // type is the snapshot's, which the app resolved as the reference's does: the shapeshift form's
    // (`SpellShapeshiftForm.dbc` column 12, only above 0), else the cached creature record's, else
    // the race's (`ChrRaces.dbc` column 9). A snapshot with no descriptor behind it carries none,
    // as the reference's token resolver finds no object for it. A missing argument, or one neither
    // string nor number, raises `Usage:`.
    g.set(
        "UnitCreatureType",
        lua.create_function(|lua, token: Value| {
            let token = match &token {
                Value::String(s) => Some(s.to_str()?.to_string()),
                // A number passes `lua_isstring`; here it answers nil, where the reference's
                // resolver raises `Unknown unit name` for it.
                Value::Number(_) | Value::Integer(_) => Some(String::new()),
                _ => return Err(mlua::Error::runtime("Usage: UnitCreatureType(\"unit\")")),
            };
            let word = with_unit(lua, &token, None, |u| u.creature_type_name.clone())?;
            match word {
                Some(w) => Ok(Value::String(lua.create_string(&w)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    // UnitClassification(unit): the rank's word, and "normal" for a token that resolves to no unit,
    // never nil.
    g.set(
        "UnitClassification",
        lua.create_function(|lua, token: Option<String>| {
            let rank = with_unit(lua, &token, 0u32, |u| u.rank)?;
            Ok(classification_word(rank).to_string())
        })?,
    )?;

    // UnitPowerType(unit [, index]) (`0x60f100`): a unit whose vehicle shows a `PowerDisplay.dbc`
    // row over its live power answers the row's type, tag and colour for slot `index`; else slot 1
    // answers the power index and its token (`0x7fe4b0`), and anything else 0 and "" (`0x60f32a`),
    // never nil: `UnitFrame.lua:162` indexes `_G` with the token.
    g.set(
        "UnitPowerType",
        lua.create_function(|lua, (token, index): (Value, Value)| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitPowerType("unit"[, index])"#,
            )?);
            // 0-based; a non-number is slot 1. `is-number`, then `lua_tointeger` (`0x60f149`:
            // half to even, 0x80000000 past the i32 range) and 1 off, tested unsigned.
            let slot = crate::script::binding_abi::number_of(lua, index)?.map_or(0, |n| {
                crate::script::binding_abi::tointeger(n).wrapping_sub(1) as u32
            });
            let unit = with_unit(lua, &token, None, |u| Some((u.guid, u.power_type)))?;
            // The unit's vehicle record and its display rows, read at the call (`0x60f1b8`).
            let display = unit.and_then(|(guid, power_type)| {
                crate::script::vehicle::read_in(lua, |v| {
                    let ids = v.unit(guid)?.power_displays;
                    let row = v.power_display(*ids.get(slot as usize)?)?;
                    (row.actual_type == u32::from(power_type)).then_some(row)
                })
            });
            if let Some(row) = display {
                // `0x60f224`: each byte times the float 1/255, widened to a double.
                let channel = |b: u8| Value::Number(f64::from(b) * f64::from(1.0_f32 / 255.0));
                return Ok(MultiValue::from_vec(vec![
                    Value::Integer(i64::from(row.actual_type)),
                    Value::String(lua.create_string(&row.tag)?),
                    channel(row.rgb[0]),
                    channel(row.rgb[1]),
                    channel(row.rgb[2]),
                ]));
            }
            let (ty, name) = match unit {
                Some((_, ty)) if slot == 0 => (i64::from(ty), power_token(ty)),
                _ => (0, ""),
            };
            Ok(MultiValue::from_vec(vec![
                Value::Integer(ty),
                Value::String(lua.create_string(name)?),
            ]))
        })?,
    )?;

    // UnitPower(unit [, type]) (`0x60ed40`) and UnitPowerMax (`0x60ef40`); `UnitMana` and
    // `UnitManaMax` are the same two functions in 12340.
    for (names, usage, max) in [
        (
            ["UnitPower", "UnitMana"],
            r#"Usage: UnitPower("unit"[, type])"#,
            false,
        ),
        (
            ["UnitPowerMax", "UnitManaMax"],
            r#"Usage: UnitPowerMax("unit"[, type])"#,
            true,
        ),
    ] {
        let f = lua.create_function(move |lua, (token, ty): (Value, Value)| {
            unit_power(lua, token, ty, usage, max)
        })?;
        for name in names {
            g.set(name, f.clone())?;
        }
    }

    // UnitThreatSituation(unit [, mob]) (`0x613a60`): each token through the resolver, an unknown
    // one raising the usage line, nobody answering nothing; then the status on the held mob's list
    // (`0x7374c0`), or without a mob the highest over every list (`0x52a1a0`), as `status - 1` when
    // nonzero and nothing otherwise.
    g.set(
        "UnitThreatSituation",
        lua.create_function(|lua, (unit, mob): (Value, Value)| {
            const USAGE: &str = r#"Usage: UnitThreatSituation("unit" [, "mob"])"#;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let resolve = |v: &Value| -> mlua::Result<Option<u64>> {
                crate::script::binding_abi::optional_string(lua, v)
                    .and_then(|t| model.resolve_token(&t).ok())
                    .ok_or_else(|| mlua::Error::runtime(USAGE))
            };
            let Some(guid) = resolve(&unit)? else {
                return Ok(mlua::MultiValue::new());
            };
            // The mob goes through the resolver only when `lua_isstring` passes (`0x613aae`).
            let mob = if matches!(mob, Value::String(_) | Value::Number(_) | Value::Integer(_)) {
                Some(resolve(&mob)?)
            } else {
                None
            };
            drop(model);
            // The lists read live at the call: the held mob's (`0x7374c0`), else every list
            // naming the unit (`0x52a1a0`).
            let status = match mob {
                Some(mob) => mob
                    .and_then(|m| crate::script::read_live(|l| l.threat_list(m)).flatten())
                    .map_or(0, |list| list.calculate(guid).1.status),
                None => crate::script::read_live(|l| l.threat_situation(guid)).unwrap_or(0),
            };
            Ok(match status {
                0 => mlua::MultiValue::new(),
                s => mlua::MultiValue::from_vec(vec![Value::Number(f64::from(s - 1))]),
            })
        })?,
    )?;

    // UnitDetailedThreatSituation(unit, mob) (`0x613b40`): both tokens through the resolver, the
    // mob too, so a missing or unknown one raises the usage line; nothing for a mob not held or a
    // status of 0; else 1 or nil for the mob's highest, `status - 1`, the percent to pull, the raw
    // percent and the threat (`0x7374c0`).
    g.set(
        "UnitDetailedThreatSituation",
        lua.create_function(|lua, (unit, mob): (Value, Value)| {
            const USAGE: &str = r#"Usage: UnitDetailedThreatSituation("unit" [, "mob"])"#;
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let mut guids = [0u64; 2];
            for (slot, v) in guids.iter_mut().zip([&unit, &mob]) {
                *slot = crate::script::binding_abi::optional_string(lua, v)
                    .and_then(|t| model.resolve_token(&t).ok())
                    .ok_or_else(|| mlua::Error::runtime(USAGE))?
                    .unwrap_or(0);
            }
            let [guid, mob] = guids;
            drop(model);
            // The held mob's list read live at the call (`0x613bcc` -> `0x7374c0`).
            let Some(list) = crate::script::read_live(|l| l.threat_list(mob)).flatten() else {
                return Ok(mlua::MultiValue::new());
            };
            let r = list.calculate(guid).1;
            if r.status == 0 {
                return Ok(mlua::MultiValue::new());
            }
            let tanking = if list.highest == guid {
                Value::Number(1.0)
            } else {
                Value::Nil
            };
            Ok(mlua::MultiValue::from_vec(vec![
                tanking,
                Value::Number(f64::from(r.status - 1)),
                Value::Number(f64::from(r.percent)),
                Value::Number(f64::from(r.raw_percent)),
                Value::Number(f64::from(r.threat)),
            ]))
        })?,
    )?;

    // GetThreatStatusColor(status) (`0x511fe0`): `tonumber(status) + 1.0` as a double, then the
    // inline cast under the chop control word (`0x51200b`: truncation, the qword's low dword),
    // indexes the colour table `0xad2d70`, entry 1 for anything outside `0..5` unsigned
    // (`0x61a4f6`); each channel byte times the single-precision `0.00392156` at `0x9ead78`, not
    // quite `1/255`. NaN, an infinity and anything past ±2^63 store the integer-indefinite
    // pattern, whose low dword is 0: entry 0; 2^32 + 1 is entry 2.
    g.set(
        "GetThreatStatusColor",
        lua.create_function(|lua, status: Option<Value>| {
            const COLORS: [u32; 5] = crate::script::threat::THREAT_STATUS_COLORS;
            const SCALE: f32 = 0.003_921_56;
            let status = crate::script::binding_abi::coerced_number(lua, status) + 1.0;
            let index = crate::script::binding_abi::chop(status) as u32;
            let rgb = COLORS.get(index as usize).copied().unwrap_or(COLORS[1]);
            let channel = |shift: u32| f64::from((rgb >> shift) & 0xff) * f64::from(SCALE);
            Ok((channel(16), channel(8), channel(0)))
        })?,
    )?;

    // UnitXP/UnitXPMax(unit): `PLAYER_XP` is a private field, so only `"player"` has a value and
    // any other token answers 0.
    let is_player = |token: &Option<String>| token.as_deref() == Some("player");
    g.set(
        "UnitXP",
        lua.create_function(move |lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitXP("unit")"#,
            )?);
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(if is_player(&token) {
                i64::from(player_xp(&model).0)
            } else {
                0
            })
        })?,
    )?;
    g.set(
        "UnitXPMax",
        lua.create_function(move |lua, token: Value| {
            let token = Some(crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: UnitXPMax("unit")"#,
            )?);
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(if is_player(&token) {
                i64::from(player_xp(&model).1)
            } else {
                0
            })
        })?,
    )?;

    // UnitIsPossessed(unit) (`0x60d860`): a held unit whose `UNIT_FIELD_FLAGS` carries
    // `UNIT_FLAG_POSSESSED` (`0x01000000`, byte 3 bit 0 at `0x60d8ad`).
    g.set(
        "UnitIsPossessed",
        lua.create_function(|lua, token: Option<String>| {
            unit_predicate(lua, &token, |u| u.has_object && u.flags & 0x0100_0000 != 0)
        })?,
    )?;

    // UnitIsCharmed(unit): `UNIT_FIELD_CHARMEDBY` is nonzero, not a flags bit, so the charmed unit
    // answers 1 and its charmer nil.
    g.set(
        "UnitIsCharmed",
        lua.create_function(|lua, token: Option<String>| {
            unit_predicate(lua, &token, |u| u.charmed)
        })?,
    )?;

    g.set(
        "GetMoney",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(crate::script::live::money(&model) as i64)
        })?,
    )?;

    // GetComboPoints("unit"[, "target"]) (`0x611670`): the unit names whose bank to read, ours or
    // the pet info's pet's (`0x611733`); any other answers 0. The bank counts only while its unit
    // is the target argument, the current target when that names nobody (`0x513920`, `0x5d3520`),
    // both banks read at the call. Ours also needs a rogue or druid when our object is held
    // (`0x611705`-`0x611718`), so a warrior's dodge point never shows.
    g.set(
        "GetComboPoints",
        lua.create_function(|lua, (unit, target): (Value, Value)| {
            let unit = crate::script::binding_abi::string_arg(
                lua,
                unit,
                r#"Usage: GetComboPoints("unit"[, "target"]"#,
            )?;
            let target = crate::script::binding_abi::optional_string(lua, &target);
            let (unit, target, player) = {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                let guid_of = |token: &str| model.token_guid(token).unwrap_or(0);
                let target = match target.as_deref().map(guid_of).unwrap_or(0) {
                    0 => guid_of("target"),
                    g => g,
                };
                (guid_of(&unit), target, guid_of("player"))
            };
            let banks = crate::script::read_live(|l| l.combo_banks())
                .flatten()
                .unwrap_or_default();
            let bank = |b: crate::script::ComboBank| if b.target == target { b.points } else { 0 };
            let points = if unit == player {
                let held = crate::script::read_live(|l| l.active_player_held()).unwrap_or(false);
                let class =
                    crate::script::ReqFields::class_id(&crate::script::item_stats::player_req());
                if !held || class == CLASS_ROGUE || class == CLASS_DRUID {
                    bank(banks.player)
                } else {
                    0
                }
            } else if unit == banks.pet_guid {
                bank(banks.pet)
            } else {
                0
            };
            Ok(i64::from(points))
        })?,
    )?;

    // GetRestState() (`0x51b8b0`) → the Exhaustion.dbc row's ID, name and factor, the records at
    // `[0xad3838]` indexed directly by `PLAYER_BYTES_2` byte 3; nil, nil, nil when there is no row.
    g.set(
        "GetRestState",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let (state, _) = player_rest(&model);
            Ok(match model.exhaustion.get(&state) {
                Some((name, factor)) => (
                    Value::Number(f64::from(state)),
                    Value::String(lua.create_string(name)?),
                    Value::Number(*factor),
                ),
                None => (Value::Nil, Value::Nil, Value::Nil),
            })
        })?,
    )?;
    // GetXPExhaustion() (`0x51b960`): the rested pool times the factor of Exhaustion.dbc row 1
    // whatever the state (2.0 shipped). Nil unless the rest byte is 1 (`0x51b9c7`), whatever the
    // pool holds, so a rested byte with an empty pool answers 0.
    g.set(
        "GetXPExhaustion",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let (state, pool) = player_rest(&model);
            Ok(if state != 1 {
                Value::Nil
            } else {
                let factor = model.exhaustion.get(&1).map_or(2.0, |(_, f)| *f);
                Value::Number(f64::from(pool) * factor)
            })
        })?,
    )?;
    // IsResting() (`0x60dd40`): `PLAYER_FLAGS` bit 0x20, in a rest area.
    g.set(
        "IsResting",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(flag(player_flag(0x20, &model)))
        })?,
    )?;
    // IsXPUserDisabled() (`0x614140`): `PLAYER_FLAGS` bit 25 as a boolean; nothing without a player.
    g.set(
        "IsXPUserDisabled",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            // No player object, no return (`0x614163`); else bit 25 of its `PLAYER_FLAGS`.
            let Some(flags) = player_flags(&model) else {
                return Ok(MultiValue::new());
            };
            Ok(MultiValue::from_vec(vec![Value::Boolean(
                flags & 0x0200_0000 != 0,
            )]))
        })?,
    )?;
    // GetTaxiBenchmarkMode() (`0x51d100`): 1 for the active player's `PLAYER_FLAGS` bit 0x20000,
    // else nil.
    g.set(
        "GetTaxiBenchmarkMode",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(if player_flag(0x20000, &model) {
                Value::Number(1.0)
            } else {
                Value::Nil
            })
        })?,
    )?;
    // PartialPlayTime()/NoPlayTime(): the play-time limit flags, `PLAYER_FLAGS` bits 0x1000
    // (`0x51cb30`) and 0x2000 (`0x51cba0`).
    g.set(
        "PartialPlayTime",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(flag(player_flag(0x1000, &model)))
        })?,
    )?;
    g.set(
        "NoPlayTime",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(flag(player_flag(0x2000, &model)))
        })?,
    )?;
    // GetBillingTimeRested() (`0x511c40`): always one number, unconverted (`0x511c57`); stock
    // `PlayerFrame.lua` reads it as minutes.
    g.set(
        "GetBillingTimeRested",
        lua.create_function(|_, ()| {
            // The session's value at the call; none before a session admits us.
            let minutes = crate::script::read_live(|l| l.billing_time_rested())
                .flatten()
                .unwrap_or(0);
            Ok(Value::Number(f64::from(minutes)))
        })?,
    )?;
    // GetTimeToWellRested(): always nil; the reference's binding (`0x510b90`) only pushes nil.
    g.set(
        "GetTimeToWellRested",
        lua.create_function(|_, ()| Ok(Value::Nil))?,
    )?;

    // TargetUnit(unit or name [, exact]) (`0x525a30`): a token, or the name of a group
    // member or pet, queues for the app to resolve and select, and one naming no unit is
    // a no-op; anything else is the closest name match (`0x520190`), which `/target <name>`
    // reaches.
    g.set(
        "TargetUnit",
        lua.create_function(|lua, (token, exact): (Option<String>, Option<Value>)| {
            if let Some(token) = token {
                let unknown = crate::script::model_mut_of(lua).token_unknown(&token);
                let call = if unknown {
                    ScriptCall::TargetByName {
                        name: token,
                        exact: bool_or_default(exact.as_ref(), false),
                    }
                } else {
                    ScriptCall::Select(SelectionRequest::Unit(token))
                };
                crate::script::calls::make(lua, call);
            }
            Ok(())
        })?,
    )?;

    // AssistUnit(unit): select the unit's `UNIT_FIELD_TARGET`. The shared tail returns silently on
    // 0 and selects, which leaves the selection alone when nothing resolves; no assist-check gate,
    // any unit, and a swing only with `assistAttack` set (default "0"). The app shows the miss line
    // for a basis it does not hold (`0x525f6a`); a missing argument is the empty name there.
    g.set(
        "AssistUnit",
        lua.create_function(|lua, token: Option<String>| {
            crate::script::calls::make(
                lua,
                ScriptCall::Select(SelectionRequest::Assist(token.unwrap_or_default())),
            );
            Ok(())
        })?,
    )?;

    // TargetLastEnemy(): re-select the last attackable target (which `SetSelection` stamps), a
    // no-op once it has streamed out. The app remembers it.
    g.set(
        "TargetLastFriend",
        lua.create_function(|lua, ()| {
            crate::script::calls::make(lua, ScriptCall::Select(SelectionRequest::LastFriend));
            Ok(())
        })?,
    )?;
    g.set(
        "TargetLastEnemy",
        lua.create_function(|lua, ()| {
            crate::script::calls::make(lua, ScriptCall::Select(SelectionRequest::LastEnemy));
            Ok(())
        })?,
    )?;

    // TargetByName(name [, exactMatch]) (shared with `/target`): a case-insensitive whole-name
    // match wins, else without `exactMatch` the longest common prefix, so "Rag" selects Ragnaros.
    // Any unit (typemask 8), no dead, reaction, range or self gate. A missing name, or one neither
    // string nor number, raises `Usage:`; a number is taken as its string. Deviation: among
    // whole-name matches ours picks the nearest, because the reference's first-walked pick is
    // order-dependent and reads as a bug. A miss is silent here, where the reference shows `0x127`
    // ERR_UNIT_NOT_FOUND, or `0xb8` ERR_GENERIC_NO_TARGET for an empty name.
    g.set(
        "TargetByName",
        lua.create_function(|lua, (name, exact): (Value, Option<Value>)| {
            let name =
                super::super::binding_abi::string_arg(lua, name, "Usage: TargetByName(\"name\")")?;
            // Argument 2 is read as a boolean with default 0: it never raises, and 0 is absent.
            let exact = match exact {
                None | Some(Value::Nil) | Some(Value::Boolean(false)) => false,
                Some(Value::Integer(n)) => n != 0,
                Some(Value::Number(n)) => n != 0.0,
                Some(_) => true,
            };
            crate::script::calls::make(lua, ScriptCall::TargetByName { name, exact });
            Ok(())
        })?,
    )?;

    // DropItemOnUnit(unit) (`0x51bdd0`): drop the cursor's item on a unit, feeding a pet or opening
    // a trade with a player, inside the call. An argument `lua_isstring` refuses raises the usage
    // text (`0x51bde9`); the host runs every gate.
    g.set(
        "DropItemOnUnit",
        lua.create_function(|lua, token: Value| {
            let token = super::super::binding_abi::string_arg(
                lua,
                token,
                "Usage: DropItemOnUnit(\"unit\")",
            )?;
            crate::script::calls::make(lua, ScriptCall::DropItemOnUnit(token));
            Ok(())
        })?,
    )?;

    // SpellTargetUnit(unit): an argument that is not a string or a number raises `Usage:`; while
    // not targeting the call is a silent no-op, before the token is read; an unknown token then
    // raises `Unknown unit name`. The token queues for the host, which ends targeting with "Out of
    // range." when it names no unit and otherwise runs the target bind.
    g.set(
        "SpellTargetUnit",
        lua.create_function(|lua, token: Value| {
            let token = crate::script::binding_abi::string_arg(
                lua,
                token,
                r#"Usage: SpellTargetUnit("unit")"#,
            )?;
            if !crate::script::spellbook::targeting().active {
                return Ok(());
            }
            crate::script::calls::make(lua, ScriptCall::SpellTargetUnit(token));
            Ok(())
        })?,
    )?;

    // ClearTarget(): 1 when it cleared a target, nil when there was none, which `ToggleGameMenu`'s
    // Escape chain needs to fall through to the menu. The deselect is queued either way: it reads
    // the selection as the calls before it leave it, so `TargetUnit("player") ClearTarget()` ends
    // with nothing selected.
    g.set(
        "ClearTarget",
        lua.create_function(|lua, ()| {
            let had = crate::script::model_mut_of(lua)
                .unit("target")
                .is_some_and(|u| u.exists);
            crate::script::calls::make(lua, ScriptCall::ClearTarget);
            Ok(flag(had))
        })?,
    )?;

    Ok(())
}

/// The power-type string (`0x7fe4b0`): the power type's token, "" past the seven.
fn power_token(ty: u8) -> &'static str {
    const TOKENS: [&str; 7] = [
        "MANA",
        "RAGE",
        "FOCUS",
        "ENERGY",
        "HAPPINESS",
        "RUNES",
        "RUNIC_POWER",
    ];
    TOKENS.get(usize::from(ty)).copied().unwrap_or("")
}

/// `UnitClass`'s two returns, the display name and the uppercase token. The `"player"` arm reads
/// the record's class byte.
fn class_pair(lua: &Lua, token: &Option<String>) -> mlua::Result<(Value, Value)> {
    let pair = match player_record_arm(lua, token, |r| r.class.clone()) {
        Some(pair) => pair,
        None => with_unit(lua, token, None, |u| {
            u.class.clone().zip(u.class_file.clone())
        })?,
    };
    match pair {
        Some((loc, file)) => Ok((
            Value::String(lua.create_string(&loc)?),
            Value::String(lua.create_string(&file)?),
        )),
        None => Ok((Value::Nil, Value::Nil)),
    }
}

/// Which death verb asks.
#[derive(Clone, Copy)]
enum DeathAsk {
    Dead,
    Ghost,
    DeadOrGhost,
}

/// The death verbs' answer for `token`. A held unit reads live: health at or below zero
/// (`0x60f4fe`), the dead-looking dynamic flag `0x20` on anyone outside our group and its pets
/// (`0x60f504`-`0x60f52e`, `0x512a30`), and for a player the ghost bit (`0x60f612`; the
/// dead-or-ghost test `0x6dac10`). A unit held by no object answers its party record (`0x513c30`):
/// dead `& 4`, ghost `& 8`, either `& 0xc` (`0x60f769`). With no view lent, the pushed snapshot.
fn unit_reads_dead(lua: &Lua, token: &str, ask: DeathAsk) -> bool {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    let guid = model.token_guid(token);
    let live = crate::script::read_live(|live| {
        let guid = guid?;
        let health = live.unit_health(guid)?;
        let ghost = live.player_flags(guid).is_some_and(|f| f & 0x10 != 0);
        let flagged = live.unit_dynamic_flags(guid).is_some_and(|f| f & 0x20 != 0);
        Some((health, ghost, flagged))
    });
    if let Some(Some((health, ghost, flagged))) = live {
        // The group test only where the flag asks it.
        let looks_dead = || flagged && !guid.is_some_and(|g| model.tokens().is_member_or_pet(g));
        return match ask {
            DeathAsk::Dead => health == 0 || looks_dead(),
            DeathAsk::Ghost => ghost,
            DeathAsk::DeadOrGhost => health == 0 || ghost || looks_dead(),
        };
    }
    // No held object: the group record's flags at the call (`0x513c30`), dead `& 4`, ghost `& 8`.
    let mask = match ask {
        DeathAsk::Dead => 0x4,
        DeathAsk::Ghost => 0x8,
        DeathAsk::DeadOrGhost => 0xc,
    };
    if live.is_some() {
        return guid
            .and_then(|g| crate::script::read_live(|l| l.group_record_status(g)).flatten())
            .is_some_and(|status| status & mask != 0);
    }
    // With no view lent, a fixture's snapshot.
    model.unit(token).is_some_and(|u| match ask {
        DeathAsk::Dead => u.dead,
        DeathAsk::Ghost => u.ghost,
        DeathAsk::DeadOrGhost => u.dead || u.ghost,
    })
}
