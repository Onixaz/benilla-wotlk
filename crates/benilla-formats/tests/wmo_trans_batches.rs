//! A TRANS batch's two passes on the shipped art: blend 9, then 7, whatever its material's blend
//! (`0x7a9680`, `0x7a9740` unified; `0x7accb7`, `0x7ace1e` classic interior), both with alpha
//! reference 0. 48 stock TRANS batches of these drawers name an alpha-key material, all in interior
//! groups: 41 classic, 7 unified.

use benilla_formats::{parse_wmo_root, wmo_group_submeshes, Chain, ModelBlend, WmoBatchClass};

/// A top-level chunk's payload by its on-disk (reversed) magic.
fn chunk<'a>(bytes: &'a [u8], magic: &[u8; 4]) -> Option<&'a [u8]> {
    let mut at = 0;
    while at + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let end = (at + 8 + size).min(bytes.len());
        if &bytes[at..at + 4] == magic {
            return Some(&bytes[at + 8..end]);
        }
        at = end;
    }
    None
}

/// The MOMT blend of each of a group's TRANS batches (MOGP `+0x28`, MOBA material at `+0x17`).
fn trans_blends(root: &[u8], group: &[u8]) -> Vec<u32> {
    let momt = chunk(root, b"TMOM").expect("MOMT");
    let mogp = chunk(group, b"PGOM").expect("MOGP");
    let trans_n = u16::from_le_bytes([mogp[0x28], mogp[0x29]]) as usize;
    let moba = chunk(&mogp[0x44..], b"ABOM").expect("MOBA");
    moba.as_chunks::<24>()
        .0
        .iter()
        .take(trans_n)
        .map(|b| {
            let m = usize::from(b[0x17]) * 64;
            u32::from_le_bytes(momt[m + 8..m + 12].try_into().unwrap())
        })
        .collect()
}

/// Each named group's TRANS batches, an alpha-key one among them, draw opaque and add nothing.
#[test]
fn alpha_key_trans_batches_draw_opaque() {
    let data = benilla_formats::wow_data_or_skip!();
    let reader = Chain::open(&data).expect("open patch chain");
    for (stem, group) in [
        // Classic, interior, material 26.
        (
            "World\\wmo\\Azeroth\\Buildings\\Stormwind\\AZ_PvPbarracks",
            0,
        ),
        // Unified (MOHD 0x2), interior, material 104.
        ("World\\wmo\\Azeroth\\Buildings\\Stormwind\\Stormwind", 264),
    ] {
        let root_bytes = reader.read(&format!("{stem}.wmo")).expect("read root");
        let root = parse_wmo_root(&root_bytes).expect("parse root");
        let gbytes = reader
            .read(&format!("{stem}_{group:03}.wmo"))
            .expect("read group");
        let blends = trans_blends(&root_bytes, &gbytes);
        assert!(
            blends.contains(&1),
            "{stem} {group:03}: an alpha-key TRANS batch"
        );
        let subs = wmo_group_submeshes(&gbytes, &root).expect("submeshes");
        let trans: Vec<_> = subs
            .iter()
            .filter(|s| s.wmo_batch == Some(WmoBatchClass::Trans))
            .collect();
        assert_eq!(trans.len(), blends.len(), "{stem} {group:03}");
        for s in trans {
            assert_eq!(
                (s.blend, s.additive),
                (ModelBlend::Opaque, false),
                "{stem} {group:03}"
            );
        }
    }
}
