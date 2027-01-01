//! The range checks of the CVar change callbacks: a refused value is never stored (`0x7668f3`).

/// Rows by callback: the range, inclusive at both ends, as the refusal prints it (`%f`).
const RANGES: &[(f32, f32, &str, &[&str])] = &[
    // `0x5fd680`.
    (0.0, 50.0, "0.000000 - 50.000000", &["cameraDistanceMax"]),
    // `0x5fd800`.
    (
        0.1,
        360.0,
        "0.100000 - 360.000014",
        &[
            "cameraPitchMoveSpeed",
            "cameraYawMoveSpeed",
            "cameraFoVSmoothSpeed",
            "cameraGroundSmoothSpeed",
            "cameraPitchSmoothSpeed",
            "cameraTargetSmoothSpeed",
            "cameraYawSmoothSpeed",
        ],
    ),
    // `0x5fd860`.
    (
        1.0 / 360.0,
        50.0,
        "0.002778 - 50.000000",
        &[
            "cameraDistanceMoveSpeed",
            "cameraBobbingSmoothSpeed",
            "cameraDistanceSmoothSpeed",
            "cameraHeightSmoothSpeed",
            "cameraFlyingMountHeightSmoothSpeed",
        ],
    ),
    // `0x5fd6d0`.
    (
        -89.0,
        89.0,
        "-89.000000 - 89.000000",
        &[
            "cameraSurfacePitch",
            "cameraSubmergePitch",
            "cameraSurfaceFinalPitch",
            "cameraSubmergeFinalPitch",
            "cameraPitchSmoothMin",
            "cameraPitchSmoothMax",
        ],
    ),
    // `0x5fd750`.
    (
        0.001,
        300.0,
        "0.001000 - 300.000000",
        &[
            "cameraSmoothTimeMin",
            "cameraSmoothTimeMax",
            "cameraTerrainTiltTimeMin",
            "cameraTerrainTiltTimeMax",
        ],
    ),
    // `0x5fd7b0`.
    (
        0.0,
        360.0,
        "0.000000 - 360.000014",
        &["cameraYawSmoothMin", "cameraYawSmoothMax"],
    ),
    // `0x5fd8c0`.
    (
        0.0,
        5.0,
        "0.000000 - 5.000000",
        &["cameraSmoothStyle", "cameraSmoothTrackingStyle"],
    ),
];

/// The line the callback of `name` prints when it refuses `value`, or `None` when it takes it.
pub fn cvar_refusal(name: &str, value: &str) -> Option<String> {
    // `0x784040`: the value's integer, unsigned above 3, so a negative too.
    if name.eq_ignore_ascii_case("weatherDensity") {
        return (super::sstr_to_int(value) as u32 > 3)
            .then(|| "Value out of range (0 - 3)".to_string());
    }
    let (min, max, printed, _) = RANGES
        .iter()
        .find(|(.., names)| names.iter().any(|n| n.eq_ignore_ascii_case(name)))?;
    // On the 53-bit x87 the text is not rounded to an f32, so "0.1" is under the f32 0.1.
    let range = f64::from(*min)..=f64::from(*max);
    (!range.contains(&cvar_number(value))).then(|| format!("Value out of range ({printed})"))
}

/// The reference's string-to-number (`0x76fb80`): `-`, digits, a fraction and an exponent, up to the
/// first other byte, with no whitespace skip and no `+`; no digit is 0, so never NaN.
pub fn cvar_number(text: &str) -> f64 {
    let bytes = text.as_bytes();
    let digits = |mut at: usize| {
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
        }
        at
    };
    let mut end = digits(usize::from(bytes.first() == Some(&b'-')));
    if bytes.get(end) == Some(&b'.') {
        end = digits(end + 1);
    }
    // No digit before the exponent leaves 0.
    let mantissa: f64 = text[..end].parse().unwrap_or(0.0);
    if mantissa == 0.0 || !matches!(bytes.get(end), Some(b'e' | b'E')) {
        return mantissa;
    }
    let exponent = &text[end + 1..];
    let exponent = exponent.strip_prefix('+').unwrap_or(exponent);
    mantissa * 10f64.powi(super::sstr_to_int(exponent))
}

#[cfg(test)]
mod tests {
    use super::{cvar_number, cvar_refusal, RANGES};
    use crate::script::UiScript;

    #[test]
    fn a_number_reads_as_0x76fb80_reads_it() {
        for (text, want) in [
            ("50", 50.0),
            ("-89.5", -89.5),
            (".5", 0.5),
            ("5.", 5.0),
            ("50abc", 50.0),
            ("1e2", 100.0),
            ("1.5E+1", 15.0),
            ("5e-1", 0.5),
            ("abc", 0.0),
            ("nan", 0.0),
            ("inf", 0.0),
            (" 5", 0.0),
            ("+5", 0.0),
            ("-", 0.0),
            ("", 0.0),
        ] {
            assert_eq!(cvar_number(text), want, "{text:?}");
        }
    }

    /// Each callback takes both ends of its range and refuses just outside them.
    #[test]
    fn each_callback_takes_its_range_and_no_more() {
        // Per row of `RANGES`: the lowest and highest texts taken, then the nearest refused.
        let ends = [
            ["0", "50", "-0.001", "50.001"],
            ["0.10001", "360", "0.1", "360.00001"],
            ["0.002777778", "50", "0.0027777778", "50.001"],
            ["-89", "89", "-89.001", "89.001"],
            ["0.00100001", "300", "0.001", "300.001"],
            ["0", "360", "-0.001", "360.00001"],
            ["0", "5", "-0.001", "5.001"],
        ];
        assert_eq!(ends.len(), RANGES.len());
        for ((.., printed, names), [low, high, under, over]) in RANGES.iter().zip(ends) {
            for name in *names {
                for value in [low, high] {
                    assert_eq!(cvar_refusal(name, value), None, "{name} {value}");
                }
                for value in [under, over] {
                    assert_eq!(
                        cvar_refusal(name, value),
                        Some(format!("Value out of range ({printed})")),
                        "{name} {value}"
                    );
                }
            }
        }
        for value in ["0", "3", "3.9", "-0", "abc"] {
            assert_eq!(cvar_refusal("weatherDensity", value), None, "{value}");
        }
        for value in ["4", "-1"] {
            assert_eq!(
                cvar_refusal("WEATHERDENSITY", value).as_deref(),
                Some("Value out of range (0 - 3)"),
                "{value}"
            );
        }
    }

    /// A refused `SetCVar` or `ConsoleExec` leaves `GetCVar` at the old value inside the same chunk,
    /// and `SetCVar` still fires its `CVAR_UPDATE` with the refused value (`0x514cd7`).
    #[test]
    fn a_refused_write_keeps_the_old_value_in_the_mirror() {
        let s = UiScript::new().unwrap();
        s.register_cvars([("cameraDistanceMax", "15.0")]);
        let got: String = s
            .eval(
                r#"
                local seen = "none"
                local f = CreateFrame("Frame")
                f:RegisterEvent("CVAR_UPDATE")
                f:SetScript("OnEvent", function(_, _, token, value)
                    seen = token .. "=" .. value .. ":" .. GetCVar("cameraDistanceMax")
                end)
                SetCVar("cameraDistanceMax", 100, "MAX")
                local set = GetCVar("cameraDistanceMax")
                ConsoleExec("cameraDistanceMax 100")
                return set .. " " .. GetCVar("cameraDistanceMax") .. " " .. seen
                "#,
            )
            .unwrap();
        assert_eq!(got, "15.0 15.0 MAX=100:15.0");
    }
}
