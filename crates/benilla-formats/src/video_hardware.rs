//! `VideoHardware.dbc`: the graphics defaults a video card starts with, by its PCI vendor and
//! device ids (`0x76ba30`).

use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::dbc::{parse, u32_at};
use crate::Chain;

const VIDEO_HARDWARE: &str = "DBFilesClient\\VideoHardware.dbc";

/// The columns, in order.
const COLUMNS: [&str; 23] = [
    "ID",
    "VendorID",
    "DeviceID",
    "FarclipIdx",
    "TerrainLODDistIdx",
    "TerrainShadowLOD",
    "DetailDoodadDensityIdx",
    "DetailDoodadAlpha",
    "AnimatingDoodadIdx",
    "Trilinear",
    "NumLights",
    "Specularity",
    "WaterLODIdx",
    "ParticleDensityIdx",
    "UnitDrawDistIdx",
    "SmallCullDistIdx",
    "ResolutionIdx",
    "BaseMipLevel",
    "OglOverrides",
    "D3dOverrides",
    "FixLag",
    "Multisample",
    "Atlasdisable",
];

/// The vendor id of the rows that stand in for a card the table does not name, one per shader tier.
pub const FALLBACK_VENDOR: u16 = 0xFFFF;

/// The fallback device of a card with vertex shaders of model 2 or later (`0x689db0`).
pub const FALLBACK_SHADER_CARD: u16 = 3;

/// `0xadbf00`: the view distance by `2 * index + fast CPU`.
const FARCLIP: [[u32; 2]; 5] = [[200, 277], [300, 350], [350, 400], [450, 550], [450, 777]];

/// `0xadbe5c`: the ground clutter density by index.
const DOODAD_DENSITY: [u32; 4] = [8, 12, 16, 24];

/// One `VideoHardware.dbc` row: the columns benilla's settings start from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VideoHardware {
    pub id: u32,
    pub vendor: u16,
    pub device: u16,
    farclip: u32,
    doodad_density: u32,
    /// `shadowLevel`.
    pub terrain_shadow_lod: u32,
    /// `specular`.
    pub specular: bool,
    /// `baseMip`.
    pub base_mip: u32,
    /// `gxFixLag`.
    pub fix_lag: u32,
    /// `gxMultisample`.
    pub multisample: u32,
}

impl VideoHardware {
    /// A card no shipped row describes, for another crate's tests.
    #[doc(hidden)]
    pub fn for_tests(
        farclip: u32,
        doodad_density: u32,
        specular: bool,
        terrain_shadow_lod: u32,
        base_mip: u32,
        multisample: u32,
    ) -> Self {
        Self {
            farclip,
            doodad_density,
            terrain_shadow_lod,
            specular,
            base_mip,
            fix_lag: 1,
            multisample,
            ..Self::default()
        }
    }

    /// `farclip` with a CPU over 1500 MHz (`0x76ba30`), or `None` for an index past the table.
    pub fn farclip(&self) -> Option<u32> {
        Some(FARCLIP.get(self.farclip as usize)?[1])
    }

    /// `groundEffectDensity`, or `None` for an index past the table.
    pub fn doodad_density(&self) -> Option<u32> {
        DOODAD_DENSITY.get(self.doodad_density as usize).copied()
    }
}

pub(crate) fn schema() -> Schema {
    let mut s = Schema::new("VideoHardware");
    for name in COLUMNS {
        let ty = if name.ends_with("Overrides") {
            FieldType::String
        } else {
            FieldType::UInt32
        };
        s.add_field(SchemaField::new(name, ty));
    }
    s
}

/// Every card off the patch chain, in file order.
pub fn load_video_hardware(chain: &mut Chain) -> Result<Vec<VideoHardware>> {
    let bytes = chain
        .read_file(VIDEO_HARDWARE)
        .with_context(|| format!("reading {VIDEO_HARDWARE}"))?;
    let rs = parse(&bytes, schema(), "VideoHardware")?;
    Ok(rs
        .records()
        .iter()
        .filter_map(|r| {
            Some(VideoHardware {
                id: u32_at(r, 0)?,
                vendor: u32_at(r, 1)? as u16,
                device: u32_at(r, 2)? as u16,
                farclip: u32_at(r, 3)?,
                terrain_shadow_lod: u32_at(r, 5)?,
                doodad_density: u32_at(r, 6)?,
                specular: u32_at(r, 11)? != 0,
                base_mip: u32_at(r, 17)?,
                fix_lag: u32_at(r, 20)?,
                multisample: u32_at(r, 21)?,
            })
        })
        .collect())
}

/// The row of a card: its own, else its shader tier's, else none, where the reference says there is
/// no display device and exits. The first record is never matched (`0x76b540`).
pub fn match_video_hardware(
    rows: &[VideoHardware],
    vendor: u16,
    device: u16,
) -> Option<&VideoHardware> {
    let find = |vendor, device| {
        rows.iter()
            .skip(1)
            .find(|r| (r.vendor, r.device) == (vendor, device))
    };
    find(vendor, device).or_else(|| find(FALLBACK_VENDOR, FALLBACK_SHADER_CARD))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: u32, vendor: u16, device: u16) -> VideoHardware {
        VideoHardware {
            id,
            vendor,
            device,
            ..Default::default()
        }
    }

    #[test]
    fn a_card_takes_its_own_row_then_its_tiers_and_never_the_first() {
        let rows = [
            row(1, 0x10DE, 0x0191),
            row(2, 0x10DE, 0x0191),
            row(3, FALLBACK_VENDOR, 2),
            row(4, FALLBACK_VENDOR, FALLBACK_SHADER_CARD),
        ];
        let id = |v, d| match_video_hardware(&rows, v, d).map(|r| r.id);
        assert_eq!(id(0x10DE, 0x0191), Some(2));
        assert_eq!(id(0x1002, 0x73BF), Some(4));
        assert_eq!(match_video_hardware(&rows[..3], 0x1002, 0x73BF), None);
    }

    #[test]
    fn an_index_past_its_table_has_no_default() {
        let card = VideoHardware {
            farclip: 5,
            doodad_density: 4,
            ..Default::default()
        };
        assert_eq!((card.farclip(), card.doodad_density()), (None, None));
    }

    /// The card a modern adapter falls back to, whose values the CVar table boots at.
    #[test]
    fn the_shipped_fallback_is_the_top_card() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let rows = load_video_hardware(&mut chain).expect("VideoHardware.dbc");
        let card = match_video_hardware(&rows, 0xFFFE, 0xFFFE).expect("the fallback row");
        assert_eq!(card.id, 693);
        assert_eq!(
            (card.farclip(), card.doodad_density()),
            (Some(777), Some(24))
        );
        assert!(card.specular);
    }
}
