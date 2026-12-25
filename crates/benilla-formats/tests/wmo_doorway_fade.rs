//! The doorway fade of 12340 (`0x7d78c0`) on stock groups: the MOCV of a group's TRANS vertices goes
//! toward white near a portal to the outdoors, and the alpha says by how much. The expected bytes are
//! the rule's, worked out from the group files by a separate script.

use std::io::Cursor;

use benilla_formats::{
    parse_wmo_root, wmo_group_fixed_colors, wmo_group_footprint_tris, wmo_group_raw_colors,
    wmo_group_submeshes, Chain, WmoBatchClass, WmoRoot,
};
use benilla_wmo::{parse_wmo, ParsedWmo};

/// A group's file and its root.
fn read_group(reader: &Chain, stem: &str, gi: u32) -> (Vec<u8>, WmoRoot) {
    let root = reader.read(&format!("{stem}.wmo")).expect("read root");
    let group = reader
        .read(&format!("{stem}_{gi:03}.wmo"))
        .expect("read group");
    (group, parse_wmo_root(&root).expect("parse root"))
}

/// The drawn MOCV of the vertices in `want`, BGRA: the alpha exact, a colour byte within one.
fn assert_drawn(reader: &Chain, stem: &str, gi: u32, want: &[(usize, [u8; 4])]) {
    let (gbytes, root) = read_group(reader, stem, gi);
    let drawn = wmo_group_fixed_colors(&gbytes, &root).expect("MOCV");
    for &(i, bgra) in want {
        assert!(
            drawn[i].iter().zip(bgra).all(|(&g, w)| g.abs_diff(w) <= 1) && drawn[i][3] == bgra[3],
            "g{gi:03} v{i}: {:?}, want {bgra:?}",
            drawn[i]
        );
    }
}

const GOLDSHIRE_INN: &str = "World\\wmo\\Azeroth\\Buildings\\GoldshireInn\\GoldshireInn";

/// The Goldshire inn's entrance runs 6.3 yards from the door to the taproom. Its vertices fade by
/// their distance to the door, whatever alpha they were authored with, and within a yard of the
/// taproom, authored alpha or not, they don't.
#[test]
fn the_goldshire_inns_entrance_fades_from_its_door_to_its_taproom() {
    let data = benilla_formats::wow_data_or_skip!();
    let reader = Chain::open(&data).expect("open the patch chain");
    let want = [
        (12, [254, 254, 254, 255]), // at the door, authored (15, 17, 20, 0)
        (69, [225, 225, 226, 165]), // 2.4 yd in
        (3, [151, 160, 163, 74]),   // 4.7 yd in
        (58, [93, 111, 119, 0]),    // 0.8 yd from the taproom, authored alpha 44
        (4, [67, 85, 93, 0]),       // in its doorway, authored alpha 13
    ];
    assert_drawn(&reader, GOLDSHIRE_INN, 0, &want);
}

/// The Scarlet Monastery's cloister (group 18) opens on its court by four portals, one a side. What
/// lies beyond a portal's plane, straight across the court from it, takes all of the outdoors. The
/// floor doesn't: it lies level with the sills, on the outline's lower edge.
#[test]
fn a_cloister_fades_from_across_its_court() {
    let data = benilla_formats::wow_data_or_skip!();
    let reader = Chain::open(&data).expect("open the patch chain");
    let stem = "World\\wmo\\Dungeon\\Monestary\\Scarlet_Monestary_Interior";
    let want = [
        (0, [254, 254, 254, 255]), // authored (36, 49, 54, 0)
        (1413, [54, 67, 69, 0]),   // the floor, as authored
    ];
    assert_drawn(&reader, stem, 18, &want);
}

/// The light a unit samples from the floor is what the floor draws: 12340 keeps one MOCV, halved by
/// the fix-up (`0x7d7380`) and faded toward 127, which the sampler (`0x7c7fe0`) and Mod2x both double.
#[test]
fn the_sampled_colors_are_half_the_drawn_ones() {
    let data = benilla_formats::wow_data_or_skip!();
    let reader = Chain::open(&data).expect("open the patch chain");
    let (gbytes, root) = read_group(&reader, GOLDSHIRE_INN, 0);
    let drawn = wmo_group_fixed_colors(&gbytes, &root).expect("MOCV");
    let sampled = wmo_group_footprint_tris(&gbytes, &root).expect("an interior group with MOCV");
    let trans_end = trans_vertex_end(&gbytes);
    assert_eq!(trans_end, 70);
    for (i, (d, s)) in drawn.iter().zip(&sampled.mocv).enumerate().take(trans_end) {
        let doubled = [s[2], s[1], s[0]].map(|c| 2 * u16::from(c));
        assert!(
            doubled
                .iter()
                .zip(d)
                .all(|(s, &d)| s.abs_diff(u16::from(d)) <= 2),
            "v{i}: drawn {d:?}, sampled {s:?}"
        );
        assert_eq!(d[3], s[3], "v{i}: the alpha is the fade in both");
    }
}

/// An INT batch lifts its colour by the alpha, which the fix-up has folded in past the TRANS end
/// alone. The Orgrimmar barracks' INT batches index TRANS vertices too: those don't glow.
#[test]
fn an_int_batch_does_not_glow_by_a_trans_vertex_alpha() {
    let data = benilla_formats::wow_data_or_skip!();
    let reader = Chain::open(&data).expect("open the patch chain");
    let stem = "World\\wmo\\Kalimdor\\Ogrimmar\\KL_PvPBarracks";
    let (gbytes, root) = read_group(&reader, stem, 1);
    let ParsedWmo::Group(group) = parse_wmo(&mut Cursor::new(&gbytes[..])).expect("parse group")
    else {
        panic!("not a group");
    };
    let raw = wmo_group_raw_colors(&gbytes).expect("MOCV");
    let trans_end = trans_vertex_end(&gbytes);
    let subs = wmo_group_submeshes(&gbytes, &root).expect("submeshes");
    assert_eq!(subs.len(), group.render_batches.len());
    let (mut shared, mut own) = (0, 0);
    for (sub, batch) in subs.iter().zip(&group.render_batches) {
        if sub.wmo_batch != Some(WmoBatchClass::Int) {
            continue;
        }
        let start = batch.start_index as usize;
        let globals = &group.vertex_indices[start..start + usize::from(batch.count)];
        for (&local, &g) in sub.indices.iter().zip(globals) {
            let (alpha, authored) = (sub.vertex_colors[local as usize][3], raw[usize::from(g)][3]);
            if usize::from(g) < trans_end {
                assert_eq!(alpha, 0.0, "v{g}");
                shared += usize::from(authored > 0);
            } else {
                assert_eq!(alpha, f32::from(authored) / 255.0, "v{g}");
                own += usize::from(authored > 0);
            }
        }
    }
    assert!(shared > 0 && own > 0, "{shared} shared, {own} own");
}

/// Dire Maul's five entrance corridors author their walkway at MOCV `(10, 10, 40)`, alpha 0, which
/// the interior TRANS lighting renders near-black; its corners sit in the doorway portals, so the
/// fade takes them white, 254 at most: twice the 127 of `0xa40594`.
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
        let raw = wmo_group_raw_colors(&gbytes).expect("MOCV");
        let fixed = wmo_group_fixed_colors(&gbytes, &root).expect("MOCV");

        let dark = raw.iter().filter(|c| **c == [40, 10, 10, 0]).count();
        assert!(
            dark >= 4,
            "g{gi:03} should author its walkway quad at BGRA (40,10,10,0); found {dark} such slots"
        );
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
    let raw = wmo_group_raw_colors(&gbytes).expect("MOCV");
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
