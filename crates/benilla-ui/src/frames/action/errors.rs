//! The UI error line: the key it shows by, and what fills its format.

/// Who failed to cast, which picks the reference's handler: `SMSG_CAST_RESULT` and
/// `SMSG_PET_CAST_FAILED` land in separate handlers, each with its own reason-to-errorId map; the
/// rest of [`super::cast_fail::cast_fail_text`] is shared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Caster {
    /// Ours: `SMSG_CAST_RESULT` and every local refusal.
    #[default]
    Player,
    /// The pet's or the charm's: `SMSG_PET_CAST_FAILED` only.
    Pet,
}

/// One argText argument; the list is ordered and mixed because a template's specifiers are:
/// `ERR_USE_LOCKED_WITH_SPELL_KNOWN_SI` takes a string then an integer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FillArg {
    S(String),
    D(i64),
    /// A GlobalStrings key whose text fills a `%s`, as the VM's string lookup (`0x819d40`) reads
    /// it; a missing key shows the key itself.
    Global(String),
    /// Milliseconds that fill a `%s` as the rounded-up `INT_SPELL_DURATION` string (`0x61a9e0`).
    Duration(u64),
    /// The unit name's text for a unit it cannot name, filling a `%s` (`0x72a24d`-`0x72a267`): the
    /// engine's lookup of `UNKNOWNOBJECT`, else "Unknown Being" when that reads empty.
    UnknownBeing,
    /// The by-guid name's text for an object it cannot name, filling a `%s` (`0x74d8ef`-`0x74d90b`):
    /// the same lookup, else "UKNOWNOBJECT" when that reads empty.
    UnknownObject,
}

/// One error-display message, whatever its surface: a GlobalStrings key and the argText the
/// reference pushes after the id, at most three strings. Extra arguments are ignored and a starved
/// specifier shows verbatim, as the reference's printf does, so a short list is passed short.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UiError {
    pub key: &'static str,
    pub args: Vec<FillArg>,
}

impl UiError {
    /// A message with no arguments.
    pub fn key(key: &'static str) -> Self {
        Self {
            key,
            args: Vec::new(),
        }
    }

    /// One string, the `_S` family.
    pub fn s(key: &'static str, s: impl Into<String>) -> Self {
        Self {
            key,
            args: vec![FillArg::S(s.into())],
        }
    }

    /// Several strings in push order, the `_SS`/`_SSS` family.
    pub fn strings(key: &'static str, args: &[&str]) -> Self {
        Self {
            key,
            args: args.iter().map(|s| FillArg::S((*s).to_string())).collect(),
        }
    }

    /// A mixed list, for a template whose specifiers are not all `%s`.
    pub fn args(key: &'static str, args: Vec<FillArg>) -> Self {
        Self { key, args }
    }

    /// The first string argument.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn arg_s(&self) -> Option<&str> {
        self.args.iter().find_map(|a| match a {
            FillArg::S(s) => Some(s.as_str()),
            FillArg::D(_)
            | FillArg::Global(_)
            | FillArg::Duration(_)
            | FillArg::UnknownBeing
            | FillArg::UnknownObject => None,
        })
    }

    /// The first integer argument.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn arg_d(&self) -> Option<i64> {
        self.args.iter().find_map(|a| match a {
            FillArg::D(d) => Some(*d),
            FillArg::S(_)
            | FillArg::Global(_)
            | FillArg::Duration(_)
            | FillArg::UnknownBeing
            | FillArg::UnknownObject => None,
        })
    }
}

#[cfg(test)]
mod attack_actor_tests {
    #[test]
    fn every_attack_error_key_resolves_in_the_real_global_strings() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let src = chain
            .read_file("Interface\\FrameXML\\GlobalStrings.lua")
            .expect("GlobalStrings.lua in the chain");
        let s = crate::script::UiScript::new().expect("VM");
        s.run(&String::from_utf8_lossy(&src)).expect("runs clean");
        let g = |key: &str| s.lua().globals().get::<String>(key).ok();

        for key in [
            "ERR_NO_ATTACK_TARGET",               // 0xa0
            "ERR_INVALID_ATTACK_TARGET",          // 0xa1
            "ERR_ATTACK_STUNNED",                 // 0xa2
            "ERR_ATTACK_PACIFIED",                // 0xa3
            "ERR_ATTACK_MOUNTED",                 // 0xa4
            "ERR_ATTACK_FLEEING",                 // 0xa5
            "ERR_ATTACK_CONFUSED",                // 0xa6
            "ERR_ATTACK_CHARMED",                 // 0xa7
            "ERR_ATTACK_DEAD",                    // 0xa8
            "ERR_ATTACK_PREVENTED_BY_MECHANIC_S", // 0xa9
        ] {
            assert!(!g(key).unwrap_or_default().is_empty(), "{key} missing");
        }
        assert_eq!(g("ERR_ATTACK_DEAD").unwrap(), "Can't attack while dead.");
    }
}
