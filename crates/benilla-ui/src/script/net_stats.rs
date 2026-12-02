//! `GetNetStats()` (`0x510ac0`): `bandwidthIn, bandwidthOut, latency` for the main bar's latency
//! meter, read from the connection's counters at the call (`0x6320d0`) through the live view: the
//! bytes received and sent since the connection opened over its age, in KB/s, and the mean of the
//! round-trip ring the pong handler fills. With no view, a connection that measured nothing.

use mlua::Lua;

/// The connection's counters as `0x6320d0` reads them under the ping lock.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NetStats {
    /// Bytes received since the connection opened (`0x633354`).
    pub bytes_in: u32,
    /// Bytes sent since the connection opened (`0x632be0`).
    pub bytes_out: u32,
    /// Milliseconds since the connection opened (`0x6320e6`-`0x6320eb`).
    pub age_ms: u32,
    /// The truncating mean of the round trips in the ring, 0 with none (`0x632161`-`0x632187`).
    pub latency_ms: u32,
}

impl NetStats {
    /// The three returns: each byte count times `1/1024` over the age in seconds, then the latency.
    pub fn returns(&self) -> (f64, f64, f64) {
        let seconds = f64::from(self.age_ms) * f64::from(0.001_f32);
        let kb = |bytes: u32| f64::from(bytes) * 0.0009765625 / seconds;
        (
            f64::from(kb(self.bytes_in) as f32),
            f64::from(kb(self.bytes_out) as f32),
            f64::from(self.latency_ms),
        )
    }
}

/// Register the net-stats globals.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    lua.globals().set(
        "GetNetStats",
        lua.create_function(|_, _: mlua::MultiValue| {
            Ok(super::read_live(|l| l.net_stats())
                .flatten()
                .map_or((0.0, 0.0, 0.0), |s| s.returns()))
        })?,
    )
}

#[cfg(test)]
mod tests {
    use super::NetStats;

    /// `0x6320d0`: bytes over seconds in KB, the third return the ring's mean as is.
    #[test]
    fn the_returns_are_kilobytes_per_second_and_the_mean() {
        let s = NetStats {
            bytes_in: 10240,
            bytes_out: 2048,
            age_ms: 2000,
            latency_ms: 42,
        };
        // The age's `0.001` is single precision (`0x632107`), so the KB/s land within an f32 step.
        let (kb_in, kb_out, latency) = s.returns();
        assert!((kb_in - 5.0).abs() < 1e-6, "{kb_in}");
        assert!((kb_out - 1.0).abs() < 1e-6, "{kb_out}");
        assert_eq!(latency, 42.0);
    }
}
