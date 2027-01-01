//! `GetTotemInfo` (`0x51d330`), `GetTotemTimeLeft` (`0x517c60`), `DestroyTotem` (`0x51d520`), which
//! read and write the totem table (`0xbd0b00`) through the lent view when called.

use mlua::{Lua, MultiValue, Value};

use super::binding_abi::ftol_arg;
use super::ScriptValue;

/// The slots `GetTotemInfo` accepts.
pub const MAX_TOTEM_SLOTS: usize = 4;

/// One live slot of the totem table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TotemView {
    /// The totem unit's name (`+0x10`), `None` until its object streams.
    pub name: Option<String>,
    /// When `SMSG_TOTEM_CREATED` arrived (`+0x18`), on the `GetTime` clock in seconds.
    pub start: f64,
    pub duration_ms: u32,
    /// The summoning spell's icon path.
    pub icon: Option<String>,
}

/// The live slot `slot` (0-based) through the lent view.
fn live_totem(slot: usize) -> Option<TotemView> {
    super::live::read_live(|l| l.totem(slot)).flatten()
}

/// The 0-based slot argument; a non-number raises the usage line, a slot past 1..4 the range one.
fn slot_arg(lua: &Lua, v: Value, usage: &'static str) -> mlua::Result<usize> {
    let slot = ftol_arg(lua, v, usage)?;
    usize::try_from(slot.wrapping_sub(1))
        .ok()
        .filter(|&s| s < MAX_TOTEM_SLOTS)
        .ok_or_else(|| {
            mlua::Error::runtime(format!(
                "Totem slot must be in range of 1 to {MAX_TOTEM_SLOTS}"
            ))
        })
}

/// The milliseconds to a totem's expiry on the integer clock (`0x513f50`: the end, start plus
/// duration, less the time now), 0 once it has passed.
fn left_ms(start: f64, duration_ms: u32, now: f64) -> i64 {
    let end_ms = (start * 1000.0) as i64 + i64::from(duration_ms);
    (end_ms - (now * 1000.0) as i64).max(0)
}

/// Whole seconds, as the bindings divide milliseconds by 1000 in integers.
fn whole_seconds(ms: i64) -> i64 {
    ms.max(0) / 1000
}

/// `PLAYER_TOTEM_UPDATE` for the 0-based `slot`, fired inside the call (`0x51986a`).
pub(crate) fn totem_update(lua: &Lua, slot: usize) {
    super::tick::fire_event_into(
        lua,
        "PLAYER_TOTEM_UPDATE",
        vec![ScriptValue::Int(slot as i64 + 1)],
    );
}

pub(super) fn install_tooltip_method(lua: &Lua, m: &mlua::Table) -> mlua::Result<()> {
    // GameTooltip:SetTotem(slot) (`0x6205c0`): the totem's name and its time left, nothing for an
    // empty slot. The slot is `is-number`-gated, its usage naming the tooltip (`0x6206ba`), then
    // `_ftol2` (`0x62060c`: truncation, 0x80000000 past the i32 range) and 1 off; a slot outside
    // 1..4 is no slot (`0x513990` answers null) and does nothing, with no range error.
    m.set(
        "SetTotem",
        lua.create_function(|lua, (this, slot): (mlua::Table, Value)| {
            let h = super::object::frame_handle_of(lua, &this)?;
            let Some(slot) = super::binding_abi::number_of(lua, slot)? else {
                return Err(mlua::Error::runtime(format!(
                    "Usage: {}:SetTotem(slot)",
                    super::tooltip::display_name(lua, h)
                )));
            };
            let Some(slot) = usize::try_from(super::binding_abi::ftol(slot).wrapping_sub(1))
                .ok()
                .filter(|&s| s < MAX_TOTEM_SLOTS)
            else {
                return Ok(());
            };
            let now = super::clock::now(lua);
            let Some(TotemView {
                name,
                start,
                duration_ms,
                ..
            }) = live_totem(slot)
            else {
                return Ok(());
            };
            super::tooltip::clear_content(&mut super::model_mut_of(lua), h);
            super::tooltip::fire_cleared(lua, h);
            let white = [1.0, 1.0, 1.0, 1.0];
            let gold = [1.0, 210.0 / 255.0, 0.0, 1.0];
            super::tooltip::append_line(
                lua,
                &this,
                (name.unwrap_or_default(), white),
                None,
                false,
            )?;
            let get = |k: &str| crate::strings::global(lua, k);
            if let Some(text) = super::tooltip::duration_text(
                left_ms(start, duration_ms, now) as u32,
                "SPELL_TIME_REMAINING",
                true,
                &get,
            ) {
                super::tooltip::append_line(lua, &this, (text, gold), None, false)?;
            }
            super::tooltip::show_or_hide_empty(lua, h);
            Ok(())
        })?,
    )
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // Live: `true, name, start, duration, icon`; empty: the tool flag, "", 0, 0, "". The flag is
    // the bag search for the slot's tool row with the player held (`0x51d42f`, `0x51d457`-`0x51d496`).
    g.set(
        "GetTotemInfo",
        lua.create_function(|lua, v: Value| {
            let slot = slot_arg(lua, v, "Usage: GetTotemInfo(slot)")?;
            let opt_str = |s: &Option<String>| -> mlua::Result<Value> {
                Ok(match s {
                    Some(s) => Value::String(lua.create_string(s)?),
                    None => Value::Nil,
                })
            };
            let empty = || lua.create_string("").map(Value::String);
            let values = match &live_totem(slot) {
                Some(t) => vec![
                    Value::Boolean(true),
                    opt_str(&t.name)?,
                    Value::Integer(whole_seconds((t.start * 1000.0) as i64)),
                    Value::Integer(whole_seconds(i64::from(t.duration_ms))),
                    opt_str(&t.icon)?,
                ],
                None => vec![
                    Value::Boolean(super::live::read_live(|l| l.totem_tool(slot)).unwrap_or(false)),
                    empty()?,
                    Value::Integer(0),
                    Value::Integer(0),
                    empty()?,
                ],
            };
            Ok(MultiValue::from_vec(values))
        })?,
    )?;

    // Whole seconds to expiry (`0x513f50`), 0 for an empty or expired slot.
    g.set(
        "GetTotemTimeLeft",
        lua.create_function(|lua, v: Value| {
            let slot = slot_arg(lua, v, "Usage: GetTotemTimeLeft(slot)")?;
            let now = crate::script::clock::now(lua);
            Ok(live_totem(slot).map_or(0, |t| whole_seconds(left_ms(t.start, t.duration_ms, now))))
        })?,
    )?;

    // A live slot is sent, cleared and announced inside the call (`0x51d562` -> `0x5197d0`); an
    // empty one does nothing.
    g.set(
        "DestroyTotem",
        lua.create_function(|lua, v: Value| {
            let slot = slot_arg(lua, v, "Usage: DestroyTotem(slot)")?;
            if super::live::write_live(|l| l.destroy_totem(slot)) == Some(true) {
                totem_update(lua, slot);
            }
            Ok(())
        })?,
    )?;

    // `TargetTotem(slot)` (`0x5262e0`): targets the live totem in `slot` (`1..=4`) through the
    // selection setter (`0x524bf0`); an empty slot does nothing.
    g.set(
        "TargetTotem",
        lua.create_function(|lua, v: Value| {
            let slot = slot_arg(lua, v, "Usage: TargetTotem(slot)")?;
            super::calls::make(lua, super::calls::ScriptCall::TargetTotem(slot));
            Ok(())
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::script::live::TestView;
    use crate::script::UiScript;

    use super::*;

    fn script_with(
        live: [Option<TotemView>; MAX_TOTEM_SLOTS],
        tools: [bool; MAX_TOTEM_SLOTS],
    ) -> (UiScript, TestView) {
        let mut s = UiScript::new().unwrap();
        s.set_now(100.0);
        let view = TestView {
            totems: std::cell::RefCell::new(live),
            totem_tools: tools,
            ..Default::default()
        };
        (s, view)
    }

    fn searing() -> TotemView {
        TotemView {
            name: Some("Searing Totem".into()),
            start: 95.5,
            duration_ms: 30_000,
            icon: Some("Interface\\Icons\\Spell_Fire_SearingTotem".into()),
        }
    }

    fn one(slot: usize, t: TotemView) -> [Option<TotemView>; MAX_TOTEM_SLOTS] {
        let mut live: [Option<TotemView>; MAX_TOTEM_SLOTS] = Default::default();
        live[slot] = Some(t);
        live
    }

    #[test]
    fn a_live_slot_answers_its_totem_in_whole_seconds() {
        let (s, mut view_v) = script_with(one(0, searing()), [false; 4]);
        crate::script::live::lending(&mut view_v, || {
            let (have, name, start, duration, icon): (bool, String, f64, f64, String) =
                s.eval("return GetTotemInfo(1)").unwrap();
            assert!(have);
            assert_eq!(name, "Searing Totem");
            assert_eq!((start, duration), (95.0, 30.0));
            assert_eq!(icon, "Interface\\Icons\\Spell_Fire_SearingTotem");
            // 95.5 + 30 - 100 = 25.5 s left, truncated.
            assert_eq!(s.eval::<f64>("return GetTotemTimeLeft(1)").unwrap(), 25.0);
        });
    }

    #[test]
    fn an_empty_slot_answers_whether_its_tool_is_carried() {
        let (s, mut view_v) = script_with(Default::default(), [false, true, false, false]);
        crate::script::live::lending(&mut view_v, || {
            let (have, name, start, duration, icon): (bool, String, f64, f64, String) =
                s.eval("return GetTotemInfo(2)").unwrap();
            assert!(have, "the earth tool is carried");
            assert_eq!(
                (name.as_str(), start, duration, icon.as_str()),
                ("", 0.0, 0.0, "")
            );
            let (have,): (bool,) = s.eval("return GetTotemInfo(3)").unwrap();
            assert!(!have);
            assert_eq!(s.eval::<f64>("return GetTotemTimeLeft(2)").unwrap(), 0.0);
        });
    }

    #[test]
    fn an_unnamed_totem_answers_nil_for_its_name() {
        let (s, mut view_v) = script_with(
            one(
                3,
                TotemView {
                    name: None,
                    ..searing()
                },
            ),
            [false; 4],
        );
        crate::script::live::lending(&mut view_v, || {
            assert!(s
                .eval::<bool>("local _, name = GetTotemInfo(4) return name == nil")
                .unwrap());
        });
    }

    #[test]
    fn an_expired_totem_has_no_time_left() {
        let (s, mut view_v) = script_with(
            one(
                0,
                TotemView {
                    start: 50.0,
                    ..searing()
                },
            ),
            [false; 4],
        );
        crate::script::live::lending(&mut view_v, || {
            assert_eq!(s.eval::<f64>("return GetTotemTimeLeft(1)").unwrap(), 0.0);
        });
    }

    #[test]
    fn slots_outside_one_to_four_and_non_numbers_raise() {
        let (s, mut view_v) = script_with(Default::default(), [false; 4]);
        crate::script::live::lending(&mut view_v, || {
            for call in [
                "GetTotemInfo(0)",
                "GetTotemInfo(5)",
                "GetTotemTimeLeft(9)",
                "DestroyTotem(0)",
                "GetTotemInfo()",
                "GetTotemInfo('fire')",
            ] {
                assert!(s.run(call).is_err(), "{call} raises");
            }
        });
    }

    /// `DestroyTotem` sends, clears and fires `PLAYER_TOTEM_UPDATE` before it returns, so the same
    /// chunk reads the slot empty and a handler of the event has run (`0x5197d0`).
    #[test]
    fn destroying_a_live_totem_sends_clears_and_announces_it_inside_the_call() {
        let (s, mut view_v) = script_with(one(2, searing()), [false; 4]);
        crate::script::live::lending(&mut view_v, || {
            s.run(
                "SEEN = {} local f = CreateFrame('Frame') f:RegisterEvent('PLAYER_TOTEM_UPDATE')
             f:SetScript('OnEvent', function(_, _, slot) SEEN[#SEEN + 1] = slot end)",
            )
            .unwrap();
            let (live, seen): (bool, i64) = s
                .eval("DestroyTotem(3) return (GetTotemInfo(3)), #SEEN")
                .unwrap();
            assert!(!live);
            assert_eq!(seen, 1);
            assert_eq!(s.eval::<i64>("return SEEN[1]").unwrap(), 3);
            assert_eq!(
                crate::script::live::test_view(|v| v.totem_destroys.borrow().clone()),
                [2]
            );

            // An empty slot sends and fires nothing.
            s.run("DestroyTotem(1)").unwrap();
            assert_eq!(
                crate::script::live::test_view(|v| v.totem_destroys.borrow().len()),
                1
            );
            assert_eq!(s.eval::<i64>("return #SEEN").unwrap(), 1);
        });
    }

    /// `TargetTotem(slot)` (`0x5262e0`): raises usage on non-numbers and range outside `1..=4`,
    /// otherwise emits `ScriptCall::TargetTotem(slot - 1)`.
    #[test]
    fn target_totem_validates_slot_and_records_call() {
        let mut s = UiScript::new().unwrap();
        assert!(s
            .run("TargetTotem()")
            .unwrap_err()
            .to_string()
            .contains("Usage: TargetTotem(slot)"));
        assert!(s
            .run("TargetTotem('fire')")
            .unwrap_err()
            .to_string()
            .contains("Usage: TargetTotem(slot)"));
        assert!(s
            .run("TargetTotem(0)")
            .unwrap_err()
            .to_string()
            .contains("Totem slot must be in range of 1 to 4"));
        assert!(s
            .run("TargetTotem(5)")
            .unwrap_err()
            .to_string()
            .contains("Totem slot must be in range of 1 to 4"));

        s.run("TargetTotem(1) TargetTotem(4)").unwrap();
        assert_eq!(
            s.take_script_calls(),
            vec![
                crate::script::ScriptCall::TargetTotem(0),
                crate::script::ScriptCall::TargetTotem(3),
            ]
        );
    }

    /// `GameTooltip:SetTotem(slot)` (`0x6205c0`): `_ftol2` and 1 off (1.9 is slot 1, 2^32 + 1 is
    /// 0x80000000 and no slot), and a slot outside 1..4 does nothing (`0x513990` answers null)
    /// where the other totem bindings raise their range error; a non-number raises the usage,
    /// naming the tooltip. The time left is on the integer clock, as `GetTotemTimeLeft` reads it.
    #[test]
    fn the_tooltip_totem_slot_is_ftol_and_no_slot_does_nothing() {
        let (s, mut view_v) = script_with(one(0, searing()), [false; 4]);
        crate::script::live::lending(&mut view_v, || {
            s.run(
                r#"BX_Owner = CreateFrame("Frame", "BX_Owner")
                   BX_TotemTip = CreateFrame("GameTooltip", "BX_TotemTip")
                   function BX_Totem(slot)
                       BX_TotemTip:SetOwner(BX_Owner, "ANCHOR_NONE")
                       BX_TotemTip:ClearLines()
                       BX_TotemTip:SetTotem(slot)
                       return BX_TotemTip:NumLines() > 0 and BX_TotemTipTextLeft1:GetText() or nil
                   end"#,
            )
            .unwrap();
            let shown = |slot: &str| {
                s.eval::<Option<String>>(&format!("return BX_Totem({slot})"))
                    .unwrap_or_else(|e| panic!("SetTotem({slot}): {e}"))
            };
            for slot in ["1", "1.9", "'1'"] {
                assert_eq!(shown(slot).as_deref(), Some("Searing Totem"), "{slot}");
            }
            for slot in ["2", "0", "0.5", "-1", "5", "2 ^ 32 + 1", "0 / 0", "2 ^ 31"] {
                assert_eq!(shown(slot), None, "SetTotem({slot}) is no slot, no error");
            }
            let err = s
                .run("BX_TotemTip:SetTotem('fire')")
                .unwrap_err()
                .to_string();
            assert!(err.contains("Usage: BX_TotemTip:SetTotem(slot)"), "{err}");
            // 95.5 s plus 30 s against 100 s: 25500 ms, the whole seconds `GetTotemTimeLeft` gives.
            assert_eq!(left_ms(95.5, 30_000, 100.0), 25_500);
            assert_eq!(left_ms(95.5, 30_000, 200.0), 0);
            assert_eq!(s.eval::<i64>("return GetTotemTimeLeft(1)").unwrap(), 25);
        });
    }
}
