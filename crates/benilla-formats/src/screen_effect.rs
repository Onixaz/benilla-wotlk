//! `ScreenEffect.dbc`: full-screen effect rows (`0x8b5a40`, 10 columns, 40 bytes), whose
//! `SoundAmbienceID` and `ZoneMusicID` override the zone soundscape (`0x4f7020` -> `0x4c8fa0`).

use std::collections::HashMap;

use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::dbc::{i32_at, parse, str_at, u32_at};
use crate::Chain;

const SCREEN_EFFECT: &str = "DBFilesClient\\ScreenEffect.dbc";

/// One `ScreenEffect.dbc` row (`0x8b5a40`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenEffectEntry {
    pub id: u32,
    pub name: String,
    /// Full-screen post-process selector (`0x4f7020`: 0 glow, 1 death, 2 netherworld, 3 swirling fog).
    pub effect: u32,
    pub param: [i32; 4],
    pub light_params_id: u32,
    /// `SoundAmbience.dbc` row id, 0 for no ambience override (`0x4c8fa0` -> `0x4c8c90`).
    pub sound_ambience_id: u32,
    /// `ZoneMusic.dbc` row id, 0 for no music override (`0x4c8fa0` -> `0x4c8d80`).
    pub zone_music_id: u32,
}

/// All `ScreenEffect.dbc` rows keyed by id.
#[derive(Default)]
pub struct ScreenEffectCatalog {
    rows: HashMap<u32, ScreenEffectEntry>,
}

impl ScreenEffectCatalog {
    /// One row by id; `0` means no active screen effect (`0x4f7020`).
    pub fn get(&self, id: u32) -> Option<&ScreenEffectEntry> {
        self.rows.get(&id)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Seed one row, for tests that run without an install.
    #[must_use]
    pub fn with_row(mut self, row: ScreenEffectEntry) -> Self {
        self.rows.insert(row.id, row);
        self
    }
}

pub(crate) fn screen_effect_schema() -> Schema {
    let mut s = Schema::new("ScreenEffect");
    s.add_field(SchemaField::new("ID", FieldType::UInt32));
    s.add_field(SchemaField::new("Name", FieldType::String));
    s.add_field(SchemaField::new("Effect", FieldType::UInt32));
    for i in 0..4 {
        s.add_field(SchemaField::new(format!("Param{i}"), FieldType::Int32));
    }
    s.add_field(SchemaField::new("LightParamsID", FieldType::UInt32));
    s.add_field(SchemaField::new("SoundAmbienceID", FieldType::UInt32));
    s.add_field(SchemaField::new("ZoneMusicID", FieldType::UInt32));
    s
}

/// Read `DBFilesClient\ScreenEffect.dbc` off the patch chain.
pub fn load_screen_effects(chain: &mut Chain) -> Result<ScreenEffectCatalog> {
    let bytes = chain
        .read_file(SCREEN_EFFECT)
        .with_context(|| format!("reading {SCREEN_EFFECT}"))?;
    let rs = parse(&bytes, screen_effect_schema(), "ScreenEffect")?;
    let mut rows = HashMap::with_capacity(rs.records().len());
    for r in rs.records() {
        let Some(id) = u32_at(r, 0) else { continue };
        rows.insert(
            id,
            ScreenEffectEntry {
                id,
                name: str_at(&rs, r, 1).unwrap_or_default(),
                effect: u32_at(r, 2).unwrap_or(0),
                param: [
                    i32_at(r, 3).unwrap_or(0),
                    i32_at(r, 4).unwrap_or(0),
                    i32_at(r, 5).unwrap_or(0),
                    i32_at(r, 6).unwrap_or(0),
                ],
                light_params_id: u32_at(r, 7).unwrap_or(0),
                sound_ambience_id: u32_at(r, 8).unwrap_or(0),
                zone_music_id: u32_at(r, 9).unwrap_or(0),
            },
        );
    }
    Ok(ScreenEffectCatalog { rows })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_ghost_row_carries_ambience_and_zone_music() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("chain");
        let effects = load_screen_effects(&mut chain).expect("ScreenEffect");
        let areas = crate::load_area_sound_catalog(&mut chain).expect("area sounds");

        // Row 1 is selected at `0x4f88b0` for a ghost outside an arena.
        let ghost = effects.get(1).expect("ScreenEffect row 1");
        assert_ne!(ghost.sound_ambience_id, 0, "ghost row sets an ambience id");
        assert_ne!(ghost.zone_music_id, 0, "ghost row sets a zone music id");

        let amb = areas
            .ambience_row(ghost.sound_ambience_id)
            .expect("ghost SoundAmbience row");
        assert_eq!(
            amb.kits,
            [4160, 4160],
            "ghost ambience resolves to kit 4160"
        );

        let zm = areas
            .zone_music(ghost.zone_music_id)
            .expect("ghost ZoneMusic row");
        assert!(
            zm.sounds[0] != 0 && zm.sounds[1] != 0,
            "ghost ZoneMusic row {} has day/night kits: {:?}",
            zm.set_name,
            zm.sounds
        );
    }
}
