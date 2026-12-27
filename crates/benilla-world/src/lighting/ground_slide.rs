//! The slide of the ground layers with MCLY flag `0x40`: one offset for each of eight directions,
//! which 12340 advances once a frame (`0x783284`) and the draw divides by a layer's speed
//! (`0x7d2ea5`).

/// The eight directions as map `[x north, y west]` (`0xadee78`), by MCLY bits 0 to 2. A layer's
/// coordinate offset is this, so its picture moves the other way: 0 moves north, 2 east.
const DIRECTIONS: [[f32; 2]; 8] = [
    [-1.0, 0.0],
    [-1.0, 1.0],
    [0.0, 1.0],
    [1.0, 1.0],
    [1.0, 0.0],
    [1.0, -1.0],
    [0.0, -1.0],
    [-1.0, -1.0],
];

/// An offset that grows to this is set back to 0 (`0x9e8dd8`, `0x7832bd`): no whole number of
/// repeats at any speed, so 12340's picture jumps there, about once a minute.
const FORWARD_LIMIT: f32 = 64.0;

/// 12340 lets an offset that falls run on without a limit. Deviation: it goes back by this here, to
/// keep its precision. At each of the eight speeds this is a whole number of repeats, 3 at the
/// slowest, so nothing shows.
const BACKWARD_PERIOD: f32 = 368.64;

/// Texture repeats for one unit of offset at speed 1: 0.125 (`0x9e8cb8`) over 0.24 cells a yard
/// (`0xd25488`).
const REPEATS: f32 = 0.125 / 0.24;

/// The offsets of the eight directions, in seconds along each map axis. They start with the client
/// and run on over a change of map: 12340 zeroes them at its start alone (`0x78100d`).
#[derive(Default)]
pub(super) struct GroundSlide([[f32; 2]; 8]);

impl GroundSlide {
    /// One frame of `dt` seconds. Deviation: Bevy counts a frame as 0.25 s at most and 12340 counts
    /// it whole, so after a longer one the pattern lies elsewhere than there; it moves on the same.
    pub(super) fn advance(&mut self, dt: f32) {
        for (offset, direction) in self.0.iter_mut().zip(DIRECTIONS) {
            for (o, d) in offset.iter_mut().zip(direction) {
                *o += d * dt;
                if *o >= FORWARD_LIMIT {
                    *o = 0.0;
                } else if *o <= -BACKWARD_PERIOD {
                    *o += BACKWARD_PERIOD;
                }
            }
        }
    }

    /// The shared light's four rows: for each direction in turn, what a layer of speed 1 adds to its
    /// texture coordinates. `u` runs east and `v` south, against the map's axes (`Terrain.bls`:
    /// `-0.24 × [y, x] - offset.yx`).
    pub(super) fn rows(&self) -> [[f32; 4]; 4] {
        std::array::from_fn(|row| {
            let [a, b] = [self.0[2 * row], self.0[2 * row + 1]];
            [a[1], a[0], b[1], b[0]].map(|o| -o * REPEATS)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 12340's divisors by MCLY bits 3 to 5 (`0xaf14f8`).
    const SPEEDS: [f32; 8] = [64.0, 48.0, 32.0, 16.0, 8.0, 4.0, 2.0, 1.0];

    /// Yards a ground texture spans: a cell, a chunk's eighth.
    const REPEAT_YD: f32 = 533.333_3 / 16.0 / 8.0;

    /// The texture coordinates direction `dir` adds at speed 1.
    fn offset(slide: &GroundSlide, dir: usize) -> [f32; 2] {
        let row = slide.rows()[dir / 2];
        [row[2 * (dir % 2)], row[2 * (dir % 2) + 1]]
    }

    fn after(seconds: f32) -> GroundSlide {
        let mut slide = GroundSlide::default();
        slide.advance(seconds);
        slide
    }

    /// Bits 0 to 2 name the way the picture moves, clockwise from north. A coordinate that shrinks
    /// moves the picture along its axis: `u` east, `v` south.
    #[test]
    fn a_layer_slides_the_way_its_flags_name() {
        let slide = after(1.0);
        let moves: [[i32; 2]; 8] = std::array::from_fn(|dir| {
            let [u, v] = offset(&slide, dir);
            // [north, east]
            let sign = |x: f32| i32::from(x > 0.0) - i32::from(x < 0.0);
            [sign(v), sign(-u)]
        });
        assert_eq!(
            moves,
            [
                [1, 0],   // north
                [1, 1],   // north-east
                [0, 1],   // east
                [-1, 1],  // south-east
                [-1, 0],  // south
                [-1, -1], // south-west
                [0, -1],  // west
                [1, -1],  // north-west
            ]
        );
    }

    /// Straight on, the fastest layer goes 2.1701 yd a second and the slowest 0.0339; a diagonal
    /// one goes that along both axes.
    #[test]
    fn a_layer_slides_at_12340s_speed() {
        let slide = after(1.0);
        for (speed, want) in SPEEDS.iter().zip([
            0.033_908, 0.045_211, 0.067_817, 0.135_634, 0.271_267, 0.542_535, 1.085_069, 2.170_139,
        ]) {
            let north = offset(&slide, 0)[1] / speed * REPEAT_YD;
            assert!((north - want).abs() < 1e-5, "{north} is not {want}");
            let [u, v] = offset(&slide, 1).map(|o| (o / speed * REPEAT_YD).abs());
            assert!((u - want).abs() < 1e-5 && (v - want).abs() < 1e-5);
        }
    }

    /// An offset that grows is 0 again at 64 s, and one that falls is not touched there: a
    /// north-east layer (1) jumps along one axis alone.
    #[test]
    fn a_growing_offset_starts_again_at_64_seconds() {
        let mut slide = after(63.5);
        let north = |s: &GroundSlide| offset(s, 0)[1];
        let south = |s: &GroundSlide| offset(s, 4)[1];
        assert!((south(&slide) + 33.072_918).abs() < 1e-3);
        slide.advance(0.5);
        assert_eq!(south(&slide), 0.0, "64 itself is over the limit");
        assert!((north(&slide) - 33.333_332).abs() < 1e-3);
        let [u, v] = offset(&slide, 1);
        assert_eq!(u, 0.0);
        assert!((v - 33.333_332).abs() < 1e-3);
        slide.advance(0.5);
        assert!((south(&slide) + 0.260_417).abs() < 1e-4);
        assert!((north(&slide) - 33.593_75).abs() < 1e-3);
    }

    /// Where a falling offset goes back, the picture stands as if it had run on, at every speed.
    #[test]
    fn a_falling_offset_goes_back_unseen() {
        let mut slide = GroundSlide::default();
        let mut seconds = 0.0f64;
        while seconds < 400.0 {
            slide.advance(0.25);
            seconds += 0.25;
        }
        let v = f64::from(offset(&slide, 0)[1]);
        assert!(v < 20.0, "it went back: {v}");
        for speed in SPEEDS.map(f64::from) {
            let ran_on = seconds * 0.125 / 0.24 / speed;
            let apart = v / speed - ran_on;
            assert!((apart - apart.round()).abs() < 1e-3, "speed {speed}");
        }
    }

    /// `terrain.wgsl` divides by 12340's table and reads the rows where they are packed.
    #[test]
    fn the_ground_shader_has_the_speeds() {
        let src = include_str!("../../../benilla-assets/src/shaders/terrain.wgsl");
        assert!(src.contains(
            "const SLIDE_SPEEDS = array<f32, 8>(64.0, 48.0, 32.0, 16.0, 8.0, 4.0, 2.0, 1.0);"
        ));
        assert!(src.contains("slide: array<vec4<f32>, 4>, // rows 6-9"));
    }
}
