//! The Lua side of instances: `IsInInstance`, `GetInstanceInfo`, the reset and lock-warning verbs, the difficulty setters and `IsThreatWarningEnabled`, which keys on the map's instance type. The readers answer off the live view at the call, as 12340's read the game UI's globals; the lockout lines arrive as `CHAT_MSG_SYSTEM`.

use mlua::{Lua, MultiValue, Value};

use super::binding_abi::{chop, ftol_arg, number_value};
use super::live::read_live;

/// The instance lock clock as `GetInstanceLockInfo` (`0x513b90`) reads it: all zero once the
/// deadline has passed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InstanceLock {
    /// The deadline has not passed: what the encounter verb tests.
    pub running: bool,
    /// The time left in whole seconds, the reference's unsigned millisecond quotient.
    pub secs: u32,
    /// `DungeonEncounter.dbc` `Bit`s done.
    pub completed_mask: u32,
    pub extending: bool,
}

/// A `Map.dbc` record as the instance verbs read it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapRecordView {
    /// `InstanceType` (`[rec+0x8]`).
    pub instance_type: u32,
    /// `MapName_lang` (`[rec+0x14]`).
    pub name: String,
    /// `Flags & 0x100`, a dynamic-difficulty map.
    pub dynamic_difficulty: bool,
}

/// The instance type words at `0xac8074`, five entries; both readers take entry 0 from 5 up (`0x5156f3`, `0x51a90e`).
const INSTANCE_TYPE_WORDS: [&str; 5] = ["none", "party", "raid", "pvp", "arena"];

/// `IsInInstance()`'s and `GetInstanceInfo()`'s type word for a `Map.dbc` `InstanceType`.
pub fn instance_type_name(instance_type: u32) -> &'static str {
    INSTANCE_TYPE_WORDS
        .get(instance_type as usize)
        .copied()
        .unwrap_or(INSTANCE_TYPE_WORDS[0])
}

/// The current map's `InstanceType` at the call (`[0xbd088c]`'s record), `None` for no row.
pub(crate) fn current_instance_type() -> Option<u32> {
    read_live(|l| l.current_map_record().map(|r| r.instance_type)).flatten()
}

/// The two events `0x519df0` fires with no argument, in its order (`0x519e63`, `0x519e6f`).
pub const THREAT_WARNING_EVENTS: [&str; 2] =
    ["UNIT_THREAT_SITUATION_UPDATE", "UNIT_THREAT_LIST_UPDATE"];

/// `threatWarning`'s callback (`0x51d990` -> `0x519df0`): the flag off the new value, then the two
/// events, inside the call and ahead of the store.
pub(super) fn threat_warning_changed(lua: &Lua, value: &str) {
    let held = super::model_mut_of(lua)
        .threat_warning_mode
        .replace(atoi(value));
    for event in THREAT_WARNING_EVENTS {
        super::tick::fire_event_into(lua, event, Vec::new());
    }
    super::model_mut_of(lua).threat_warning_mode = held;
}

/// The flag `0x519df0` recomputes off the `threatWarning` CVar, the map and the group, read on
/// demand: mode 0 never, 1 a dungeon or raid map (`InstanceType` 1 or 2, `0x519e4b`), 2 in a party
/// or raid (`0x519e08`), any other value always; the CVar is read as `atoi` reads it.
pub(crate) fn threat_warning_enabled(model: &super::Model) -> bool {
    let mode = model.threat_warning_mode.unwrap_or_else(|| {
        model
            .cvars
            .get("threatwarning")
            .map_or(3, |c| atoi(&c.value))
    });
    match mode {
        0 => false,
        1 => matches!(current_instance_type(), Some(1 | 2)),
        2 => {
            let counts = model.tokens().counts();
            counts.party != 0 || counts.raid != 0
        }
        _ => true,
    }
}

/// C's `atoi`, which `CVar` keeps as its integer: leading blanks, an optional sign, then digits up
/// to the first other byte; nothing parsed is 0.
pub(super) fn atoi(s: &str) -> i64 {
    let s = s.trim_start();
    let (neg, rest) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let n = rest
        .bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i64, |n, d| {
            n.saturating_mul(10).saturating_add(i64::from(d - b'0'))
        });
    if neg {
        -n
    } else {
        n
    }
}

/// The model, read-only.
fn model_of(lua: &Lua) -> mlua::AppDataRef<'_, super::ModelCell> {
    lua.app_data_ref::<super::ModelCell>()
        .expect("model app_data")
}

/// Whether the active player may switch dynamic raid difficulty (`0x52cbc0`): on a raid map
/// (`InstanceType == 2`) with `Map.dbc` `Flags & 0x100` (`dynamic_difficulty`), in a raid
/// (`raid_count > 0`) and the raid leader.
pub(super) fn can_change_player_difficulty(lua: &Lua) -> bool {
    let Some(map) = read_live(|l| l.current_map_record()).flatten() else {
        return false;
    };
    if map.instance_type != 2 || !map.dynamic_difficulty {
        return false;
    }
    let model = model_of(lua);
    let party = model.group_cells();
    party.raid_count != 0 && party.leader_guid != 0 && party.leader_guid == party.own_guid
}

/// Register the instance globals and `IsThreatWarningEnabled`.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // `IsInInstance()` (`0x5156a0`): 1 if the current map's `InstanceType` is nonzero, else nil, then its type word; no row is nil and "none" (`0x51572b`).
    g.set(
        "IsInInstance",
        lua.create_function(|lua, ()| {
            let ty = current_instance_type();
            let inside = match ty {
                Some(t) if t != 0 => Value::Number(1.0),
                _ => Value::Nil,
            };
            Ok(MultiValue::from_vec(vec![
                inside,
                Value::String(lua.create_string(instance_type_name(ty.unwrap_or(0)))?),
            ]))
        })?,
    )?;

    // `CanShowResetInstances()` (`0x51a880`): 1 or nil off the predicate at the call (`0x5194e0`), the gate on the SELF menu's reset row.
    g.set(
        "CanShowResetInstances",
        lua.create_function(|_, ()| {
            Ok(super::binding_abi::flag(
                read_live(|l| l.can_show_reset_instances()).unwrap_or(false),
            ))
        })?,
    )?;

    // `IsThreatWarningEnabled()` (`0x517d30`): 1 or nil off [`threat_warning_enabled`].
    g.set(
        "IsThreatWarningEnabled",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(super::binding_abi::flag(threat_warning_enabled(&model)))
        })?,
    )?;

    // `GetInstanceInfo()` (`0x51a8c0`): the current map's name, type word, `SMSG_INSTANCE_DIFFICULTY`'s difficulty + 1, its `MapDifficulty` row's name and size ("" and 0 with no row), the dynamic difficulty, and whether the map's difficulty is dynamic; no map row answers nil, "none", 0, "", 0, 0, nil (`0x51aa26`).
    g.set(
        "GetInstanceInfo",
        lua.create_function(|lua, ()| {
            let Some(map) = read_live(|l| l.current_map_record()).flatten() else {
                return Ok(MultiValue::from_vec(vec![
                    Value::Nil,
                    Value::String(lua.create_string(INSTANCE_TYPE_WORDS[0])?),
                    Value::Number(0.0),
                    Value::String(lua.create_string("")?),
                    Value::Number(0.0),
                    Value::Number(0.0),
                    Value::Nil,
                ]));
            };
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let (map_id, difficulty, dynamic_difficulty) = super::lfg::with(&model, |l| l.world);
            let row = super::lfg::with(&model, |l| {
                l.catalog.map_difficulty(map_id, difficulty as i32).cloned()
            });
            let (size_name, size) = match row {
                Some(row) => (
                    crate::strings::global(lua, &row.difficulty_string)
                        .unwrap_or_else(|| row.difficulty_string.clone()),
                    row.max_players,
                ),
                None => (String::new(), 0),
            };
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&map.name)?),
                Value::String(lua.create_string(instance_type_name(map.instance_type))?),
                Value::Number(f64::from(difficulty) + 1.0),
                Value::String(lua.create_string(&size_name)?),
                Value::Number(f64::from(size)),
                Value::Number(f64::from(dynamic_difficulty)),
                Value::Boolean(map.dynamic_difficulty),
            ]))
        })?,
    )?;

    // `ResetInstances()` (`0x515630`): `CMSG_RESET_INSTANCES` inside the call, the `CONFIRM_RESET_INSTANCES` dialog's Yes.
    g.set(
        "ResetInstances",
        lua.create_function(|_, ()| {
            super::live::write_live(|l| l.reset_instances_send());
            Ok(())
        })?,
    )?;

    // `GetInstanceDifficulty()` (`0x515750`): `SMSG_INSTANCE_DIFFICULTY`'s difficulty + 1.
    g.set(
        "GetInstanceDifficulty",
        lua.create_function(|lua, ()| {
            let model = model_of(lua);
            Ok(f64::from(super::lfg::with(&model, |l| l.world.1)) + 1.0)
        })?,
    )?;

    // `CanMapChangeDifficulty([mapId])` (`0x517d70`): 1 when the map, else the game UI's current one (`[0xbd088c]`), has `Map.dbc` flag `0x100`, else nil.
    g.set(
        "CanMapChangeDifficulty",
        lua.create_function(|lua, map: Value| {
            let record = match lua.coerce_number(map)? {
                Some(n) => read_live(|l| l.map_record(super::binding_abi::ftol(n))),
                None => read_live(|l| l.current_map_record()),
            }
            .flatten();
            Ok(super::binding_abi::flag(
                record.is_some_and(|r| r.dynamic_difficulty),
            ))
        })?,
    )?;

    // `GetInstanceLockTimeRemaining()` (`0x516340`): whole seconds left on the clock read at the call, extending, and the current map's encounter total and completed count at the instance difficulty (`0x553830`).
    g.set(
        "GetInstanceLockTimeRemaining",
        lua.create_function(|lua, ()| {
            let lock = read_live(|l| l.instance_lock()).unwrap_or_default();
            let model = model_of(lua);
            let (total, done) = super::lfg::with(&model, |l| {
                let (map, difficulty, _) = l.world;
                l.catalog
                    .encounter_counts(map, difficulty as i32, lock.completed_mask)
            });
            Ok(MultiValue::from_vec(vec![
                Value::Number(f64::from(lock.secs)),
                Value::Boolean(lock.extending),
                Value::Number(f64::from(total)),
                Value::Number(f64::from(done)),
            ]))
        })?,
    )?;

    // `GetInstanceLockTimeRemainingEncounter(index)` (`0x516410`): the current map's index-th
    // encounter at the instance difficulty while the clock runs, else the first of map 0's
    // difficulty 0, which no row holds.
    g.set(
        "GetInstanceLockTimeRemainingEncounter",
        lua.create_function(|lua, index: Value| {
            let index = match lua.coerce_number(index)? {
                Some(n) => n,
                None => {
                    return Err(mlua::Error::RuntimeError(
                        "Usage: GetInstanceLockTimeRemainingEncounter(encounterIndex)".into(),
                    ))
                }
            };
            // The clock read at the call (`0x51645d` -> `0x513b90`).
            let lock = read_live(|l| l.instance_lock()).unwrap_or_default();
            let model = model_of(lua);
            super::lfg::with(&model, |l| {
                let (map, difficulty, _) = l.world;
                if lock.running {
                    super::lfg::encounter_info(
                        lua,
                        l,
                        map,
                        difficulty as i32,
                        // `_ftol2` (`0x516447`), then the integer `- 1` (`0x51645a`).
                        i64::from(super::binding_abi::ftol(index).wrapping_sub(1)),
                        lock.completed_mask,
                    )
                } else {
                    super::lfg::encounter_info(lua, l, 0, 0, 0, 0)
                }
            })
        })?,
    )?;

    // `RespondInstanceLock(accept)` (`0x613ed0`): the reference's boolean coercion, then `CMSG_INSTANCE_LOCK_RESPONSE` inside the call.
    g.set(
        "RespondInstanceLock",
        lua.create_function(|_, args: MultiValue| {
            let accept = super::binding_abi::bool_or_default(args.front(), false);
            super::live::write_live(|l| l.instance_lock_response_send(accept));
            Ok(())
        })?,
    )?;

    // `SetDungeonDifficulty(n)` (`0x526050`) and `SetRaidDifficulty(n)` (`0x5261a0`): 1-based,
    // past the range (1-2 dungeon, 1-4 raid) nothing; in a group, only its leader, else
    // `ERR_NOT_LEADER`. The app applies the choice and sends it.
    for (binding, usage, max, raid) in [
        (
            "SetDungeonDifficulty",
            "Usage: SetDungeonDifficulty(difficulty)",
            1u32,
            false,
        ),
        (
            "SetRaidDifficulty",
            "Usage: SetRaidDifficulty(difficulty)",
            3,
            true,
        ),
    ] {
        g.set(
            binding,
            lua.create_function(move |lua, n: Value| {
                // `(uint)(n - 1.0)`: the double less one, cast inline (`0x526086`, `0x5261d6`),
                // so a 0 wraps past the range and 0.5 is the first.
                let difficulty = chop(number_value(lua, n, usage)? - 1.0) as u32;
                if difficulty > max {
                    return Ok(());
                }
                let model = crate::script::model_mut_of(lua);
                let party = model.group_cells();
                let grouped = party.party_count != 0 || party.raid_count != 0;
                if grouped && party.leader_guid != party.own_guid {
                    drop(model);
                    crate::script::ui_errors::show_now(lua, "ERR_NOT_LEADER");
                    return Ok(());
                }
                drop(model);
                super::calls::make(
                    lua,
                    super::ScriptCall::Party(if raid {
                        super::PartyRequest::SetRaidDifficulty(difficulty)
                    } else {
                        super::PartyRequest::SetDungeonDifficulty(difficulty)
                    }),
                );
                Ok(())
            })?,
        )?;
    }

    // `ChangePlayerDifficulty(difficulty)` (`0x52e420`): requires numeric arg 1 (note the
    // reference's own usage string at `0xa08074`), checks `0x52cbc0`, and for `0` or `1` runs
    // `0x52d8d0` (`CMSG_CHANGEPLAYER_DIFFICULTY`, or cooldown error).
    g.set(
        "ChangePlayerDifficulty",
        lua.create_function(|lua, arg: Value| {
            let n = ftol_arg(lua, arg, r#"Usage: SetPlayerDifficulty("difficulty")"#)?;
            if can_change_player_difficulty(lua) {
                let diff = n as u32;
                if diff <= 1 {
                    super::calls::make(lua, super::ScriptCall::ChangePlayerDifficulty(diff));
                }
            }
            Ok(())
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::live::{map_of_type, TestView};
    use super::super::{UiScript, UnitGuids};
    use super::MapRecordView;

    /// `0x519df0`'s four modes, off the `threatWarning` CVar, the map type and the group.
    #[test]
    fn the_threat_warning_follows_its_mode() {
        let mut s = UiScript::new().unwrap();
        s.register_cvars([("threatWarning", "3")]);
        let on = |s: &mut UiScript| {
            s.eval::<bool>("return IsThreatWarningEnabled() == 1")
                .unwrap()
        };
        assert!(on(&mut s), "3, the default, is always");

        s.set_cvar_host("threatWarning", "0");
        assert!(!on(&mut s), "0 is never");

        s.set_cvar_host("threatWarning", "1");
        let on_map = |s: &mut UiScript, ty: u32| {
            let mut view = TestView::default();
            view.instance.current_map = Some(map_of_type(ty));
            s.with_live(&mut view, |s| on(s))
        };
        assert!(!on_map(&mut s, 0), "1 outside a dungeon");
        assert!(on_map(&mut s, 1), "1 in a dungeon");
        assert!(
            !on_map(&mut s, 3),
            "a battleground is neither dungeon nor raid"
        );

        s.set_cvar_host("threatWarning", "2");
        assert!(!on(&mut s), "2 alone");
        s.set_unit_guids(&UnitGuids {
            player: 1,
            party: [2, 0, 0, 0],
            ..Default::default()
        });
        assert!(on(&mut s), "2 in a party");

        s.set_cvar_host("threatWarning", "7");
        assert!(on(&mut s), "any other value is always");
    }

    /// `0x51d990` -> `0x519df0`: every set fires both events with no argument inside the call, and
    /// a listener reads the new flag while the CVar still holds the old value.
    #[test]
    fn a_threat_warning_set_signals_both_events_in_the_call() {
        let mut s = UiScript::new().unwrap();
        s.register_cvars([("threatWarning", "3")]);
        s.run(
            "SEEN = {} local f = CreateFrame('Frame') \
             f:RegisterEvent('UNIT_THREAT_LIST_UPDATE') \
             f:RegisterEvent('UNIT_THREAT_SITUATION_UPDATE') \
             f:SetScript('OnEvent', function(_, e, ...) table.insert(SEEN, e .. ' ' .. \
             select('#', ...) .. ' ' .. tostring(IsThreatWarningEnabled()) .. ' ' .. \
             GetCVar('threatWarning')) end)",
        )
        .unwrap();
        let seen = |s: &mut UiScript, set: &str| {
            s.run(&format!("SEEN = {{}} {set}")).unwrap();
            s.eval::<Vec<String>>("return SEEN").unwrap()
        };
        let pair = |flag: &str, value: &str| {
            super::THREAT_WARNING_EVENTS.map(|e| format!("{e} 0 {flag} {value}"))
        };
        assert_eq!(
            seen(&mut s, "SetCVar('threatWarning', '0')"),
            pair("nil", "3")
        );
        assert_eq!(
            seen(&mut s, "SetCVar('threatWarning', '0')"),
            pair("nil", "0"),
            "the value held already"
        );
        assert_eq!(
            seen(&mut s, "ConsoleExec('threatWarning 3')"),
            pair("1", "0")
        );
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    /// `0x51a8c0`'s seven returns off the current map at the call; no row answers nil, "none", 0, "", 0, 0, nil (`0x51aa26`).
    #[test]
    fn get_instance_info_reads_the_current_map() {
        let mut s = UiScript::new().unwrap();
        let info = |s: &mut UiScript, map: Option<MapRecordView>| {
            let mut view = TestView::default();
            view.instance.current_map = map;
            s.with_live(&mut view, |s| {
                s.eval::<String>(
                    "local n, t, d, dn, m, dd, dyn = GetInstanceInfo() \
                     return table.concat({tostring(n), t, d, '[' .. dn .. ']', m, dd, tostring(dyn)}, ',')",
                )
                .unwrap()
            })
        };
        assert_eq!(info(&mut s, None), "nil,none,0,[],0,0,nil");
        let map = |ty, name: &str, dynamic| MapRecordView {
            instance_type: ty,
            name: name.into(),
            dynamic_difficulty: dynamic,
        };
        assert_eq!(
            info(&mut s, Some(map(2, "Icecrown Citadel", true))),
            "Icecrown Citadel,raid,1,[],0,0,true"
        );
        assert_eq!(
            info(&mut s, Some(map(0, "Eastern Kingdoms", false))),
            "Eastern Kingdoms,none,1,[],0,0,false"
        );
        assert_eq!(
            info(&mut s, Some(map(4, "Nagrand Arena", false))),
            "Nagrand Arena,arena,1,[],0,0,false"
        );
    }

    /// `IsInInstance` (`0x5156a0`): 1 and the type word off the five-entry table, an arena's "arena" (`0x5156f3`), "none" from 5 up; no row is nil and "none" (`0x51572b`).
    #[test]
    fn is_in_instance_reads_the_type_word_table() {
        let mut s = UiScript::new().unwrap();
        let ask = |s: &mut UiScript, ty: Option<u32>| {
            let mut view = TestView::default();
            view.instance.current_map = ty.map(map_of_type);
            s.with_live(&mut view, |s| {
                s.eval::<String>("local a, b = IsInInstance() return tostring(a) .. ',' .. b")
                    .unwrap()
            })
        };
        assert_eq!(ask(&mut s, None), "nil,none");
        assert_eq!(ask(&mut s, Some(0)), "nil,none");
        assert_eq!(ask(&mut s, Some(1)), "1,party");
        assert_eq!(ask(&mut s, Some(2)), "1,raid");
        assert_eq!(ask(&mut s, Some(3)), "1,pvp");
        assert_eq!(ask(&mut s, Some(4)), "1,arena");
        assert_eq!(ask(&mut s, Some(5)), "1,none");
    }

    /// The lock verbs (`0x516340`, `0x516410`) over the pushed clock and the current map's
    /// encounters at the instance difficulty.
    #[test]
    fn the_lock_verbs_read_the_clock_and_the_encounters() {
        use crate::script::{EncounterView, InstanceLock, LfgCatalogView};
        let encounter = |bit, name: &str| EncounterView {
            map_id: 631,
            difficulty: 1,
            bit,
            name: name.into(),
            icon: None,
        };
        let mut s = UiScript::new().unwrap();
        s.set_lfg_catalog(LfgCatalogView {
            encounters: vec![
                encounter(0, "Lord Marrowgar"),
                encounter(1, "Lady Deathwhisper"),
                encounter(2, "Gunship Battle"),
            ],
            ..Default::default()
        });
        s.set_lfg_world(631, 1, 0);
        let remaining = |s: &mut UiScript, v: &mut TestView| {
            s.with_live(v, |s| {
                s.eval::<String>(
                    "local t, e, n, d = GetInstanceLockTimeRemaining() \
                     return table.concat({t, tostring(e), n, d}, ',')",
                )
                .unwrap()
            })
        };
        let mut stopped = TestView::default();
        assert_eq!(
            remaining(&mut s, &mut stopped),
            "0,false,3,0",
            "no clock: nothing done"
        );
        assert!(
            s.with_live(&mut stopped, |s| s
                .eval::<bool>("return GetInstanceLockTimeRemainingEncounter(1) == nil")
                .unwrap()),
            "no clock: map 0's first encounter, which none is"
        );
        let mut running = TestView::default();
        running.instance.lock = InstanceLock {
            running: true,
            secs: 59,
            completed_mask: 0b101,
            extending: true,
        };
        assert_eq!(remaining(&mut s, &mut running), "59,true,3,2");
        assert_eq!(
            s.with_live(&mut running, |s| s
                .eval::<String>(
                    "local n, i, done = GetInstanceLockTimeRemainingEncounter(2) \
                     return n .. ',' .. tostring(i) .. ',' .. tostring(done)"
                )
                .unwrap()),
            "Lady Deathwhisper,nil,false"
        );
        // `_ftol2` first, then the integer `- 1` (`0x516447`, `0x51645a`): 0.5 is index -1, no
        // encounter, where taking 1 from the double first would read the first.
        assert_eq!(
            s.with_live(&mut running, |s| s
                .eval::<String>(
                    "return tostring(GetInstanceLockTimeRemainingEncounter(0.5) == nil) ..                      tostring(GetInstanceLockTimeRemainingEncounter(1) == nil)"
                )
                .unwrap()),
            "truefalse"
        );
        assert!(s
            .eval::<String>(
                "return tostring(select(2, pcall(GetInstanceLockTimeRemainingEncounter)))"
            )
            .unwrap()
            .contains("Usage: GetInstanceLockTimeRemainingEncounter(encounterIndex)"));
        assert_eq!(
            s.eval::<f64>("return GetInstanceDifficulty()").unwrap(),
            2.0
        );
    }

    /// `RespondInstanceLock` coerces as the reference's boolean helper does and sends inside the call (`0x613ed0`); `ResetInstances` sends inside its call (`0x515630`).
    #[test]
    fn the_lock_answer_and_the_reset_send_inside_the_call() {
        let mut s = UiScript::new().unwrap();
        let mut view = TestView::default();
        s.with_live(&mut view, |s| {
            s.run(
                "RespondInstanceLock(true) RespondInstanceLock(false) RespondInstanceLock('1') \
                 RespondInstanceLock() ResetInstances() ResetInstances()",
            )
            .unwrap()
        });
        assert_eq!(view.instance.lock_responses, [true, false, true, false]);
        assert_eq!(view.instance.resets_sent, 2);
    }

    /// `SetTaxiBenchmarkMode([on])` sends inside the call, on by default (`0x517b50`).
    #[test]
    fn the_taxi_benchmark_mode_sends_inside_the_call() {
        let mut s = UiScript::new().unwrap();
        let mut view = TestView::default();
        s.with_live(&mut view, |s| {
            s.run(
                "SetTaxiBenchmarkMode() SetTaxiBenchmarkMode(false) SetTaxiBenchmarkMode(1) \
                 SetTaxiBenchmarkMode('0')",
            )
            .unwrap()
        });
        assert_eq!(view.taxi_benchmark_sends, [true, false, true, false]);
    }

    /// `GetTaxiBenchmarkMode()` (`0x51d100`): 1 for `PLAYER_FLAGS` bit 0x20000, nil when clear
    /// or with no player object.
    #[test]
    fn the_taxi_benchmark_getter_reads_the_player_flag_at_the_call() {
        let mut s = UiScript::new().unwrap();
        let ask = |s: &mut UiScript, view: &mut TestView| {
            s.with_live(view, |s| {
                s.eval::<String>(
                    "local v = GetTaxiBenchmarkMode() \
                     return type(v) .. '/' .. tostring(v == 1)",
                )
                .unwrap()
            })
        };
        let mut view = TestView::default();
        assert_eq!(ask(&mut s, &mut view), "nil/false", "no active player");
        view.player = Some(0x10);
        assert_eq!(
            ask(&mut s, &mut view),
            "nil/false",
            "no player object for the active guid"
        );
        view.units.insert(0x10, (0, 0));
        view.player_flags.insert(0x10, 0);
        assert_eq!(ask(&mut s, &mut view), "nil/false", "flag clear");
        view.player_flags.insert(0x10, 0x10000);
        assert_eq!(
            ask(&mut s, &mut view),
            "nil/false",
            "the neighbouring flag bit does not answer"
        );
        view.player_flags.insert(0x10, 0x20000);
        assert_eq!(ask(&mut s, &mut view), "number/true", "flag set");
    }

    /// `CanMapChangeDifficulty([map])` (`0x517d70`): the given map, else the current one.
    #[test]
    fn can_map_change_difficulty_reads_the_flag() {
        let mut s = UiScript::new().unwrap();
        let dynamic = MapRecordView {
            instance_type: 2,
            dynamic_difficulty: true,
            ..Default::default()
        };
        let mut view = TestView::default();
        view.instance.current_map = Some(dynamic.clone());
        view.instance.maps.insert(724, dynamic);
        view.instance.maps.insert(36, map_of_type(1));
        assert_eq!(
            s.with_live(&mut view, |s| s
                .eval::<String>(
                    "return tostring(CanMapChangeDifficulty()) .. ',' .. \
                     tostring(CanMapChangeDifficulty(36)) .. ',' .. \
                     tostring(CanMapChangeDifficulty(724)) .. ',' .. \
                     tostring(CanMapChangeDifficulty(9999))"
                )
                .unwrap()),
            "1,nil,1,nil"
        );
    }

    /// The difficulty setters subtract 1 from the double and only then cast inline (`0x526086`,
    /// `0x5261d6`): 0.5 is the first difficulty, where a cast before the `- 1` would wrap it.
    #[test]
    fn the_difficulty_setters_subtract_before_the_cast() {
        use crate::script::PartyRequest;
        let mut s = UiScript::new().unwrap();
        s.run("SetDungeonDifficulty(0.5) SetRaidDifficulty(4294967298)")
            .unwrap();
        assert_eq!(
            s.take_party_requests(),
            // 4294967297 chopped is 1 in its low dword: the second raid difficulty.
            [
                PartyRequest::SetDungeonDifficulty(0),
                PartyRequest::SetRaidDifficulty(1),
            ]
        );
    }

    /// The difficulty setters (`0x526050`, `0x5261a0`): the range, then the leader gate.
    #[test]
    fn the_difficulty_setters_gate_on_range_and_leader() {
        use crate::script::{PartyMemberInfo, PartyRequest, PartyState};
        let mut s = UiScript::new().unwrap();
        s.run(
            "SetDungeonDifficulty(2) SetDungeonDifficulty(3) SetDungeonDifficulty(0) \
             SetRaidDifficulty(4) SetRaidDifficulty(5)",
        )
        .unwrap();
        assert_eq!(
            s.take_party_requests(),
            [
                PartyRequest::SetDungeonDifficulty(1),
                PartyRequest::SetRaidDifficulty(3),
            ],
            "solo: in range only"
        );
        assert!(s
            .eval::<String>("return tostring(select(2, pcall(SetRaidDifficulty, 'x')))")
            .unwrap()
            .contains("Usage: SetRaidDifficulty(difficulty)"));
        s.set_party(PartyState {
            members: vec![PartyMemberInfo::default()],
            leader_guid: 7,
            own_guid: 1,
            ..Default::default()
        });
        s.run("SetDungeonDifficulty(1)").unwrap();
        assert!(s.take_party_requests().is_empty());
        assert_eq!(s.take_shown(), ["ERR_NOT_LEADER"]);
    }
}
