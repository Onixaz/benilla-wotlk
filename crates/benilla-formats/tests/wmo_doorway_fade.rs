//! The doorway fade: MOCV vertices at a portal whose far side is an exterior group turn
//! `(255, 255, 255, 255)`, interior-to-interior portals whiten nothing, and there is no MOPY alpha
//! pre-pass. A capture of the reference's uploaded MOCV for the Northshire abbey matches the file
//! in all 678 vertices of group 1 and in 496 of 506 in group 3.

use benilla_formats::{parse_wmo_root, wmo_group_fixed_colors, Chain};

/// (slots the fade rewrites, slot count, mean luminance before, after) for one group.
fn fade_census(reader: &Chain, stem: &str, gi: u32) -> (usize, usize, f32, f32) {
    let root_bytes = reader.read(&format!("{stem}.wmo")).expect("read root");
    let root = parse_wmo_root(&root_bytes).expect("parse root");
    let gbytes = reader
        .read(&format!("{stem}_{gi:03}.wmo"))
        .expect("read group");
    let raw = benilla_formats::wmo_group_raw_colors(&gbytes).expect("group carries MOCV");
    let fixed = wmo_group_fixed_colors(&gbytes, &root).expect("group carries MOCV");
    let lum =
        |c: [u8; 4]| 0.299 * f32::from(c[2]) + 0.587 * f32::from(c[1]) + 0.114 * f32::from(c[0]);
    let n = raw.len().max(1) as f32;
    let changed = raw.iter().zip(&fixed).filter(|(a, b)| a != b).count();
    (
        changed,
        raw.len(),
        raw.iter().map(|&c| lum(c)).sum::<f32>() / n,
        fixed.iter().map(|&c| lum(c)).sum::<f32>() / n,
    )
}

#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn abbey_matches_the_reference_capture() {
    let data = benilla_formats::wow_data_or_skip!();
    let reader = Chain::open(&data).expect("open vanilla patch chain");
    let stem = "World\\wmo\\Azeroth\\Buildings\\NSabbey\\NSabbey";

    let (changed, total, _, _) = fade_census(&reader, stem, 1);
    assert_eq!(total, 678, "capture's group 1 upload was 678 vertices");
    assert_eq!(
        changed, 0,
        "group 1's portals all lead to interior neighbours — the capture read it byte-exact"
    );

    let (changed, total, before, after) = fade_census(&reader, stem, 3);
    assert_eq!(total, 506, "capture's group 3 upload was 506 vertices");
    assert_eq!(
        changed, 10,
        "the capture read 496/506 byte-exact — the fade's whole footprint is 10 slots \
         (an infinite-plane distance test rewrites 12; the MOPY pre-pass would rewrite 372)"
    );
    // Those 10 are near-white in the file already (225..254).
    assert!(
        (before - after).abs() < 0.5,
        "abbey g003 mean luminance moved {before} → {after}"
    );
}

/// Dire Maul's five entrance corridors author their walkway at MOCV `(10, 10, 40)`, alpha 0, which
/// the interior TRANS lighting renders near-black; its corners sit in the doorway portals, so the
/// fade takes them white.
#[test]
fn dire_maul_entrance_corridor_floors_are_lit() {
    let data = benilla_formats::wow_data_or_skip!();
    let reader = Chain::open(&data).expect("open vanilla patch chain");
    let stem = "World\\wmo\\Dungeon\\KL_Diremaul\\KL_Diremaul";

    for gi in [12, 14, 17, 27, 31] {
        let root_bytes = reader.read(&format!("{stem}.wmo")).expect("read root");
        let root = parse_wmo_root(&root_bytes).expect("parse root");
        let gbytes = reader
            .read(&format!("{stem}_{gi:03}.wmo"))
            .expect("read group");
        let raw = benilla_formats::wmo_group_raw_colors(&gbytes).expect("MOCV");
        let fixed = wmo_group_fixed_colors(&gbytes, &root).expect("MOCV");

        let dark = raw.iter().filter(|c| **c == [40, 10, 10, 0]).count();
        assert!(
            dark >= 4,
            "g{gi:03} should author its walkway quad at BGRA (40,10,10,0); found {dark} such slots"
        );
        // A corner just off the portal plane takes the partial lerp at t ≈ 0.997 and lands on 254.
        for (i, (r, f)) in raw.iter().zip(&fixed).enumerate() {
            if *r == [40, 10, 10, 0] {
                assert!(
                    f.iter().all(|&c| c >= 250),
                    "g{gi:03} v{i}: the corridor floor must whiten, or it renders black — got {f:?}"
                );
            }
        }
    }
}

/// One past the last TRANS-batch vertex, read from the group file: MOGP `+0x28` TRANS batches,
/// the last one's MOBA `maxIndex` (`+0x14`) plus one.
fn trans_vertex_end(gbytes: &[u8]) -> usize {
    let find = |tag: &[u8; 4], from: usize| {
        gbytes[from..]
            .windows(4)
            .position(|w| w == tag)
            .map(|p| from + p + 8)
    };
    let mogp = find(b"PGOM", 0).expect("MOGP");
    let trans = usize::from(u16::from_le_bytes([
        gbytes[mogp + 0x28],
        gbytes[mogp + 0x29],
    ]));
    let Some(last) = trans.checked_sub(1) else {
        return 0;
    };
    let moba = find(b"ABOM", mogp + 0x44).expect("MOBA") + last * 24;
    usize::from(u16::from_le_bytes([
        gbytes[moba + 0x14],
        gbytes[moba + 0x15],
    ])) + 1
}

/// The Westfall guard tower's root has no MOHD flag, so 12340 fades its doorways, over the
/// TRANS-batch vertices alone (`0x7d78c0`): the top room's hatch to the outside whitens its own
/// frame and leaves the room's interior walls within reach of it as authored.
#[test]
fn the_doorway_fade_leaves_the_interior_vertices_as_authored() {
    let data = benilla_formats::wow_data_or_skip!();
    let reader = Chain::open(&data).expect("open the patch chain");
    let stem = "World\\wmo\\Azeroth\\Buildings\\Westfall_GuardTower\\Westfall_GuardTower";
    let root = parse_wmo_root(&reader.read(&format!("{stem}.wmo")).expect("read root"))
        .expect("parse root");
    let gbytes = reader.read(&format!("{stem}_001.wmo")).expect("read group");
    let raw = benilla_formats::wmo_group_raw_colors(&gbytes).expect("MOCV");
    let fixed = wmo_group_fixed_colors(&gbytes, &root).expect("MOCV");
    let trans_end = trans_vertex_end(&gbytes);
    let changed: Vec<usize> = (0..raw.len()).filter(|&i| raw[i] != fixed[i]).collect();
    assert!(!changed.is_empty(), "the hatch's TRANS frame fades");
    assert!(
        changed.iter().all(|&i| i < trans_end),
        "the fade reached past the TRANS vertices (end {trans_end}): {:?}",
        changed
            .iter()
            .filter(|&&i| i >= trans_end)
            .collect::<Vec<_>>()
    );
}
