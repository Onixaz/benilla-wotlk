//! The refer-a-friend verbs: the level grant's offer answers, the grant and the summon, and the
//! PvP AFK report. Each sends or shows its refusal inside its call, through the lent view.

use mlua::{Lua, Value};

use super::binding_abi::{optional_string, string_arg};

/// The refusal's line (`0x5219e0`): codes 1-13, the two level caps reading 60, 9 and 13 naming
/// a player; any other shows nothing.
pub(crate) fn refer_a_friend_line(code: u8) -> Option<(&'static str, Option<i64>)> {
    Some(match code {
        1 => ("ERR_REFER_A_FRIEND_NOT_REFERRED_BY", None),
        2 => ("ERR_REFER_A_FRIEND_TARGET_TOO_HIGH", None),
        3 => ("ERR_REFER_A_FRIEND_INSUFFICIENT_GRANTABLE_LEVELS", None),
        4 => ("ERR_REFER_A_FRIEND_TOO_FAR", None),
        5 => ("ERR_REFER_A_FRIEND_DIFFERENT_FACTION", None),
        6 => ("ERR_REFER_A_FRIEND_NOT_NOW", None),
        7 => ("ERR_REFER_A_FRIEND_GRANT_LEVEL_MAX_I", Some(60)),
        8 => ("ERR_GENERIC_NO_TARGET", None),
        9 => ("ERR_TARGET_NOT_IN_GROUP_S", None),
        10 => ("ERR_REFER_A_FRIEND_SUMMON_LEVEL_MAX_I", Some(60)),
        11 => ("ERR_REFER_A_FRIEND_SUMMON_COOLDOWN", None),
        12 => ("ERR_REFER_A_FRIEND_INSUF_EXPAN_LVL", None),
        13 => ("ERR_REFER_A_FRIEND_SUMMON_OFFLINE_S", None),
        _ => return None,
    })
}

/// `0x5219e0` inside the call: the refusal's line, `name` filling 9's and 13's `%s`.
fn show_refusal(lua: &Lua, code: u8, name: Option<String>) {
    let Some((key, number)) = refer_a_friend_line(code) else {
        return;
    };
    match (number, name) {
        (Some(n), _) => super::ui_errors::show_now_d(lua, key, n),
        (None, Some(name)) if matches!(code, 9 | 13) => {
            super::ui_errors::show_now_s(lua, key, name)
        }
        (None, _) if matches!(code, 9 | 13) => {
            super::ui_errors::show_now_s(lua, key, String::new())
        }
        (None, _) => super::ui_errors::show_now(lua, key),
    }
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    // AcceptLevelGrant() (`0x523360` -> `0x521b00`): `CMSG_ACCEPT_LEVEL_GRANT` to the pending
    // granter, if any, then none pending.
    g.set(
        "AcceptLevelGrant",
        lua.create_function(|_, ()| {
            super::live::write_live(|l| l.answer_level_grant(true));
            Ok(())
        })?,
    )?;
    // GrantLevel(unit) (`0x523160`): the send, or the refusal's line with no name.
    g.set(
        "GrantLevel",
        lua.create_function(|lua, unit: Value| {
            let unit = optional_string(lua, &unit).unwrap_or_default();
            let (guid, code) = {
                let model = crate::script::model_mut_of(lua);
                let guid = super::unit_menu::guid_of(&model, &unit).unwrap_or(0);
                (guid, super::unit_menu::grant_level_refusal(&model, &unit))
            };
            match code {
                0 => {
                    super::live::write_live(|l| l.grant_level_send(guid));
                }
                code => show_refusal(lua, code, None),
            }
            Ok(())
        })?,
    )?;
    // SummonFriend(unit) (`0x523260`): the cast at the friend, or the refusal's line; 9 and 13
    // name the friend from the cache, or once its record lands (`0x523341` -> `0x523210`).
    g.set(
        "SummonFriend",
        lua.create_function(|lua, unit: Value| {
            let unit = optional_string(lua, &unit).unwrap_or_default();
            let now = super::clock::now(lua);
            let (guid, code, target, spell) = {
                let model = crate::script::model_mut_of(lua);
                let guid = super::unit_menu::guid_of(&model, &unit).unwrap_or(0);
                let code = super::unit_menu::summon_friend_refusal(&model, &unit, now);
                (
                    guid,
                    code,
                    model.target_guid(),
                    model.refer_a_friend().summon_spell,
                )
            };
            match code {
                0 => {
                    let restore = (target != guid).then_some(target);
                    super::calls::make(
                        lua,
                        super::ScriptCall::SummonFriend {
                            guid,
                            spell,
                            restore,
                        },
                    );
                }
                9 | 13 => {
                    if let Some(name) =
                        super::live::write_live(|l| l.refer_a_friend_name(code, guid)).flatten()
                    {
                        show_refusal(lua, code, Some(name));
                    }
                }
                code => show_refusal(lua, code, None),
            }
            Ok(())
        })?,
    )?;
    // ReportPlayerIsPVPAFK(unit) (`0x612d50`): a group member other than the player; the report
    // goes out, then its system line names them when cached (`0x6d74b0`).
    g.set(
        "ReportPlayerIsPVPAFK",
        lua.create_function(|lua, unit: Value| {
            let unit = string_arg(lua, unit, "Usage: ReportPlayerIsPVPAFK(\"unit\")")?;
            let guid = {
                let model = crate::script::model_mut_of(lua);
                let guid = super::unit_menu::guid_of(&model, &unit).unwrap_or(0);
                let me = model.player_guid();
                (me != 0 && guid != me && super::unit_menu::in_my_group(&model, guid))
                    .then_some(guid)
            };
            let Some(guid) = guid else {
                return Ok(());
            };
            super::live::write_live(|l| l.report_pvp_afk_send(guid));
            let name = super::live::write_live(|l| l.player_name_or_ask(guid)).flatten();
            let format = lua
                .globals()
                .get::<Option<String>>("REPORT_PVP_AFK_SENT")
                .ok()
                .flatten();
            if let (Some(name), Some(format)) = (name, format) {
                let text = crate::strings::fill(&format, &[crate::strings::Arg::S(&name)]);
                super::ui_errors::add_chat_text(lua, 0, &text);
            }
            Ok(())
        })?,
    )?;
    // DeclineLevelGrant() (`0x517d20`): forgets the granter, sending nothing.
    g.set(
        "DeclineLevelGrant",
        lua.create_function(|_, ()| {
            super::live::write_live(|l| l.answer_level_grant(false));
            Ok(())
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::script::UiScript;

    /// `0x5219e0`: each code's key and its argument.
    #[test]
    fn the_refusal_codes_take_their_lines() {
        use super::refer_a_friend_line as line;
        assert_eq!(
            line(7),
            Some(("ERR_REFER_A_FRIEND_GRANT_LEVEL_MAX_I", Some(60)))
        );
        assert_eq!(line(9), Some(("ERR_TARGET_NOT_IN_GROUP_S", None)));
        assert_eq!(line(0), None);
        assert_eq!(line(14), None);
    }

    /// The answers reach the lent view inside their calls, in call order.
    #[test]
    fn the_answers_reach_the_view_in_their_calls() {
        let mut s = UiScript::new().unwrap();
        let mut view = crate::script::live::TestView::default();
        s.with_live(&mut view, |s| {
            s.run("AcceptLevelGrant() DeclineLevelGrant()").unwrap()
        });
        assert_eq!(view.notices.grant_answers, vec![true, false]);
    }
}
