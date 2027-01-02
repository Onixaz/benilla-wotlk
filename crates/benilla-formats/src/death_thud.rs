//! The death thud a corpse makes as it lands, fired on the `$DTH` animation event (beside the same
//! event's camera shake). `DeathThudLookups.dbc` joins the creature's size class (0 Small to 4
//! Colossal; the display's, else the model's) with the footsteps' terrain sound to a land and a
//! water `SoundEntries` kit, and a missing row or a kit of 0 plays the size's dirt thud
//! (`0x7466c3`). `TerrainTypeSounds.dbc` is read for its id domain, `1..=10` in 12340: the reference
//! sizes its baked array by the highest id plus one (`0x747760`) and bounds-checks against that.

use std::collections::{BTreeSet, HashMap};

use crate::Chain;
use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::dbc::{parse, u32_at};

/// The `DeathThud<Size>Dirt` kits, Small to Colossal, that stand in for a kit of 0
/// (`0x7466c7`-`0x7466ea`).
const DIRT_THUDS: [u32; 5] = [907, 912, 917, 922, 927];

/// `DeathThudLookups.dbc` joined with the `TerrainTypeSounds.dbc` id domain.
pub struct DeathThudCatalog {
    /// `(SizeClass, TerrainTypeSoundID)` → `(land kit, water kit)`.
    lookup: HashMap<(u32, u32), (u32, u32)>,
    /// Every `TerrainTypeSounds.dbc` id, including those no `DeathThudLookups` row names.
    terrain_sounds: BTreeSet<u32>,
}

impl DeathThudCatalog {
    /// The `(land, water)` kits of the row for a size class and a terrain sound, as authored.
    pub fn resolve(&self, size_class: u32, terrain_sound: u32) -> Option<(u32, u32)> {
        self.lookup.get(&(size_class, terrain_sound)).copied()
    }

    /// The kit that plays, water in liquid and land otherwise. A missing row or a `0` plays the
    /// size's dirt thud, never the other column (`0x7466c3`). `None`, silence, is a size class past
    /// Colossal (`0x746666`) or a terrain sound past the highest `TerrainTypeSounds` id
    /// (`0x7466ae`).
    pub fn kit(&self, size_class: u32, terrain_sound: u32, in_water: bool) -> Option<u32> {
        let dirt = *DIRT_THUDS.get(size_class as usize)?;
        if terrain_sound > *self.terrain_sounds.last()? {
            return None;
        }
        let kit = self
            .resolve(size_class, terrain_sound)
            .map_or(0, |(land, water)| if in_water { water } else { land });
        Some(if kit == 0 { dirt } else { kit })
    }

    /// Every `TerrainTypeSounds` id, ascending.
    pub fn terrain_sounds(&self) -> impl Iterator<Item = u32> + '_ {
        self.terrain_sounds.iter().copied()
    }

    /// Every size class a row names, ascending: `0..=4` in 5875, so the reference's
    /// `sizeClass >= 5` gate never fires.
    pub fn size_classes(&self) -> BTreeSet<u32> {
        self.lookup.keys().map(|(sc, _)| *sc).collect()
    }

    pub fn len(&self) -> usize {
        self.lookup.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lookup.is_empty()
    }
}

fn n_u32_schema(name: &str, n: usize) -> Schema {
    let mut s = Schema::new(name);
    for i in 0..n {
        s.add_field(SchemaField::new(format!("f{i}"), FieldType::UInt32));
    }
    s
}

pub(crate) fn terrain_type_sounds_schema() -> Schema {
    n_u32_schema("TerrainTypeSounds", 1)
}

pub(crate) fn death_thud_lookups_schema() -> Schema {
    n_u32_schema("DeathThudLookups", 5)
}

/// Read the two tables off the patch chain.
pub fn load_death_thud_catalog(chain: &mut Chain) -> Result<DeathThudCatalog> {
    let bytes = chain
        .read_file("DBFilesClient\\TerrainTypeSounds.dbc")
        .context("reading TerrainTypeSounds.dbc")?;
    let rs = parse(&bytes, terrain_type_sounds_schema(), "TerrainTypeSounds")?;
    let terrain_sounds: BTreeSet<u32> = rs.records().iter().filter_map(|r| u32_at(r, 0)).collect();

    let bytes = chain
        .read_file("DBFilesClient\\DeathThudLookups.dbc")
        .context("reading DeathThudLookups.dbc")?;
    let rs = parse(&bytes, death_thud_lookups_schema(), "DeathThudLookups")?;
    let mut lookup = HashMap::with_capacity(rs.records().len());
    for r in rs.records() {
        let (Some(size_class), Some(ts)) = (u32_at(r, 1), u32_at(r, 2)) else {
            continue;
        };
        lookup.insert(
            (size_class, ts),
            (u32_at(r, 3).unwrap_or(0), u32_at(r, 4).unwrap_or(0)),
        );
    }

    Ok(DeathThudCatalog {
        lookup,
        terrain_sounds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 5875 tables; the spot rows pin the column order, as a swapped pair still counts 45.
    #[test]
    fn real_death_thud_chain_resolves() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_death_thud_catalog(&mut chain).expect("load death thud catalog");

        assert_eq!(cat.len(), 45, "all DeathThudLookups rows load");
        assert_eq!(
            cat.terrain_sounds().collect::<Vec<_>>(),
            (1..=10).collect::<Vec<_>>(),
            "TerrainTypeSounds is the bare 1..=10 enum"
        );
        assert_eq!(cat.size_classes(), (0..=4).collect(), "Small..Colossal");

        // Small on Dirt (`DeathThudSmallDirt`), Colossal on Grass (`DeathThudColossalGrass`).
        assert_eq!(cat.resolve(0, 1), Some((907, 1266)));
        assert_eq!(cat.resolve(4, 6), Some((928, 1269)));
        assert_eq!(cat.kit(4, 6, false), Some(928));
        assert_eq!(cat.kit(4, 6, true), Some(1269));

        // Metallic (2) borrows the Stone kits and has no water kit: the dirt thud in water.
        assert_eq!(
            cat.resolve(0, 2),
            Some((910, 0)),
            "Small Metallic → Stone kit"
        );
        assert_eq!(cat.kit(0, 2, true), Some(907), "and dirt in water");
        assert_eq!(cat.kit(0, 2, false), Some(910));

        // Terrain sound 0 (`TerrainType` "None"), 10 (no lookup row) and size class 5 have no rows.
        assert_eq!(cat.resolve(0, 0), None);
        assert_eq!(cat.resolve(0, 10), None);
        assert_eq!(cat.resolve(5, 1), None);

        // The defaults are each size's own dirt kit, and what a missing row plays.
        for (size, dirt) in (0..).zip(DIRT_THUDS) {
            assert_eq!(cat.resolve(size, 1).map(|(land, _)| land), Some(dirt));
            for sound in [0, 10] {
                assert_eq!(cat.kit(size, sound, false), Some(dirt), "{size} {sound}");
                assert_eq!(cat.kit(size, sound, true), Some(dirt), "{size} {sound}");
            }
        }
    }

    /// A missing row and a kit of 0 play the size's dirt thud on land and in water; only a size
    /// or a terrain sound past its table is silent.
    #[test]
    fn a_missing_kit_plays_the_dirt_thud() {
        let cat = DeathThudCatalog {
            lookup: HashMap::from([((1, 2), (50, 0)), ((1, 3), (0, 60))]),
            terrain_sounds: (1..=4).collect(),
        };
        assert_eq!(cat.kit(1, 2, false), Some(50), "the row's land kit");
        assert_eq!(cat.kit(1, 2, true), Some(912), "no water kit");
        assert_eq!(cat.kit(1, 3, false), Some(912), "no land kit");
        assert_eq!(cat.kit(1, 3, true), Some(60), "the row's water kit");
        for sound in [0, 4] {
            assert_eq!(cat.kit(1, sound, false), Some(912), "no row, on land");
            assert_eq!(cat.kit(1, sound, true), Some(912), "no row, in water");
        }
        assert_eq!(cat.kit(1, 5, false), None, "past the highest id");
        assert_eq!(cat.kit(5, 2, false), None, "past Colossal");
    }

    /// The reference joins these tables by array index, so every terrain sound a `TerrainType` or
    /// `DeathThudLookups` row names must be a `TerrainTypeSounds` row, or `0`.
    #[test]
    fn the_terrain_axis_agrees_across_the_three_tables() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let thuds = load_death_thud_catalog(&mut chain).expect("load death thud catalog");
        let steps = crate::load_footstep_catalog(&mut chain).expect("load footstep catalog");
        let domain: BTreeSet<u32> = thuds.terrain_sounds().collect();

        for (_, terrain_sound) in thuds.lookup.keys() {
            assert!(
                domain.contains(terrain_sound),
                "DeathThudLookups names terrain sound {terrain_sound}, which TerrainTypeSounds lacks"
            );
        }
        // `TerrainType` 10, "None", is the unauthored default: SoundID 0, which has no lookup row.
        for terrain in 0..=10 {
            let sound = steps
                .sound_class_of(terrain)
                .expect("every TerrainType row");
            assert!(
                sound == 0 || domain.contains(&sound),
                "TerrainType {terrain} names terrain sound {sound}"
            );
        }
        assert_eq!(steps.sound_class_of(10), Some(0), r#"TerrainType "None""#);
    }
}
