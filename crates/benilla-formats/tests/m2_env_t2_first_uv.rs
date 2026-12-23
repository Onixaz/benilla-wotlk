//! A two-stage batch with the sphere map on stage 0 samples stage 1 on the first UV set. The name
//! 12340 builds for it is `Diffuse_Env_T2` (`0x8366c7`), but that shader declares `TEXCOORD0` in
//! every profile's BLS, where `Diffuse_T1_T2` declares both sets.

use benilla_formats::{open_chain, parse_m2_render_submeshes, read_m2};

#[test]
fn ulduars_tram_glass_reads_its_second_texture_on_the_first_uv_set() {
    let data = benilla_formats::wow_data_or_skip!();
    let chain = open_chain(&data).expect("open the patch chain");
    let model = read_m2(
        &chain,
        r"World\Expansion02\Doodads\ULDUAR\UL_TramGlass_01.m2",
    )
    .expect("read the tram glass");
    let subs = parse_m2_render_submeshes(&model, "", &[]).expect("parse the tram glass");
    let env_t2: Vec<_> = subs
        .iter()
        .filter(|s| {
            s.env_map
                && s.combiner
                    .as_ref()
                    .is_some_and(|c| c.shader.two_stages() && !c.stage1_env)
        })
        .collect();
    assert!(
        !env_t2.is_empty(),
        "a sphere-mapped stage 0 under a second texture"
    );
    for s in env_t2 {
        assert_eq!(s.uvs2, s.uvs, "stage 1 takes the first UV set");
    }
}
