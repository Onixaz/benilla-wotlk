//! Utgarde Pinnacle's mirror (GameObject 191745, a door, `Spells\Utgarde_Mirror_FX.m2`), which
//! 3.3.5a never hovers: the Lich King drawn inside it shows no tooltip. Both its batches carry
//! batch flag `0x08`, which the mouse trace skips in every mode (`0x81daf0`); open, it also plays
//! Opened (149), whose unset bounds the sphere test (`0x81cff0`) rejects.

use benilla_formats::{open_chain, parse_m2_animations, parse_m2_render_submeshes};

const MODEL: &str = "Spells\\Utgarde_Mirror_FX.m2";

#[test]
fn the_utgarde_mirrors_batches_are_skipped_by_the_mouse_trace() {
    let data = benilla_formats::wow_data_or_skip!();
    let chain = open_chain(&data).expect("open chain");
    let bytes = benilla_formats::read_m2(&chain, MODEL).expect("read m2");
    let subs = parse_m2_render_submeshes(&bytes, "", &[]).expect("parse the mirror");
    assert_eq!(subs.len(), 2, "two additive batches");
    assert!(subs.iter().all(|s| s.hit_skip), "batch flag 0x08 on both");
    assert!(
        subs.iter().all(|s| !s.hit_test),
        "and so no doodad hit either"
    );
}

#[test]
fn the_utgarde_mirrors_opened_sequence_is_unbounded() {
    let data = benilla_formats::wow_data_or_skip!();
    let chain = open_chain(&data).expect("open chain");
    let bytes = benilla_formats::read_m2(&chain, MODEL).expect("read m2");
    let anims = parse_m2_animations(&bytes);
    let radius = |id: u16| {
        anims
            .iter()
            .find(|a| a.anim_id == id)
            .unwrap_or_else(|| panic!("sequence {id}"))
            .bounds_radius
    };
    assert_eq!(radius(149), 0.0, "Opened authors no sphere");
    for id in [0, 146, 147, 148] {
        assert!(
            radius(id) > 30.0,
            "sequence {id} is bounded: {}",
            radius(id)
        );
    }
}
