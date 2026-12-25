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

/// The sort key marks the other case: the giant clam's shine is additive over an opaque shell, so
/// at full alpha 12340 draws it with the shell, in the opaque list (`0x821f52`-`0x821f68`).
#[test]
fn a_layer_over_a_solid_base_is_marked_for_the_solid_list() {
    let data = wow_data_or_skip!();
    let chain = benilla_formats::open_chain(&data).expect("open chain");
    let marks = |path: &str| -> Vec<(u16, bool, bool)> {
        let model = benilla_formats::read_m2(&chain, path).expect("the model");
        benilla_formats::parse_m2_render_submeshes(&model, "", &[])
            .expect("submeshes")
            .iter()
            .filter_map(|s| s.sort.map(|k| (k.index, s.additive, k.over_solid)))
            .collect()
    };
    assert_eq!(
        marks(r"World\Generic\ActiveDoodads\Clam\GiantClamActive.m2"),
        [(0, false, true), (1, false, true), (2, true, true)]
    );
    let windows =
        r"World\EXPANSION01\DOODADS\TEMPESTKEEP\ACTIVEDOODADS\Raid_Windows\TK_Raid_Windows_Tall.m2";
    assert!(marks(windows).iter().all(|&(.., over_solid)| !over_solid));
}
