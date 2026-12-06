//! What the mouse trace's two data rules drop, counted over every GameObject and creature model
//! of the install: a model whose sequence authors no bounds radius never enters the hit list
//! while it plays (`0x81cff0`, radius under 2⁻²²), and a batch with a material layer above 0 or
//! batch flag `0x08` is never tested (`0x81daf0`). The counts are the 12340 install's; a parser
//! change that moves one changes what is hoverable.

use std::collections::BTreeSet;

use benilla_formats::{
    load_creature_catalog, load_gameobject_catalog, open_chain, parse_m2_animations,
    parse_m2_render_submeshes, read_m2, Chain,
};

/// The sphere test's zero-radius cutoff (`0x81cff0`).
const UNBOUNDED_RADIUS: f32 = 2.384_185_8e-7;

/// One model set's counts.
#[derive(Debug, PartialEq, Eq)]
struct Census {
    /// Models that read and parse.
    models: usize,
    /// The loader idle (id 0, else the first sequence) is unbounded: never hoverable at rest.
    unbounded_idle: usize,
    /// The idle is bounded and another sequence is not: unhoverable while that one plays.
    unbounded_elsewhere: usize,
    /// Every batch is skipped: no geometry to hit.
    all_batches_skipped: usize,
    /// Some batches are skipped and some are not.
    some_batches_skipped: usize,
}

/// A DBC model path as the chain stores it.
fn m2_path(path: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    let stem = lower
        .strip_suffix(".mdx")
        .or_else(|| lower.strip_suffix(".mdl"))
        .or_else(|| lower.strip_suffix(".m2"))?;
    Some(format!("{stem}.m2"))
}

fn census<'a>(chain: &Chain, paths: impl Iterator<Item = &'a str>) -> Census {
    let paths: BTreeSet<String> = paths.filter_map(m2_path).collect();
    let mut out = Census {
        models: 0,
        unbounded_idle: 0,
        unbounded_elsewhere: 0,
        all_batches_skipped: 0,
        some_batches_skipped: 0,
    };
    for path in &paths {
        let Ok(model) = read_m2(chain, path) else {
            continue;
        };
        out.models += 1;
        let anims = parse_m2_animations(&model);
        let unbounded =
            |a: &benilla_formats::ModelAnimation| a.bounds_radius.abs() < UNBOUNDED_RADIUS;
        let idle = anims.iter().find(|a| a.anim_id == 0).or(anims.first());
        if idle.is_some_and(unbounded) {
            out.unbounded_idle += 1;
        } else if anims.iter().any(unbounded) {
            out.unbounded_elsewhere += 1;
        }
        if let Ok(batches) = parse_m2_render_submeshes(&model, "", &[]) {
            let skipped = batches.iter().filter(|b| b.hit_skip).count();
            if skipped > 0 && skipped == batches.len() {
                out.all_batches_skipped += 1;
            } else if skipped > 0 {
                out.some_batches_skipped += 1;
            }
        }
    }
    out
}

#[test]
fn the_gameobject_models_the_mouse_trace_drops() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = open_chain(&data).expect("open chain");
    let catalog = load_gameobject_catalog(&mut chain).expect("GameObjectDisplayInfo");
    assert_eq!(
        census(&chain, catalog.iter().map(|(_, path)| path)),
        Census {
            models: 3568,
            unbounded_idle: 89,
            unbounded_elsewhere: 37,
            all_batches_skipped: 88,
            some_batches_skipped: 371,
        }
    );
}

#[test]
fn the_creature_models_the_mouse_trace_drops() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = open_chain(&data).expect("open chain");
    let catalog = load_creature_catalog(&mut chain).expect("CreatureModelData");
    assert_eq!(
        census(&chain, catalog.model_paths()),
        Census {
            models: 1114,
            unbounded_idle: 20,
            unbounded_elsewhere: 6,
            all_batches_skipped: 4,
            some_batches_skipped: 213,
        }
    );
}
