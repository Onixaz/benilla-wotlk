//! `BannedAddOns.dbc`: the addon versions 12340 ships refused. `0x5f45b0` puts the rows into the
//! ban list ahead of the cached ones the server sent.

use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Record, Schema, SchemaField};

use crate::dbc::{parse, u32_at};
use crate::Chain;

const BANNED_ADDONS: &str = "DBFilesClient\\BannedAddOns.dbc";

/// One `BannedAddOns.dbc` row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BannedAddonRow {
    pub id: u32,
    /// The MD5 of the addon's folder name.
    pub name_md5: [u8; 16],
    /// The MD5 of its `## Version`, or of the empty string for every version.
    pub version_md5: [u8; 16],
    /// Unix seconds; the newer of two rows with one id wins.
    pub last_modified: u32,
    /// Bit 0: the ban stands.
    pub flags: u32,
}

/// `ID`, `NameMD5` and `VersionMD5` over four columns each, `LastModified`, `Flags`.
pub(crate) fn schema() -> Schema {
    let mut s = Schema::new("BannedAddOns");
    s.add_field(SchemaField::new("ID", FieldType::UInt32));
    for digest in ["NameMD5", "VersionMD5"] {
        for i in 0..4 {
            s.add_field(SchemaField::new(format!("{digest}{i}"), FieldType::UInt32));
        }
    }
    s.add_field(SchemaField::new("LastModified", FieldType::UInt32));
    s.add_field(SchemaField::new("Flags", FieldType::UInt32));
    s
}

/// A digest stored over four columns, in file byte order.
fn digest_at(r: &Record, first: usize) -> Option<[u8; 16]> {
    let mut digest = [0; 16];
    for (i, word) in digest.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        word.copy_from_slice(&u32_at(r, first + i)?.to_le_bytes());
    }
    Some(digest)
}

/// Every shipped ban off the patch chain, in file order.
pub fn load_banned_addons(chain: &mut Chain) -> Result<Vec<BannedAddonRow>> {
    let bytes = chain
        .read_file(BANNED_ADDONS)
        .with_context(|| format!("reading {BANNED_ADDONS}"))?;
    let rs = parse(&bytes, schema(), "BannedAddOns")?;
    Ok(rs
        .records()
        .iter()
        .filter_map(|r| {
            Some(BannedAddonRow {
                id: u32_at(r, 0)?,
                name_md5: digest_at(r, 1)?,
                version_md5: digest_at(r, 5)?,
                last_modified: u32_at(r, 9)?,
                flags: u32_at(r, 10)?,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One synthetic row: the digests come out in file byte order.
    #[test]
    fn a_digest_keeps_its_file_byte_order() {
        let mut bytes = b"WDBC".to_vec();
        for n in [1u32, 11, 44, 1] {
            bytes.extend(n.to_le_bytes());
        }
        bytes.extend(7u32.to_le_bytes());
        bytes.extend(0u8..32);
        bytes.extend(1_200_000_000u32.to_le_bytes());
        bytes.extend(1u32.to_le_bytes());
        bytes.push(0);
        let rs = parse(&bytes, schema(), "test").expect("synthetic DBC parses");
        let r = &rs.records()[0];
        assert_eq!(digest_at(r, 1), Some(std::array::from_fn(|i| i as u8)));
        assert_eq!(digest_at(r, 5), Some(std::array::from_fn(|i| 16 + i as u8)));
        assert_eq!(u32_at(r, 9), Some(1_200_000_000));
    }

    #[test]
    fn the_shipped_table_loads() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        load_banned_addons(&mut chain).expect("BannedAddOns.dbc");
    }
}
