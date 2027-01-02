//! `GetNumWorldStateUI` and `GetWorldStateUIInfo`, behind the always-up PvP readout, over the rows the live view admits and resolves at the call, as the reference resolves its admitted ids. The info is eleven
//! values, `uiType` first (`0x548d40`, `mov eax,0xb` at `0x548f22`).

use mlua::{Lua, MultiValue, Value};

/// One row of the readout: the eleven values `GetWorldStateUIInfo` returns, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldStateUiView {
    /// `uiType`: the row's `WorldStateUI.dbc` `Type`, 0, 1 (world PvP) or 3.
    pub ui_type: u32,
    /// `state`: the row's `StateVariable` world state, 0 when unknown, or 1 (on) when it has none.
    pub ui_state: i32,
    /// The label, macro-expanded, the only expanded string of the eleven.
    pub text: String,
    /// The static icon's texture path, or `""`.
    pub icon: String,
    /// The icon that replaces it while the state is live (Warsong Gulch's enemy flag), or `""`.
    pub dynamic_icon: String,
    pub tooltip: String,
    pub dynamic_tooltip: String,
    /// The extra widget the row drives, `"CAPTUREPOINT"` on the one row that has one, or `""`.
    pub extended_ui: String,
    /// That widget's three world states, resolved to values; the DBC holds ids.
    pub extended_ui_state: [i32; 3],
}

#[derive(Default)]
pub(crate) struct WorldStateUiState {
    pub(crate) rows: Vec<WorldStateUiView>,
}

impl super::UiScript {
    /// Set the readout's rows where no live view lends them; a set fires nothing.
    pub fn set_world_state_ui(&mut self, rows: Vec<WorldStateUiView>) {
        self.model_mut().worldstate.rows = rows;
    }
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // `0x548720`: the count, no validation, always one return.
    g.set(
        "GetNumWorldStateUI",
        lua.create_function(|lua, ()| {
            if let Some(n) = super::read_live(|l| l.world_state_ui_count()).flatten() {
                return Ok(n as i64);
            }
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(model.worldstate.rows.len() as i64)
        })?,
    )?;

    // A non-number raises (the `luaL_error` longjmps), an out-of-range index answers the single
    // number 0 (`0x548d40`), and no string is ever nil: an empty DBC column reads `""`.
    g.set(
        "GetWorldStateUIInfo",
        lua.create_function(|lua, index: Value| {
            // `lua_isnumber` (a numeric string by Lua's own conversion), then chopped to a qword,
            // its low dword less one against the row count unsigned (`0x548d91`): 2^32 + 1 is
            // row 1.
            let index =
                super::binding_abi::number_value(lua, index, "Usage: GetWorldStateUIInfo(index)")?;
            let at = (super::binding_abi::chop(index) as u32)
                .checked_sub(1)
                .map(|i| i as usize);
            let row = match at {
                None => None,
                Some(i) => match super::read_live(|l| l.world_state_ui_info(i)).flatten() {
                    Some(row) => row,
                    None => lua
                        .app_data_ref::<crate::script::ModelCell>()
                        .expect("model app_data")
                        .worldstate
                        .rows
                        .get(i)
                        .cloned(),
                },
            };
            let Some(r) = row else {
                return Ok(MultiValue::from_vec(vec![Value::Integer(0)]));
            };
            let s = |v: &str| -> mlua::Result<Value> { Ok(Value::String(lua.create_string(v)?)) };
            Ok(MultiValue::from_vec(vec![
                Value::Integer(i64::from(r.ui_type)),
                Value::Integer(i64::from(r.ui_state)),
                s(&r.text)?,
                s(&r.icon)?,
                s(&r.dynamic_icon)?,
                s(&r.tooltip)?,
                s(&r.dynamic_tooltip)?,
                s(&r.extended_ui)?,
                Value::Integer(i64::from(r.extended_ui_state[0])),
                Value::Integer(i64::from(r.extended_ui_state[1])),
                Value::Integer(i64::from(r.extended_ui_state[2])),
            ]))
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::WorldStateUiView;
    use crate::script::UiScript;

    /// 12340 tests `lua_isnumber` (`0x548d50`), then chops to a qword and keeps the low dword,
    /// less one against the row count unsigned (`0x548d91`): 2^32 + 1 is row 1, a numeric string
    /// is read by Lua's own conversion, and 2^63 or NaN is no row, the single 0.
    #[test]
    fn the_index_takes_12340s_chop() {
        let mut s = UiScript::new().unwrap();
        s.set_world_state_ui(vec![WorldStateUiView {
            ui_type: 3,
            text: "Row one".into(),
            ..Default::default()
        }]);
        let text = |arg: &str| {
            s.eval::<Option<String>>(&format!("return (select(3, GetWorldStateUIInfo({arg})))"))
                .unwrap()
        };
        for arg in ["1", "4294967297", "-4294967295", "'0x1'", "' 1 '"] {
            assert_eq!(
                text(arg).as_deref(),
                Some("Row one"),
                "GetWorldStateUIInfo({arg})"
            );
        }
        for arg in ["2^63", "0/0", "0", "-1", "4294967296"] {
            assert_eq!(
                s.eval::<Vec<i64>>(&format!("return {{GetWorldStateUIInfo({arg})}}"))
                    .unwrap(),
                vec![0],
                "GetWorldStateUIInfo({arg})"
            );
        }
        assert!(s.run("GetWorldStateUIInfo('x')").is_err());
    }
}
