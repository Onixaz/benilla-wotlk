//! `Weather.dbc`: what an `SMSG_WEATHER` id names. 12340's handler (`0x526a77`) looks the
//! packet's id up in this table (`[0xad4eb0]`) and hands the weather setter (`0x7846a0`) the row's
//! effect type (`+0x08`, honoured below 4), scale (`+0x0c`) and drop texture (`+0x1c`); the row's
//! ambience kit (`+0x04`) becomes the weather sound (`0x4c8610`). An id the table lacks is fine
//! weather at scale 1 with no texture and no sound.

use std::collections::HashMap;

use anyhow::Result;
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::dbc::{f32_at, parse, str_at, u32_at};
use crate::Chain;

/// One `Weather.dbc` row, as far as benilla reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct WeatherRow {
    /// The effect type the weather setter takes: 0 fine, 1 rain, 2 snow, 3 sand.
    pub effect_type: u32,
    /// The ambience `SoundEntries` kit, 0 for none.
    pub ambience_kit: u32,
    /// What the weather scales the storm light's strength by.
    pub scale: f32,
    /// The drop texture's archive path; `None` leaves it to the weather setter.
    pub texture: Option<String>,
}

/// The `id → row` map.
pub struct WeatherCatalog {
    rows: HashMap<u32, WeatherRow>,
}

impl WeatherCatalog {
    /// The row an `SMSG_WEATHER` id names.
    pub fn get(&self, id: u32) -> Option<&WeatherRow> {
        self.rows.get(&id)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

pub(crate) fn schema() -> Schema {
    let mut s = Schema::new("Weather");
    for name in ["ID", "AmbienceID", "EffectType"] {
        s.add_field(SchemaField::new(name, FieldType::UInt32));
    }
    // `+0x0c` goes to the weather setter as its last argument; `+0x10..0x18` the effect colour,
    // white on every rain and snow row.
    for name in ["Scale", "EffectColorR", "EffectColorG", "EffectColorB"] {
        s.add_field(SchemaField::new(name, FieldType::Float32));
    }
    s.add_field(SchemaField::new("EffectTexture", FieldType::String));
    s
}

/// Read `Weather.dbc` off the patch chain.
pub fn load_weather_catalog(chain: &mut Chain) -> Result<WeatherCatalog> {
    let bytes = chain.read_file("DBFilesClient\\Weather.dbc")?;
    let rs = parse(&bytes, schema(), "Weather")?;
    let rows = rs
        .records()
        .iter()
        .filter_map(|r| {
            Some((
                u32_at(r, 0)?,
                WeatherRow {
                    ambience_kit: u32_at(r, 1)?,
                    effect_type: u32_at(r, 2)?,
                    scale: f32_at(r, 3)?,
                    texture: str_at(&rs, r, 7).filter(|t| !t.is_empty()),
                },
            ))
        })
        .collect();
    Ok(WeatherCatalog { rows })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_real_table_loads_rows_of_every_effect_type() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_weather_catalog(&mut chain).expect("load Weather.dbc");
        assert!(!cat.is_empty());
        let types: std::collections::HashSet<u32> =
            cat.rows.values().map(|r| r.effect_type).collect();
        for t in 0..=3 {
            assert!(types.contains(&t), "no row of effect type {t}: {types:?}");
        }
        assert!(
            cat.rows
                .values()
                .any(|r| r.effect_type == 1 && r.ambience_kit != 0),
            "a rain row carries its ambience kit"
        );
    }

    #[test]
    fn the_real_rows_carry_their_scale_and_drop_texture() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_weather_catalog(&mut chain).expect("load Weather.dbc");
        let texture = |id| cat.get(id).and_then(|r| r.texture.as_deref());
        for id in [100, 108] {
            let red = r"textures\Weather\RainDropRed01.blp";
            assert!(
                texture(id).is_some_and(|t| t.eq_ignore_ascii_case(red)),
                "row {id}"
            );
        }
        assert!(texture(90).is_some_and(|t| t.eq_ignore_ascii_case(r"Particles\LeafBrown.blp")));
        for (&id, row) in &cat.rows {
            let scale = if [103, 105, 106, 107].contains(&id) {
                0.0
            } else {
                1.0
            };
            assert_eq!(row.scale, scale, "row {id}");
            // A rain or snow row's texture is in the install.
            if let (1 | 2, Some(path)) = (row.effect_type, &row.texture) {
                assert!(chain.read_file(path).is_ok(), "row {id}: {path}");
            }
        }
    }
}
