//! The camera's tuning rows, which its CVar registration (`0x5fd910`) composes in three loops per
//! follow style: `cameraSmooth<style><state><param>` (`0x5fde21`),
//! `cameraSmoothViewData<style><field><param>` (`0x5fdec1`) and
//! `cameraTerrainTilt<style><state><param>` (`0x5fdf61`), all flags 0x10 (per account, category 5).
//! The names and the default strings are the binary's own tables. The follow rig reads the two
//! smoothing families ([`SmoothRows`]); the terrain-tilt rows have no host reader.

use std::sync::LazyLock;

use super::table::{same, Registered};

/// The follow styles (`0xad1b94`), the order the loops index them.
const STYLES: [&str; 5] = ["Never", "Smart", "Always", "Spline", "Smarter"];
/// The movement states the smoothing rows split by (`0xad1c10`).
const SMOOTH_STATES: [&str; 7] = ["Idle", "Stop", "Track", "Move", "Strafe", "Turn", "Fear"];
/// Each smoothing row's two parameters (`0xad1c08`).
const SMOOTH_PARAMS: [&str; 2] = ["Delay", "Factor"];
/// The view fields (`0xad1b74`), shared with the saved views' names.
const VIEW_DATA: [&str; 3] = ["Distance", "Pitch", "Yaw"];
/// The movement states the terrain-tilt rows split by (`0xad1dc0`).
const TILT_STATES: [&str; 10] = [
    "Fall", "Fear", "Idle", "Jump", "Move", "Strafe", "Swim", "Taxi", "Track", "Turn",
];
/// Each terrain-tilt row's three parameters (`0xad1de8`).
const TILT_PARAMS: [&str; 3] = ["Absorb", "Delay", "Factor"];

/// `[style][state][param]` (`0xad1c30`).
const SMOOTH_STATE_DEFAULTS: [[[&str; 2]; 7]; 5] = [
    [
        ["0.0", "0.0"],
        ["0.0", "0.0"],
        ["0.0", "0.0"],
        ["0.0", "0.0"],
        ["0.0", "0.0"],
        ["0.0", "0.0"],
        ["0.0", "0.0"],
    ],
    [
        ["0.0", "0.0"],
        ["0.0", "0.0"],
        ["0.4", "10.0"],
        ["0.0", "1.0"],
        ["0.0", "1.0"],
        ["0.0", "1.0"],
        ["0.4", "10.0"],
    ],
    [
        ["0.0", "1.0"],
        ["0.0", "1.0"],
        ["0.0", "1.0"],
        ["0.0", "1.0"],
        ["0.0", "1.0"],
        ["0.0", "1.0"],
        ["0.0", "1.0"],
    ],
    [
        ["0.0", "4.0"],
        ["0.0", "4.0"],
        ["0.0", "4.0"],
        ["0.0", "1.0"],
        ["0.0", "1.0"],
        ["0.0", "1.0"],
        ["0.0", "4.0"],
    ],
    [
        ["0.0", "0.0"],
        ["0.0", "0.0"],
        ["0.4", "10.0"],
        ["0.0", "1.0"],
        ["0.0", "1.0"],
        ["0.0", "1.0"],
        ["0.4", "10.0"],
    ],
];
/// `[style][field][param]` (`0xad1d48`).
const SMOOTH_VIEW_DATA_DEFAULTS: [[[&str; 2]; 3]; 5] = [
    [["0.0", "0.0"], ["0.0", "0.0"], ["0.0", "0.0"]],
    [["0.0", "0.0"], ["0.0", "0.0"], ["0.0", "1.0"]],
    [["0.0", "0.0"], ["0.0", "1.0"], ["0.0", "1.0"]],
    [["0.0", "0.0"], ["0.0", "1.0"], ["0.0", "1.0"]],
    [["0.0", "0.0"], ["0.0", "1.0"], ["0.0", "1.0"]],
];
/// `[style][state][param]` (`0xad1df8`).
const TILT_DEFAULTS: [[[&str; 3]; 10]; 5] = [
    [
        ["0.0", "0.0", "-1.0"],
        ["0.0", "0.0", "-1.0"],
        ["0.0", "0.0", "-1.0"],
        ["0.0", "0.0", "-1.0"],
        ["0.0", "0.0", "-1.0"],
        ["0.0", "0.0", "-1.0"],
        ["0.0", "0.0", "-1.0"],
        ["0.0", "0.0", "-1.0"],
        ["0.0", "0.0", "-1.0"],
        ["0.0", "0.0", "-1.0"],
    ],
    [
        ["1.0", "0.0", "0.75"],
        ["1.0", "0.0", "1.0"],
        ["0.0", "0.0", "-1.0"],
        ["0.0", "0.0", "-1.0"],
        ["1.0", "0.0", "1.0"],
        ["1.0", "0.0", "1.0"],
        ["0.0", "0.0", "1.0"],
        ["0.0", "0.0", "1.0"],
        ["1.0", "0.0", "1.0"],
        ["1.0", "0.0", "1.0"],
    ],
    [
        ["1.0", "0.0", "0.75"],
        ["1.0", "0.0", "1.0"],
        ["1.0", "0.0", "1.0"],
        ["0.0", "0.0", "-1.0"],
        ["1.0", "0.0", "1.0"],
        ["1.0", "0.0", "1.0"],
        ["0.0", "0.0", "1.0"],
        ["0.0", "0.0", "1.0"],
        ["1.0", "0.0", "1.0"],
        ["1.0", "0.0", "1.0"],
    ],
    [
        ["1.0", "0.0", "0.75"],
        ["1.0", "0.0", "1.0"],
        ["0.0", "0.0", "-1.0"],
        ["0.0", "0.0", "-1.0"],
        ["1.0", "0.0", "1.0"],
        ["1.0", "0.0", "1.0"],
        ["0.0", "0.0", "1.0"],
        ["0.0", "0.0", "1.0"],
        ["1.0", "0.0", "1.0"],
        ["1.0", "0.0", "1.0"],
    ],
    [
        ["1.0", "0.0", "0.75"],
        ["1.0", "0.0", "1.0"],
        ["0.0", "0.0", "-1.0"],
        ["0.0", "0.0", "-1.0"],
        ["1.0", "0.0", "1.0"],
        ["1.0", "0.0", "1.0"],
        ["0.0", "0.0", "1.0"],
        ["0.0", "0.0", "1.0"],
        ["1.0", "0.0", "1.0"],
        ["1.0", "0.0", "1.0"],
    ],
];

/// A smoothing row's `[delay, factor]`.
type Smooth = [f32; 2];

/// The two smoothing families as the follow reads them (`0x602760`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct SmoothRows {
    /// `cameraSmooth<style><state>`, in [`SMOOTH_STATES`] order.
    pub(crate) state: [[Smooth; 7]; 5],
    /// `cameraSmoothViewData<style><field>`, in [`VIEW_DATA`] order.
    pub(crate) view: [[Smooth; 3]; 5],
}

impl Default for SmoothRows {
    fn default() -> Self {
        let parse = |row: [&str; 2]| {
            row.map(|v| {
                v.parse::<f32>()
                    .expect("the reference's default strings are floats")
            })
        };
        Self {
            state: SMOOTH_STATE_DEFAULTS.map(|style| style.map(parse)),
            view: SMOOTH_VIEW_DATA_DEFAULTS.map(|style| style.map(parse)),
        }
    }
}

impl SmoothRows {
    /// Take a `SetCVar` of a smoothing row, by its name in any case; any other name is left alone.
    pub(crate) fn set(&mut self, name: &str, value: f32) {
        let Some(rest) = name
            .to_ascii_lowercase()
            .strip_prefix("camerasmooth")
            .map(String::from)
        else {
            return;
        };
        let (view, rest) = match rest.strip_prefix("viewdata") {
            Some(rest) => (true, rest),
            None => (false, rest.as_str()),
        };
        let fields: &[&str] = if view { &VIEW_DATA } else { &SMOOTH_STATES };
        for (s, style) in STYLES.iter().enumerate() {
            for (f, field) in fields.iter().enumerate() {
                for (p, param) in SMOOTH_PARAMS.iter().enumerate() {
                    if rest.eq_ignore_ascii_case(&format!("{style}{field}{param}")) {
                        let row = if view {
                            &mut self.view[s][f]
                        } else {
                            &mut self.state[s][f]
                        };
                        row[p] = value;
                    }
                }
            }
        }
    }
}

/// The 250 rows in the reference's own registration order.
pub(super) static ROWS: LazyLock<Vec<Registered>> = LazyLock::new(|| {
    let row = |name: String, default: &'static str| {
        same(Box::leak(name.into_boxed_str()), default).per_account()
    };
    let mut rows = Vec::with_capacity(250);
    for (s, style) in STYLES.iter().enumerate() {
        for (t, state) in SMOOTH_STATES.iter().enumerate() {
            for (p, param) in SMOOTH_PARAMS.iter().enumerate() {
                let name = format!("cameraSmooth{style}{state}{param}");
                rows.push(row(name, SMOOTH_STATE_DEFAULTS[s][t][p]));
            }
        }
        for (f, field) in VIEW_DATA.iter().enumerate() {
            for (p, param) in SMOOTH_PARAMS.iter().enumerate() {
                let name = format!("cameraSmoothViewData{style}{field}{param}");
                rows.push(row(name, SMOOTH_VIEW_DATA_DEFAULTS[s][f][p]));
            }
        }
        for (t, state) in TILT_STATES.iter().enumerate() {
            for (p, param) in TILT_PARAMS.iter().enumerate() {
                let name = format!("cameraTerrainTilt{style}{state}{param}");
                rows.push(row(name, TILT_DEFAULTS[s][t][p]));
            }
        }
    }
    rows
});

#[cfg(test)]
mod tests {
    use super::super::table::Scope;
    use super::ROWS;

    /// Five styles of 7 × 2 smoothing, 3 × 2 view-data and 10 × 3 tilt rows, composed in the
    /// loops' own order (style, then state or field, then parameter).
    #[test]
    fn the_three_loops_compose_250_rows_per_account() {
        assert_eq!(ROWS.len(), 5 * (7 * 2 + 3 * 2 + 10 * 3));
        assert!(ROWS.iter().all(|r| r.scope == Scope::Account && !r.hidden));
        let default = |name: &str| ROWS.iter().find(|r| r.name == name).map(|r| r.default);
        assert_eq!(ROWS[0].name, "cameraSmoothNeverIdleDelay");
        assert_eq!(ROWS[249].name, "cameraTerrainTiltSmarterTurnFactor");
        assert_eq!(default("cameraSmoothSmartTrackDelay"), Some("0.4"));
        assert_eq!(default("cameraSmoothViewDataAlwaysYawFactor"), Some("1.0"));
        assert_eq!(default("cameraTerrainTiltSmarterIdleFactor"), Some("-1.0"));
    }
}
