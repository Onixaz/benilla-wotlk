//! A unit's selection ring (`0x720330`) on the shipped creature tables, against the radius measured
//! on a picture of the reference where there is one.

use benilla_formats::{load_creature_catalog, open_chain, ring_radius};

#[test]
fn rings_on_the_shipped_displays() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = open_chain(&data).expect("open chain");
    let creatures = load_creature_catalog(&mut chain).expect("creature tables");
    let ring = |display: u32| {
        let scale = creatures.unit_model_scale(display, None, false);
        ring_radius(creatures.unit_box(Some(display), None), scale)
    };

    // (unit, display, radius in yards). The first four are measured, at scale 1.
    let cases = [
        ("chicken", 304, 0.572_f32),
        ("human female", 50, 0.731),
        ("human male", 49, 0.841),
        ("horse", 65, 1.295),
        // Scale 2.5: 1.58 times as wide with the scale outside the root.
        ("Heroic Training Dummy", 27510, 1.589),
        ("the Lich King, scale 5", 22217, 3.254),
        // A half diagonal past 5 yd.
        ("kodo", 179, 2.449),
        ("Ragnaros", 11121, 10.0),
        // Its corners are swapped, and its model's own Stand box is no box.
        ("invisible stalker, scale 2.25", 15294, 1.784),
    ];
    for (unit, display, radius) in cases {
        let got = ring(display);
        assert!(
            (got - radius).abs() < 0.01,
            "{unit}: {got:.4}, not {radius}"
        );
    }
}
