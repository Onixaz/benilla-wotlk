//! The two globals that read the three mirror timers (breath, fatigue, feign death), the client's
//! table at `0xbd0b80`, which `SMSG_START_MIRROR_TIMER` fills: `GetMirrorTimerInfo` (`0x51cc10`),
//! which stock `MirrorTimer.lua` polls on `PLAYER_ENTERING_WORLD`, and `GetMirrorTimerProgress`
//! (`0x517aa0`). Both read the record through the live view at the call.

use mlua::{Lua, Value};

/// The tokens by record index, the type-to-token map (`0x513e00`); an empty record is `"UNKNOWN"`.
pub const MIRROR_TIMER_TOKENS: [&str; 3] = ["EXHAUSTION", "BREATH", "FEIGNDEATH"];

/// One running timer as read at the call, a 0x1c-byte record: value, max value and scale in ms as
/// the wire sends them, the paused byte, the owning spell's name, and the ms since it was stated.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MirrorTimer {
    pub value: i32,
    pub max_value: i32,
    pub scale: i32,
    pub paused: i32,
    /// The owning spell's name when its row exists, which the label read (`0x5199a0`) reads before
    /// `<TOKEN>_LABEL`.
    pub spell_name: Option<String>,
    /// The millisecond clock at the call (`0x517af9` -> `0x86ae20`) less the record's stamp, wrapping
    /// as the `u32` clock does.
    pub elapsed_ms: u32,
}

const USAGE: &str = "Usage: GetMirrorTimerInfo(\"timer\")";
const INVALID: &str = "ERROR: Invalid timer (Ex: \"BREATH\"";

impl super::UiScript {
    /// The bar's caption, the label read (`0x5199a0`): the owning spell's name, else the
    /// `<TOKEN>_LABEL` string, "" when there is none.
    pub fn mirror_timer_label(&self, index: usize, spell_name: Option<&str>) -> String {
        label(&self.lua, Some(index), spell_name)
    }
}

/// Record `index` through the live view at the call; none lent reads every record empty.
fn record(index: usize) -> Option<MirrorTimer> {
    super::live::read_live(|l| l.mirror_timer(index)).flatten()
}

/// The label read (`0x5199a0`) for a record of `index`'s type, `None` an empty record's: the spell's
/// name, else `<TOKEN>_LABEL` off the record's own token, `"UNKNOWN_LABEL"` for an empty one.
fn label(lua: &Lua, index: Option<usize>, spell_name: Option<&str>) -> String {
    if let Some(name) = spell_name {
        return name.to_string();
    }
    let token = index
        .and_then(|i| MIRROR_TIMER_TOKENS.get(i))
        .copied()
        .unwrap_or("UNKNOWN");
    super::get_text::get_text(lua, &format!("{token}_LABEL"), -1, 0)
        .map(|s| s.to_string_lossy())
        .unwrap_or_default()
}

/// Register `GetMirrorTimerInfo` and `GetMirrorTimerProgress`.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // A number or `Usage:` (`0x51cc26`), truncated; 1..3 or the invalid-timer error (`0x51cce5`).
    // Six values: token, value, max value, scale, paused, label.
    g.set(
        "GetMirrorTimerInfo",
        lua.create_function(|lua, index: Value| {
            let index = lua
                .coerce_number(index)?
                .ok_or_else(|| mlua::Error::RuntimeError(USAGE.into()))?;
            let slot = (index.trunc() as i64)
                .checked_sub(1)
                .and_then(|i| usize::try_from(i).ok())
                .filter(|&i| i < MIRROR_TIMER_TOKENS.len())
                .ok_or_else(|| mlua::Error::RuntimeError(INVALID.into()))?;
            let (index, timer) = match record(slot) {
                Some(t) => (Some(slot), t),
                None => (None, MirrorTimer::default()),
            };
            let token = index.map_or("UNKNOWN", |i| MIRROR_TIMER_TOKENS[i]);
            let label = label(lua, index, timer.spell_name.as_deref());
            Ok((
                token,
                f64::from(timer.value),
                f64::from(timer.max_value),
                f64::from(timer.scale),
                f64::from(timer.paused),
                label,
            ))
        })?,
    )?;

    // A string or `Usage:` (`0x517ab7`), matched case-blind (`0x513e40`); an unknown name raises
    // (`0x517b39`). The value now: `(now - stated) * scale + value`, in the client's int math.
    g.set(
        "GetMirrorTimerProgress",
        lua.create_function(|_, timer: Value| {
            let name = match timer {
                Value::String(s) => s.to_string_lossy(),
                Value::Integer(n) => n.to_string(),
                Value::Number(n) => n.to_string(),
                _ => return Err(mlua::Error::RuntimeError(USAGE.into())),
            };
            let slot = MIRROR_TIMER_TOKENS
                .iter()
                .position(|t| t.eq_ignore_ascii_case(&name))
                .ok_or_else(|| mlua::Error::RuntimeError(INVALID.into()))?;
            // The record and the clock at the call (`0x517af9`).
            let timer = record(slot).unwrap_or_default();
            let elapsed = timer.elapsed_ms as i32;
            Ok(f64::from(
                elapsed.wrapping_mul(timer.scale).wrapping_add(timer.value),
            ))
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::live::{InstanceTestView, TestView};
    use crate::script::UiScript;

    /// A view holding `timer` as the breath record.
    fn breath(timer: MirrorTimer) -> TestView {
        let mut view = TestView {
            instance: InstanceTestView::default(),
            ..Default::default()
        };
        view.instance.mirror[1] = Some(timer);
        view
    }

    /// An empty record reads `"UNKNOWN"`, zeros and the `UNKNOWN_LABEL` text (`0x513e00`,
    /// `0x5199a0`).
    #[test]
    fn an_empty_record_answers_unknown_and_zeros() {
        let mut s = UiScript::new().unwrap();
        s.run("UNKNOWN_LABEL = 'Unknown' BREATH_LABEL = 'Breath'")
            .unwrap();
        let info: (String, f64, f64, f64, f64, String) = s
            .with_live(&mut TestView::default(), |s| {
                s.eval("return GetMirrorTimerInfo(2)")
            })
            .unwrap();
        assert_eq!(
            info,
            ("UNKNOWN".into(), 0.0, 0.0, 0.0, 0.0, "Unknown".into())
        );
    }

    /// The record reads back as stated, and the progress runs on the clock at the call.
    #[test]
    fn a_started_timer_reads_back_and_progresses_on_the_clock() {
        let mut s = UiScript::new().unwrap();
        s.run("BREATH_LABEL = 'Breath'").unwrap();
        let mut view = breath(MirrorTimer {
            value: 60_000,
            max_value: 60_000,
            scale: -1,
            elapsed_ms: 1_500,
            ..Default::default()
        });
        let (info, progress): ((String, f64, f64, f64, f64, String), f64) =
            s.with_live(&mut view, |s| {
                (
                    s.eval("return GetMirrorTimerInfo(2)").unwrap(),
                    s.eval("return GetMirrorTimerProgress('breath')").unwrap(),
                )
            });
        assert_eq!(
            info,
            (
                "BREATH".into(),
                60_000.0,
                60_000.0,
                -1.0,
                0.0,
                "Breath".into()
            )
        );
        assert_eq!(
            progress, 58_500.0,
            "1.5 s at scale -1 off 60 s, the name matched case-blind"
        );
    }

    #[test]
    fn the_spell_name_wins_the_label() {
        let mut s = UiScript::new().unwrap();
        let mut view = breath(MirrorTimer {
            spell_name: Some("Water Breathing".into()),
            ..Default::default()
        });
        assert_eq!(
            s.with_live(&mut view, |s| s
                .eval::<String>("return select(6, GetMirrorTimerInfo(2))")
                .unwrap()),
            "Water Breathing"
        );
    }

    #[test]
    fn a_bad_argument_raises() {
        let s = UiScript::new().unwrap();
        for call in [
            "GetMirrorTimerInfo()",
            "GetMirrorTimerInfo(0)",
            "GetMirrorTimerInfo(4)",
            "GetMirrorTimerProgress()",
            "GetMirrorTimerProgress('UNKNOWN')",
        ] {
            assert!(s.run(call).is_err(), "{call} raises");
        }
    }
}
