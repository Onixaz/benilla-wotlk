//! A WMO group's batches gather the M2 point lights round the group's sphere (`0x7964a0`): the
//! MOGI box's centre and half-diagonal (`0x7ae670`). Stormwind Keep's throne room, a unified
//! interior group, holds `StormwindThrone.m2` and its lamp.

use benilla_formats::{parse_wmo_root, wmo_group_submeshes, wmo_group_submeshes_in, Chain};

const STORMWIND: &str = "World\\wmo\\Azeroth\\Buildings\\Stormwind\\Stormwind";

/// Every batch of a placed group carries its group's MOGI sphere, and only the placed load gives
/// one: the bare group parse knows no index.
#[test]
fn every_batch_of_the_throne_room_carries_its_groups_sphere() {
    let data = benilla_formats::wow_data_or_skip!();
    let reader = Chain::open(&data).expect("open patch chain");
    let root = parse_wmo_root(&reader.read(&format!("{STORMWIND}.wmo")).expect("read root"))
        .expect("parse root");
    // The unified drawer, which lights every batch of an interior group (`0x7a9a66`).
    assert_eq!(root.flags() & 0x2, 0x2);
    for gi in [184usize, 185] {
        let info = root.group_infos()[gi];
        assert!(info.interior, "group {gi} is interior");
        let want = info.light_sphere();
        assert!(want[3] > 0.0, "group {gi} has a size");
        let gbytes = reader
            .read(&format!("{STORMWIND}_{gi:03}.wmo"))
            .expect("read group");
        let subs = wmo_group_submeshes_in(&gbytes, &root, gi).expect("group submeshes");
        assert!(!subs.is_empty(), "group {gi} draws");
        for sub in &subs {
            assert_eq!(sub.wmo_sphere, Some(want), "group {gi}");
        }
        for sub in wmo_group_submeshes(&gbytes, &root).expect("group submeshes") {
            assert_eq!(sub.wmo_sphere, None, "group {gi}");
        }
    }
}
