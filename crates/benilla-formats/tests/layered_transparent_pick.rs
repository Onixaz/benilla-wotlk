//! A layered batch's transparent pick reads its base material, `materialLayer` entries below its
//! own (`0x821f32`-`0x821f47`), and a base blending above AlphaKey is transparent at every alpha
//! (`0x821f4c`-`0x821f68`).

use benilla_formats::wow_data_or_skip;
use benilla_formats::ModelBlend;

#[test]
fn a_layered_batch_takes_its_base_materials_transparent_pick() {
    let data = wow_data_or_skip!();
    let chain = benilla_formats::open_chain(&data).expect("open chain");
    // TK_Raid_Windows_Tall: its window panes are AlphaKey samples (material 1, layer 1) over an
    // Alpha base (material 0), so the transparent pick takes them at any alpha.
    let model = benilla_formats::read_m2(
        &chain,
        r"World\EXPANSION01\DOODADS\TEMPESTKEEP\ACTIVEDOODADS\Raid_Windows\TK_Raid_Windows_Tall.m2",
    )
    .expect("the raid windows");
    let subs = benilla_formats::parse_m2_render_submeshes(&model, "", &[]).expect("submeshes");
    let by_batch = |i: u16| {
        subs.iter()
            .find(|s| s.sort.is_some_and(|k| k.index == i))
            .unwrap_or_else(|| panic!("batch {i} drawn"))
    };
    for pane in [1, 4] {
        let sub = by_batch(pane);
        assert_eq!(sub.blend, ModelBlend::AlphaTest, "the pane's own material");
        assert!(
            sub.always_transparent,
            "batch {pane}: its Alpha base puts it in the transparent pass"
        );
    }
    assert!(
        by_batch(0).always_transparent,
        "its own material is Alpha, above AlphaKey"
    );
    assert!(
        by_batch(2).always_transparent,
        "its own material is additive, above AlphaKey"
    );
}
