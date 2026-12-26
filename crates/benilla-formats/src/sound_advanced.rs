//! `SoundEntriesAdvanced.dbc`: how a kit that names a row plays through the reference's advanced
//! sounds (`0x4cb580`): its loop, its hours, its 2D and 3D mix, its cone and what it ducks.

use std::collections::HashMap;

use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::dbc::{f32_at, i32_at, parse, u32_at};
use crate::Chain;

const FILE: &str = "DBFilesClient\\SoundEntriesAdvanced.dbc";

/// One row, as `0x4cb580` reads it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SoundAdvancedRow {
    pub id: u32,
    /// The listener distance inside which the sound is all 2D (`0x4cb641`).
    pub inner_radius_2d: f32,
    /// The hours the sound plays in, ms since midnight: the start, the end of its ramp up, the
    /// start of its ramp down and the end (`0x4c9cf0`); all 0 is all day.
    pub times: [i32; 4],
    /// The most `times` move either way, drawn per sound (`0x4cb69e`).
    pub random_offset: i32,
    /// 0 a loop, 1 a one-shot played again and again, 2 a one-shot (`0x4c9dc0`).
    pub usage: i32,
    /// The least and most ms between two plays, or two takes of a loop with several files.
    pub interval: [i32; 2],
    /// The voice bus a one-shot plays on (`0x4c9dc0`).
    pub volume_slider: i32,
    /// The volumes effects, music and ambience go down to while the sound plays near.
    pub duck: [f32; 3],
    /// The distances the ducking starts inside of and holds out to (`0x4ca4f0`).
    pub influence: [f32; 2],
    /// The ms the ducking takes to go down and to come back.
    pub duck_ms: [i32; 2],
    /// The cone's angles in degrees and the volume outside it.
    pub cone_angles: [f32; 2],
    pub cone_outside_volume: f32,
    /// The listener distance the sound is all 3D from; 0 is all 3D at any (`0x4ca7b0`).
    pub outer_radius_2d: f32,
}

/// The rows by id.
#[derive(Default, Debug, Clone, PartialEq)]
pub struct SoundAdvancedCatalog {
    rows: HashMap<u32, SoundAdvancedRow>,
}

impl SoundAdvancedCatalog {
    pub fn get(&self, id: u32) -> Option<&SoundAdvancedRow> {
        self.rows.get(&id)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn from_rows(rows: impl IntoIterator<Item = SoundAdvancedRow>) -> Self {
        Self {
            rows: rows.into_iter().map(|r| (r.id, r)).collect(),
        }
    }
}

/// `SoundEntryID` and `Name` are never read by 12340.
pub(crate) fn schema() -> Schema {
    use FieldType::{Float32, Int32, String, UInt32};
    let mut s = Schema::new("SoundEntriesAdvanced");
    for (name, ty) in [
        ("ID", UInt32),
        ("SoundEntryID", UInt32),
        ("InnerRadius2D", Float32),
        ("TimeA", Int32),
        ("TimeB", Int32),
        ("TimeC", Int32),
        ("TimeD", Int32),
        ("RandomOffsetRange", Int32),
        ("Usage", Int32),
        ("TimeIntervalMin", Int32),
        ("TimeIntervalMax", Int32),
        ("VolumeSliderCategory", Int32),
        ("DuckToSFX", Float32),
        ("DuckToMusic", Float32),
        ("DuckToAmbience", Float32),
        ("InnerRadiusOfInfluence", Float32),
        ("OuterRadiusOfInfluence", Float32),
        ("TimeToDuck", Int32),
        ("TimeToUnduck", Int32),
        ("InsideAngle", Float32),
        ("OutsideAngle", Float32),
        ("OutsideVolume", Float32),
        ("OuterRadius2D", Float32),
        ("Name", String),
    ] {
        s.add_field(SchemaField::new(name, ty));
    }
    s
}

/// Read `SoundEntriesAdvanced.dbc` off the patch chain.
pub fn load_sound_advanced(chain: &mut Chain) -> Result<SoundAdvancedCatalog> {
    let bytes = chain
        .read_file(FILE)
        .with_context(|| format!("reading {FILE}"))?;
    let rs = parse(&bytes, schema(), "SoundEntriesAdvanced")?;
    let mut rows = Vec::with_capacity(rs.records().len());
    for r in rs.records() {
        let Some(id) = u32_at(r, 0) else { continue };
        let int = |i| i32_at(r, i).unwrap_or(0);
        let float = |i| f32_at(r, i).unwrap_or(0.0);
        rows.push(SoundAdvancedRow {
            id,
            inner_radius_2d: float(2),
            times: [int(3), int(4), int(5), int(6)],
            random_offset: int(7),
            usage: int(8),
            interval: [int(9), int(10)],
            volume_slider: int(11),
            duck: [float(12), float(13), float(14)],
            influence: [float(15), float(16)],
            duck_ms: [int(17), int(18)],
            cone_angles: [float(19), float(20)],
            cone_outside_volume: float(21),
            outer_radius_2d: float(22),
        });
    }
    Ok(SoundAdvancedCatalog::from_rows(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each usage's own columns off the file, and every row a kit names.
    #[test]
    fn real_rows_load_and_every_kit_names_one() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_sound_advanced(&mut chain).expect("SoundEntriesAdvanced");
        let kits = crate::load_sound_kit_catalog(&mut chain).expect("SoundEntries");
        assert!(!cat.is_empty());
        let row = |kit: u32| {
            let id = kits.get(kit).expect("the kit").advanced_id;
            *cat.get(id).expect("the kit's row")
        };

        let loop_row = row(17478);
        assert_eq!(loop_row.usage, 0);
        assert!(loop_row.interval[0] > 0 && loop_row.interval[1] > loop_row.interval[0]);

        let repeats = row(17477);
        assert_eq!(repeats.usage, 1);
        assert!(repeats.interval[1] > repeats.interval[0]);

        let engine = row(13883);
        assert_eq!(engine.usage, 0);
        assert!(engine.outer_radius_2d > engine.inner_radius_2d);

        for kit in kits.iter().filter(|k| k.advanced_id != 0) {
            assert!(cat.get(kit.advanced_id).is_some(), "kit {}", kit.id);
        }
    }

    /// The ducking rows end above zero and only one row keeps hours, which its times wrap past.
    #[test]
    fn real_rows_duck_and_keep_hours() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_sound_advanced(&mut chain).expect("SoundEntriesAdvanced");
        let ducking = cat
            .rows
            .values()
            .filter(|r| r.duck.iter().any(|d| (0.0..1.0).contains(d)));
        assert!(ducking.count() > 0);
        let hours: Vec<_> = cat.rows.values().filter(|r| r.times != [0; 4]).collect();
        assert_eq!(hours.len(), 1);
        assert!(hours[0].random_offset > 0);
        assert!(hours[0].times[1] < hours[0].times[0], "past midnight");
    }

    /// Every field of every row holds the dword 12340 takes it from (`0x4cb641`-`0x4cb806`,
    /// `0x4c5c34`): records of 24 columns and 96 bytes.
    #[test]
    fn each_field_is_read_from_its_offset() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let bytes = chain.read_file(FILE).expect("the table");
        let cat = load_sound_advanced(&mut chain).expect("SoundEntriesAdvanced");
        let dword = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!((dword(8), dword(12)), (24, 96));
        assert_eq!(cat.len(), dword(4) as usize);
        for i in 0..cat.len() {
            let rec = 20 + 96 * i;
            let int = |at| dword(rec + at) as i32;
            let float = |at| f32::from_bits(dword(rec + at));
            let read = SoundAdvancedRow {
                id: dword(rec),
                inner_radius_2d: float(0x08),
                times: [int(0x0c), int(0x10), int(0x14), int(0x18)],
                random_offset: int(0x1c),
                usage: int(0x20),
                interval: [int(0x24), int(0x28)],
                volume_slider: int(0x2c),
                duck: [float(0x30), float(0x34), float(0x38)],
                influence: [float(0x3c), float(0x40)],
                duck_ms: [int(0x44), int(0x48)],
                cone_angles: [float(0x4c), float(0x50)],
                cone_outside_volume: float(0x54),
                outer_radius_2d: float(0x58),
            };
            assert_eq!(cat.get(read.id), Some(&read), "row {}", read.id);
        }
    }
}
