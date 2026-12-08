//! The tutorial verbs (`0x5302b0`'s table). The two bit banks, the completed list and the sends
//! are the app's, read and written through the lent view inside each call: `TriggerTutorial(n)`
//! runs the client's trigger (`0x530840`), whose `TUTORIAL_TRIGGER` fires inside the call;
//! `FlagTutorial(n)` the flag setter (`0x530450`); `ClearTutorials()` and `ResetTutorials()` set
//! and clear every bit and send (`0x530510`, `0x530630`).

use mlua::{Lua, MultiValue, Value};

use super::binding_abi::{flag, number_arg};

/// The verbs' bound, `n − 1 ≤ 0x3b` unsigned (`0x530779`, `0x5307c9`, `0x5308f9`).
const TUTORIAL_IDS: i32 = 0x3c;

/// The kit a triggered tutorial plays by name (`0x5308a5`).
const POPUP_CUE: &str = "TutorialPopup";

/// The trigger (`0x530840`) inside its caller's call: the head through the view, the popup's cue
/// (`0x5308a5`), then `TUTORIAL_TRIGGER(id + 1)` (`0x5308b8`), then bank A's bit (`0x5308c5`).
pub(crate) fn trigger(lua: &Lua, id: u32) {
    // Whole at its place among a host step's raises, so the bit follows the event there too.
    super::world_loan::lua_in_turn_or_now(lua, move |lua| {
        if super::live::write_live(|l| l.tutorial_trigger(id)) != Some(true) {
            return;
        }
        super::sound::play(lua, super::SoundRequest::KitName(POPUP_CUE.to_string()));
        let args = vec![super::ScriptValue::Int(i64::from(id) + 1)];
        super::tick::fire_event_into(lua, "TUTORIAL_TRIGGER", args);
        super::live::write_live(|l| l.tutorial_shown(id));
    });
}

impl super::UiScript {
    /// The trigger (`0x530840`) from an app-side step with the host lent: its event fires now.
    pub fn trigger_tutorial(&mut self, id: u32) {
        trigger(self.lua(), id);
    }
}

/// A verb's 0-based id, `n − 1` truncated, inside the bound.
fn verb_id(n: i32) -> Option<u32> {
    let id = n.wrapping_sub(1);
    (0..TUTORIAL_IDS).contains(&id).then_some(id as u32)
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // `CanResetTutorials()` (`0x530700`): 1 if any word of bank A is non-zero, else nil.
    g.set(
        "CanResetTutorials",
        lua.create_function(|_, _: MultiValue| {
            Ok(flag(
                super::live::read_live(|l| l.tutorials_any_shown()).unwrap_or(false),
            ))
        })?,
    )?;

    // `FlagTutorial(n)` (`0x530750`): a non-number raises the usage text; an `n − 1` past `0x3b`
    // is a silent no-op.
    g.set(
        "FlagTutorial",
        lua.create_function(|lua, n: Value| {
            let n = number_arg(lua, n, "Usage: FlagTutorial(\"tutorial\")")?;
            if let Some(id) = verb_id(n) {
                super::live::write_live(|l| l.tutorial_flag(id));
            }
            Ok(())
        })?,
    )?;

    // `TriggerTutorial(n)` (`0x5308d0`): a non-number raises the usage text, which names
    // `Trigger` (`0x53090c`); an `n − 1` past `0x3b` is a silent no-op.
    g.set(
        "TriggerTutorial",
        lua.create_function(|lua, n: Value| {
            let n = number_arg(lua, n, "Usage: Trigger(\"tutorial\")")?;
            if let Some(id) = verb_id(n) {
                trigger(lua, id);
            }
            Ok(())
        })?,
    )?;

    // `IsTutorialFlagged(n)` (`0x5307a0`): bank B's bit (`0x5222b0`), 1 or nil; nothing past the
    // sixty.
    g.set(
        "IsTutorialFlagged",
        lua.create_function(|lua, n: Value| {
            let n = number_arg(lua, n, "Usage: Trigger(\"tutorial\")")?;
            let Some(id) = verb_id(n) else {
                return Ok(MultiValue::new());
            };
            let set = super::live::read_live(|l| l.tutorial_flagged(id)).unwrap_or(false);
            Ok(MultiValue::from_vec(vec![flag(set)]))
        })?,
    )?;

    // `GetNextCompleatedTutorial(n)` (`0x5301d0` -> `0x530140`): the tutorial completed after
    // `n`; none at the end, or for a next of 60, the end's own marker.
    g.set(
        "GetNextCompleatedTutorial",
        lua.create_function(|lua, n: Value| {
            let n = number_arg(lua, n, "Usage: GetNextCompleatedTutorial(\"tutorial\")")?;
            let list = super::live::read_live(|l| l.tutorials_completed()).unwrap_or_default();
            let next = list
                .iter()
                .position(|&id| id as i32 == n)
                .and_then(|i| list[i + 1..].iter().find(|&&id| id != 0))
                .copied()
                .filter(|&id| id != TUTORIAL_IDS as u32);
            Ok(MultiValue::from_vec(
                next.map(|id| Value::Integer(i64::from(id)))
                    .into_iter()
                    .collect(),
            ))
        })?,
    )?;

    // `GetPrevCompleatedTutorial(n)` (`0x530240` -> `0x530190`): the tutorial completed before
    // `n`.
    g.set(
        "GetPrevCompleatedTutorial",
        lua.create_function(|lua, n: Value| {
            let n = number_arg(lua, n, "Usage: GetPrevCompleatedTutorial(\"tutorial\")")?;
            let list = super::live::read_live(|l| l.tutorials_completed()).unwrap_or_default();
            let prev = list
                .iter()
                .position(|&id| id as i32 == n)
                .and_then(|i| list[..i].iter().rev().find(|&&id| id != 0))
                .copied();
            Ok(MultiValue::from_vec(
                prev.map(|id| Value::Integer(i64::from(id)))
                    .into_iter()
                    .collect(),
            ))
        })?,
    )?;

    // `ClearTutorials()` (`0x530820` -> `0x530510`).
    g.set(
        "ClearTutorials",
        lua.create_function(|_, ()| {
            super::live::write_live(|l| l.tutorials_clear(false));
            Ok(())
        })?,
    )?;

    // `ResetTutorials()` (`0x530830` -> `0x530630`).
    g.set(
        "ResetTutorials",
        lua.create_function(|_, ()| {
            super::live::write_live(|l| l.tutorials_clear(true));
            Ok(())
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::script::live::TestView;
    use crate::script::UiScript;

    fn lent(view: &mut TestView, lua: &str) -> String {
        let mut s = UiScript::new().unwrap();
        s.with_live(view, |s| s.eval::<String>(lua).unwrap())
    }

    /// `0x530140`, `0x530190`: the walk is completion order, not id order; 60 reads as the end.
    #[test]
    fn the_completed_walk_is_in_completion_order() {
        let mut view = TestView::default();
        view.notices.completed = vec![7, 3, 12, 60];
        assert_eq!(
            lent(
                &mut view,
                "return table.concat({ GetNextCompleatedTutorial(7), GetPrevCompleatedTutorial(12), \
                 select('#', GetNextCompleatedTutorial(12)), select('#', GetPrevCompleatedTutorial(7)), \
                 select('#', GetNextCompleatedTutorial(5)) }, ',')"
            ),
            "3,3,0,0,0"
        );
    }

    /// `0x5307a0`: bank B's bit at the call; past the sixty, no value at all.
    #[test]
    fn is_tutorial_flagged_reads_the_acknowledged_bank() {
        let mut view = TestView::default();
        view.notices.flagged = vec![2];
        assert_eq!(
            lent(
                &mut view,
                "return tostring(IsTutorialFlagged(3)) .. ',' .. tostring(IsTutorialFlagged(4)) \
                 .. ',' .. select('#', IsTutorialFlagged(61))"
            ),
            "1,nil,0"
        );
    }

    /// `0x530750`: one-based, truncated, sixty ids (`0x530779`); outside them a silent no-op.
    #[test]
    fn flag_tutorial_takes_a_one_based_number_and_bails_silently_off_the_sixty() {
        let mut view = TestView::default();
        let mut s = UiScript::new().unwrap();
        s.with_live(&mut view, |s| {
            s.run(
                "FlagTutorial(1) FlagTutorial(60) FlagTutorial('42') FlagTutorial(7.9) \
                 FlagTutorial(0) FlagTutorial(61) FlagTutorial(-3)",
            )
            .unwrap();
            for call in ["FlagTutorial()", "FlagTutorial(nil)", "FlagTutorial({})"] {
                let err = s.run(call).unwrap_err().to_string();
                assert!(
                    err.contains("Usage: FlagTutorial(\"tutorial\")"),
                    "{call}: {err}"
                );
            }
            s.run("ClearTutorials() ClearTutorials() ResetTutorials()")
                .unwrap();
        });
        assert_eq!(view.notices.flags, vec![0, 59, 41, 6]);
        assert_eq!(view.notices.clears, vec![false, false, true]);
    }

    /// `TriggerTutorial(n)` (`0x5308d0`): `n − 1` in `0..0x3c` reaches the trigger, which fires
    /// `TUTORIAL_TRIGGER(n)` inside the call and sets bank A after it (`0x5308b8`, `0x5308c5`).
    #[test]
    fn trigger_tutorial_fires_inside_the_call_then_marks_the_bank() {
        let mut view = TestView::default();
        view.notices.owed = true;
        let seen = lent(
            &mut view,
            "SEEN = {} local f = CreateFrame('Frame') f:RegisterEvent('TUTORIAL_TRIGGER') \
             f:SetScript('OnEvent', function(_, e, n) SEEN[#SEEN + 1] = n end) \
             TriggerTutorial(59) TriggerTutorial(60) TriggerTutorial(61) TriggerTutorial(0) \
             SEEN[#SEEN + 1] = 'after' return table.concat(SEEN, ',')",
        );
        assert_eq!(seen, "59,60,after");
        assert_eq!(view.notices.shown, vec![58, 59]);
        let s = UiScript::new().unwrap();
        assert_eq!(s.arity("TriggerTutorial(1)").unwrap(), 0);
        let err = s.run("TriggerTutorial()").unwrap_err();
        assert!(format!("{err}").contains("Usage: Trigger(\"tutorial\")"));
    }

    /// `0x530700`: bank A, any bit.
    #[test]
    fn can_reset_reads_the_shown_bank() {
        let mut view = TestView::default();
        assert_eq!(
            lent(&mut view, "return tostring(CanResetTutorials())"),
            "nil"
        );
        view.notices.any_shown = true;
        assert_eq!(lent(&mut view, "return tostring(CanResetTutorials())"), "1");
    }
}
