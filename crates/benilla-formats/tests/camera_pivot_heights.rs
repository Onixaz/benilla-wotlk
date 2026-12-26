//! What lowers and raises the point the camera turns around, off 3.3.5a's models: the routine at
//! `0x604e00` takes the boxes of a unit's Stand and of the animation of its stand state, and the
//! seat of a mount.

use benilla_formats::{load_m2_bounds, open_chain};

#[test]
fn a_body_s_poses_and_a_mount_s_seat_give_the_pivot_s_heights() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = open_chain(&data).expect("open chain");
    let mut bounds = |path: &str| {
        load_m2_bounds(&mut chain, path).unwrap_or_else(|e| panic!("bounds {path}: {e}"))
    };
    let near = |got: f32, want: f32, what: &str| {
        assert!((got - want).abs() < 1e-4, "{what}: {got} is not {want}");
    };

    // Dead falls back to Death; the chairs lift a gnome.
    for (path, neck, swim, mount, states) in [
        (
            "Character\\Human\\Male\\HumanMale.mdx",
            1.80305,
            0.44487,
            0.97983,
            [
                0.0, 1.03695, 0.0, 1.69082, 0.63479, 0.53586, 0.30528, 0.14126, 0.74555,
            ],
        ),
        (
            "Character\\Gnome\\Male\\GnomeMale.mdx",
            0.77965,
            0.13597,
            0.21858,
            [
                0.0, 0.27287, 0.0, 0.98284, -0.0719, -0.16517, -0.35528, 0.97425, 0.2434,
            ],
        ),
    ] {
        let b = bounds(path);
        near(b.pivot_z.expect("a neck"), neck, path);
        near(b.swim_pivot_drop, swim, path);
        near(b.mount_pivot_drop, mount, path);
        for (state, want) in states.into_iter().enumerate() {
            near(
                b.stand_state_pivot_drops[state],
                want,
                &format!("{path}, state {state}"),
            );
        }
    }
    // An orc swims higher than it stands.
    near(
        bounds("Character\\Orc\\Male\\OrcMale.mdx").swim_pivot_drop,
        -0.13464,
        "an orc",
    );

    let horse = bounds("Creature\\RidingHorse\\RidingHorse.mdx");
    near(horse.seat_z.expect("a seat"), 1.86572, "a horse");
    near(horse.fly_seat_drop, 0.0, "a horse in flight");
    let gryphon = bounds("Creature\\Gryphon\\Gryphon.mdx");
    near(gryphon.seat_z.expect("a seat"), 1.56762, "a gryphon");
    near(gryphon.fly_seat_drop, 2.48532, "a gryphon in flight");
}
