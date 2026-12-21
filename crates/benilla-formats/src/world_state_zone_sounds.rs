//! `WorldStateZoneSounds.dbc` (8 columns, 32-byte rows, generated id): rows that override the
//! zone soundscape while a world state holds a value. `0x4cc1b0` copies them in file order into
//! the override list and `0x4cbe70` picks from it.

use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::dbc::{i32_at, parse};
use crate::Chain;

const FILE: &str = "DBFilesClient\\WorldStateZoneSounds.dbc";

/// One row, its eight `int32` columns in file order (`0x4cc1b0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldStateZoneSoundRow {
    pub world_state_id: i32,
    pub world_state_value: i32,
    pub area_id: i32,
    pub wmo_area_id: i32,
    pub zone_intro_music_id: i32,
    pub zone_music_id: i32,
    pub sound_ambience_id: i32,
    pub sound_provider_preferences_id: i32,
}

/// All rows in file order: the override list keeps the lowest index of an equal rank.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct WorldStateZoneSoundsCatalog {
    rows: Vec<WorldStateZoneSoundRow>,
}

impl WorldStateZoneSoundsCatalog {
    pub fn rows(&self) -> &[WorldStateZoneSoundRow] {
        &self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// A catalog of `rows` in order, for tests that run without an install.
    pub fn from_rows(rows: Vec<WorldStateZoneSoundRow>) -> Self {
        Self { rows }
    }
}

pub(crate) fn schema() -> Schema {
    let mut s = Schema::new("WorldStateZoneSounds");
    for name in [
        "WorldStateID",
        "WorldStateValue",
        "AreaID",
        "WMOAreaID",
        "ZoneIntroMusicID",
        "ZoneMusicID",
        "SoundAmbienceID",
        "SoundProviderPreferencesID",
    ] {
        s.add_field(SchemaField::new(name, FieldType::Int32));
    }
    s
}

/// Read `WorldStateZoneSounds.dbc` off the patch chain.
pub fn load_world_state_zone_sounds(chain: &mut Chain) -> Result<WorldStateZoneSoundsCatalog> {
    let bytes = chain
        .read_file(FILE)
        .with_context(|| format!("reading {FILE}"))?;
    let rs = parse(&bytes, schema(), "WorldStateZoneSounds")?;
    let mut rows = Vec::with_capacity(rs.records().len());
    for r in rs.records() {
        rows.push(WorldStateZoneSoundRow {
            world_state_id: i32_at(r, 0).unwrap_or(0),
            world_state_value: i32_at(r, 1).unwrap_or(0),
            area_id: i32_at(r, 2).unwrap_or(0),
            wmo_area_id: i32_at(r, 3).unwrap_or(0),
            zone_intro_music_id: i32_at(r, 4).unwrap_or(0),
            zone_music_id: i32_at(r, 5).unwrap_or(0),
            sound_ambience_id: i32_at(r, 6).unwrap_or(0),
            sound_provider_preferences_id: i32_at(r, 7).unwrap_or(0),
        });
    }
    Ok(WorldStateZoneSoundsCatalog { rows })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_rows_carry_the_wintergrasp_and_instance_overrides() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_world_state_zone_sounds(&mut chain).expect("WorldStateZoneSounds");
        assert!(!cat.is_empty(), "the table has rows");
        let wg: Vec<_> = cat
            .rows()
            .iter()
            .filter(|r| r.area_id == 4197 && r.world_state_id == 3710 && r.world_state_value == 1)
            .collect();
        assert_eq!(wg.len(), 1, "one Wintergrasp row for 3710 = 1");
        assert_eq!(wg[0].zone_music_id, 445);
        assert_eq!(wg[0].sound_ambience_id, 463);
        assert_eq!(wg[0].sound_provider_preferences_id, 84);
        assert!(
            cat.rows().iter().any(|r| r.area_id == 4820
                && (r.world_state_id == 4956 || r.world_state_id == 4957)),
            "Halls of Reflection rows"
        );
        assert!(
            cat.rows().iter().any(|r| r.area_id == 4273),
            "Ulduar rows"
        );
        assert!(
            cat.rows()
                .iter()
                .any(|r| r.wmo_area_id > 0 && r.world_state_id == 3426),
            "WMO-area rows"
        );
    }
}
