//! A two-stage combiner whose stage 1 is a creature skin slot. Svala's Val'kyr form
//! (`Creature\ValkierDark`, display 26096) draws its body as one alpha-blended batch whose shader
//! word picks `Mod_Add` (`0x836980`, `0x836600`) on the Monster1 skin in both stages. 12340 fetches
//! every stage from the instance's filled texture array (`0x81f450`), so stage 1 must report the
//! slot for the spawn to fill, as stage 0 does; an empty stage binds white and the body is opaque.

use benilla_formats::{open_chain, parse_m2_render_submeshes, read_m2, CombinerOp, CombinerShader};

const MODEL: &str = "Creature\\ValkierDark\\ValkierDark.m2";

#[test]
fn a_valkyr_bodys_second_stage_reports_its_skin_slot() {
    let data = benilla_formats::wow_data_or_skip!();
    let chain = open_chain(&data).expect("open the patch chain");
    let bytes = read_m2(&chain, MODEL).expect("read ValkierDark");

    // Loaded skin-less, as a model shared by its displays is: both stages wait on slot 0.
    let subs = parse_m2_render_submeshes(&bytes, "", &[]).expect("parse ValkierDark");
    let body: Vec<_> = subs
        .iter()
        .filter(|s| {
            s.combiner
                .as_ref()
                .is_some_and(|c| c.shader == CombinerShader::Two(CombinerOp::Mod, CombinerOp::Add))
        })
        .collect();
    assert_eq!(body.len(), 1, "one Mod_Add batch, the body");
    let (body, c) = (body[0], body[0].combiner.as_ref().unwrap());
    assert_eq!(body.skin_slot, Some(0), "stage 0 is the Monster1 skin");
    assert!(
        !c.stage1_env,
        "stage 1 reads the second UV set (Diffuse_T1_T2)"
    );
    assert_eq!(c.texture2, None, "no variation at load");
    assert_eq!(c.skin_slot2, Some(0), "stage 1 is the Monster1 skin too");

    // With the display's variations the load resolves both stages to the same texture.
    let skins = [
        Some("ValkierFemaleSkinBlack".to_owned()),
        Some("ValkierFemaleHairBlack".to_owned()),
        Some("ValkierWingBlack".to_owned()),
    ];
    let subs = parse_m2_render_submeshes(&bytes, "Creature\\ValkierDark", &skins)
        .expect("parse ValkierDark with skins");
    let body = subs
        .iter()
        .find(|s| {
            s.combiner
                .as_ref()
                .is_some_and(|c| c.shader == CombinerShader::Two(CombinerOp::Mod, CombinerOp::Add))
        })
        .expect("the body batch");
    let skin = "Creature\\ValkierDark\\ValkierFemaleSkinBlack.blp";
    assert_eq!(body.texture.as_deref(), Some(skin));
    assert_eq!(
        body.combiner.as_ref().unwrap().texture2.as_deref(),
        Some(skin)
    );
}
