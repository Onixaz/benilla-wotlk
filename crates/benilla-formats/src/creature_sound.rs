//! Creature voice: `CreatureDisplayInfo.SoundID` to `CreatureSoundData.dbc`, 38 columns of
//! per-display voice kits in 12340, whose names are the community's, since a DBC carries none.
//! `SoundFidget` holds five kits (14-18), so the columns after it sit one later than 5875's; column
//! 23 (`NPCSoundID`) is empty on every row and unread. A display whose own `SoundID` is 0, nearly
//! every one, resolves through `CreatureModelData.SoundID` (col 13), as the client does.

use std::collections::HashMap;

use crate::Chain;
use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::creatures::{creature_display_info_schema, creature_model_data_schema};
use crate::dbc::{f32_at, parse, u32_at};
use crate::dbc_layout::LAYOUTS;

/// One `CreatureSoundData` row; every field is a `SoundEntries` kit id (0 for none) unless noted.
#[derive(Clone, Default)]
pub struct CreatureVoice {
    /// Attack grunt `[normal, critical]`.
    pub exertion: [u32; 2],
    /// Wound vocal `[normal, critical, crushing]`.
    pub injury: [u32; 3],
    pub death: u32,
    pub stun: u32,
    /// Fired by the `$FDX` anim event.
    pub stand: u32,
    /// The footstep class (`FootstepTerrainLookup.CreatureFootstepID`), not a kit id.
    pub footstep_class: u32,
    pub aggro: u32,
    /// Fired by `$WNG` / `$WGG`.
    pub wing_flap: u32,
    pub wing_glide: u32,
    pub alert: u32,
    /// Fired by `$FD1`..`$FD5` (`0x7471a0`); the fifth is also a taxi mount's call (`0x4d02d5`).
    pub fidget: [u32; 5],
    /// Fired by `$AH0`..`$AH3`.
    pub custom_attack: [u32; 4],
    /// A looping body sound (SoundEntries type 27).
    pub loop_sound: u32,
    /// Melee impact material (`WeaponImpactSounds`): 0 flesh, 1 stone, 2 wood, 3 ethereal.
    pub impact_type: u32,
    pub jump_start: u32,
    pub jump_end: u32,
    /// Column 28, the bark on an attack order: `SMSG_PET_ACTION_SOUND`'s `PET_TALK_ATTACK`, bark
    /// state 2 of 5875's bark handler (which reads `[row+0x6c]`, its column 27).
    pub pet_attack: u32,
    /// Column 29, the bark acknowledging an ordered spell: `PET_TALK_SPECIAL_SPELL`, bark state 1
    /// (5875's bark handler reads `[row+0x70]`).
    pub pet_order: u32,
    /// Column 30, `SMSG_PET_DISMISS_SOUND`'s parting line: 5875's handler reads `[row+0x74]` and
    /// plays it at a bare world position, since the pet is gone.
    pub pet_dismiss: u32,
    /// Columns 31 and 32, the shortest and longest seconds between a taxi mount's calls
    /// (`0x7462a0`, `0x7462c0`).
    pub taxi_call_delay: [f32; 2],
    /// Column 33, fired by `$BRT` (`0x732faa`).
    pub birth: u32,
    /// Column 34, fired by `$SCD` (`0x732b1d`).
    pub directed_cast: u32,
    /// Column 35, fired by `$SMG` (`0x732c89`).
    pub submerge: u32,
    /// Column 36, fired by `$SMD` (`0x732bb9`).
    pub submerged: u32,
    /// Column 37, the row a pet of this voice takes instead (`0x71a413`); 0 for none.
    pub pet_row: u32,
}

/// The `CreatureDisplayInfo` columns a display rebuild compares.
struct DisplayRow {
    model: u32,
    sound: u32,
    extended: u32,
}

/// Voice rows by display id through `CreatureDisplayInfo.SoundID`, and by model id through
/// `CreatureModelData.SoundID` for the dismiss sound.
pub struct CreatureVoiceCatalog {
    display_to_sound: HashMap<u32, u32>,
    displays: HashMap<u32, DisplayRow>,
    model_to_sound: HashMap<u32, u32>,
    rows: HashMap<u32, CreatureVoice>,
}

impl CreatureVoiceCatalog {
    /// A catalog of the caller's rows, each display naming its own.
    pub fn from_rows(displays: HashMap<u32, u32>, rows: HashMap<u32, CreatureVoice>) -> Self {
        Self {
            display_to_sound: displays,
            displays: HashMap::new(),
            model_to_sound: HashMap::new(),
            rows,
        }
    }

    /// The voice set for a creature display id (`UNIT_FIELD_DISPLAYID`).
    pub fn for_display(&self, display_id: u32) -> Option<&CreatureVoice> {
        self.rows.get(self.display_to_sound.get(&display_id)?)
    }

    /// [`Self::for_display`] of a pet: the row its voice names for one (`0x71a3f0`).
    pub fn for_pet(&self, display_id: u32) -> Option<&CreatureVoice> {
        let voice = self.for_display(display_id)?;
        if voice.pet_row == 0 {
            return Some(voice);
        }
        self.rows.get(&voice.pet_row)
    }

    /// Whether a unit built with display `built` rebuilds for `new` (`0x72a480`): the extra row
    /// or the model differs, or `new`'s own sound row is not the one `built` resolved.
    pub fn rebuilds(&self, built: u32, new: u32) -> bool {
        let Some(n) = self.displays.get(&new).filter(|_| built != new) else {
            return false;
        };
        let Some(b) = self.displays.get(&built) else {
            return true;
        };
        let row = |sound: &u32| self.rows.contains_key(sound).then_some(*sound);
        n.extended != b.extended
            || n.model != b.model
            || row(&n.sound) != self.display_to_sound.get(&built).and_then(row)
    }

    /// The voice set for a `CreatureModelData` id through its own `SoundID` (col 13), with no
    /// display step and no fallback: `SMSG_PET_DISMISS_SOUND` names a model, and the reference
    /// resolves it so (the model row's `+0x34`, then that sound row).
    pub fn for_model(&self, model_id: u32) -> Option<&CreatureVoice> {
        self.rows.get(self.model_to_sound.get(&model_id)?)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
}

pub(crate) fn csd_schema() -> Schema {
    let mut s = Schema::new("CreatureSoundData");
    for i in 0..38 {
        let ty = if matches!(i, 31 | 32) {
            FieldType::Float32
        } else {
            FieldType::UInt32
        };
        s.add_field(SchemaField::new(format!("f{i}"), ty));
    }
    s
}

/// Read the three tables off the patch chain into the joined catalog.
pub fn load_creature_voice_catalog(chain: &mut Chain) -> Result<CreatureVoiceCatalog> {
    let bytes = chain
        .read_file("DBFilesClient\\CreatureSoundData.dbc")
        .context("reading CreatureSoundData.dbc")?;
    let rs = parse(&bytes, csd_schema(), "CreatureSoundData")?;
    let mut rows = HashMap::with_capacity(rs.records().len());
    for r in rs.records() {
        let Some(id) = u32_at(r, 0) else { continue };
        let g = |i: usize| u32_at(r, i).unwrap_or(0);
        let float = |i: usize| f32_at(r, i).unwrap_or(0.0);
        rows.insert(
            id,
            CreatureVoice {
                exertion: [g(1), g(2)],
                injury: [g(3), g(4), g(5)],
                death: g(6),
                stun: g(7),
                stand: g(8),
                footstep_class: g(9),
                aggro: g(10),
                wing_flap: g(11),
                wing_glide: g(12),
                alert: g(13),
                fidget: [g(14), g(15), g(16), g(17), g(18)],
                custom_attack: [g(19), g(20), g(21), g(22)],
                loop_sound: g(24),
                impact_type: g(25),
                jump_start: g(26),
                jump_end: g(27),
                pet_attack: g(28),
                pet_order: g(29),
                pet_dismiss: g(30),
                taxi_call_delay: [float(31), float(32)],
                birth: g(33),
                directed_cast: g(34),
                submerge: g(35),
                submerged: g(36),
                pet_row: g(37),
            },
        );
    }

    let bytes = chain
        .read_file("DBFilesClient\\CreatureModelData.dbc")
        .context("reading CreatureModelData.dbc")?;
    let rs = parse(
        &bytes,
        creature_model_data_schema(&LAYOUTS.creature_model_data),
        "CreatureModelData",
    )?;
    let mut model_to_sound = HashMap::new();
    for r in rs.records() {
        if let (Some(id), Some(sound)) = (u32_at(r, 0), u32_at(r, 13)) {
            if sound != 0 {
                model_to_sound.insert(id, sound);
            }
        }
    }

    let bytes = chain
        .read_file("DBFilesClient\\CreatureDisplayInfo.dbc")
        .context("reading CreatureDisplayInfo.dbc")?;
    let rs = parse(
        &bytes,
        creature_display_info_schema(&LAYOUTS.creature_display_info),
        "CreatureDisplayInfo",
    )?;
    let mut display_to_sound = HashMap::new();
    let mut displays = HashMap::with_capacity(rs.records().len());
    for r in rs.records() {
        let (Some(id), Some(sound), Some(model)) = (u32_at(r, 0), u32_at(r, 2), u32_at(r, 1))
        else {
            continue;
        };
        let extended = u32_at(r, 3).unwrap_or(0);
        displays.insert(
            id,
            DisplayRow {
                model,
                sound,
                extended,
            },
        );
        // The display's own `SoundID` wins; 0 falls back to the model's.
        let sound = if sound != 0 {
            Some(sound)
        } else {
            model_to_sound.get(&model).copied()
        };
        if let Some(sound) = sound {
            display_to_sound.insert(id, sound);
        }
    }
    Ok(CreatureVoiceCatalog {
        display_to_sound,
        displays,
        model_to_sound,
        rows,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rebuild's gate (`0x72a480`) over the install's rows.
    #[test]
    fn a_rebuild_needs_another_extra_row_model_or_sound_row() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_voice_catalog(&mut chain).expect("load creature voices");
        // One model, `SoundID` 0 on both: the model's row is not the new display's own.
        assert!(cat.rebuilds(69, 171));
        // One model, one `SoundID`.
        assert!(!cat.rebuilds(17191, 18848));
        // One model, another `SoundID`.
        assert!(cat.rebuilds(17191, 17674));
        // Another model.
        assert!(cat.rebuilds(17191, 69));
        assert!(!cat.rebuilds(69, 69));
    }

    #[test]
    fn real_creature_voice_resolves() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_voice_catalog(&mut chain).expect("load creature voices");
        assert_eq!(cat.len(), 1306, "all CreatureSoundData rows load");

        let v = cat.for_display(26).expect("display 26 has a voice");
        assert_eq!(v.death, 314);
        assert_eq!(v.exertion, [312, 0]);
        assert_eq!(v.footstep_class, 8);
        assert_eq!(v.aggro, 694);

        // The model fallback: the Elwynn wolf (903) and a human male (49) have display `SoundID` 0.
        let wolf = cat.for_display(903).expect("wolf resolves via the model");
        assert_eq!(wolf.footstep_class, 8);
        let human = cat
            .for_display(49)
            .expect("human male resolves via the model");
        assert_eq!(human.footstep_class, 7);
    }
    /// The eight rows with a fifth fidget kit, the taxi call, and their delays (columns 18, 31, 32).
    #[test]
    fn the_taxi_mounts_carry_a_call_and_its_delays() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_voice_catalog(&mut chain).expect("load creature voices");
        let mut calls: Vec<(u32, [f32; 2])> = cat
            .rows
            .iter()
            .filter(|(_, v)| v.fidget[4] != 0)
            .map(|(id, v)| (*id, v.taxi_call_delay))
            .collect();
        calls.sort_unstable_by_key(|c| c.0);
        let slow = [30.0, 60.0];
        assert_eq!(
            calls,
            [
                (85, slow),
                (90, slow),
                (145, slow),
                (308, slow),
                (508, slow),
                (2228, slow),
                (2236, [10.0, 30.0]),
                (2614, slow),
            ]
        );
    }

    /// A voice that names another for a pet gives it that row; every other pet keeps its own.
    #[test]
    fn a_pets_voice_is_the_one_its_row_names() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_voice_catalog(&mut chain).expect("load creature voices");
        let mut named = 0;
        for (&display, sound) in &cat.display_to_sound {
            let (Some(own), Some(pet)) = (cat.for_display(display), cat.for_pet(display)) else {
                assert!(!cat.rows.contains_key(sound), "display {display}");
                continue;
            };
            let other = own.pet_row != 0;
            named += usize::from(other);
            assert_eq!(!std::ptr::eq(own, pet), other, "display {display}");
        }
        assert!(named > 0);
    }

    /// Only the demon voices (and one test row) carry columns 28-30, and their kits are named
    /// `_KILL`, `_ORDER` and `_DISMISS` in column order; a hunter pet's are 0, so it is silent,
    /// as in the reference.
    #[test]
    fn only_the_demon_voices_carry_pet_barks() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_voice_catalog(&mut chain).expect("load creature voices");
        let kits = crate::load_sound_kit_catalog(&mut chain).expect("load SoundEntries");

        let named = |id: u32| kits.get(id).map(|k| k.name.clone()).unwrap_or_default();
        let mut carrying: Vec<(u32, String, String, String)> = cat
            .rows
            .iter()
            .filter(|(_, v)| v.pet_attack != 0 || v.pet_order != 0 || v.pet_dismiss != 0)
            .map(|(id, v)| {
                (
                    *id,
                    named(v.pet_attack),
                    named(v.pet_order),
                    named(v.pet_dismiss),
                )
            })
            .collect();
        carrying.sort_unstable();
        // Casing is the file's own; the kit lookup is case-insensitive.
        assert_eq!(
            carrying,
            vec![
                (
                    11,
                    "A_IMP_KILL".into(),
                    "A_IMP_ORDER".into(),
                    "A_Imp_Dismiss".into()
                ),
                (
                    37,
                    "A_SUCCUBUS_KILL".into(),
                    "A_SUCCUBUS_ORDER".into(),
                    "A_SUCCUBUS_DISMISS".into()
                ),
                (
                    68,
                    "A_DOOMGUARD_KILL".into(),
                    "A_DOOMGUARD_ORDER".into(),
                    "A_DOOMGUARD_DISMISS01".into()
                ),
                (
                    162,
                    "A_VOIDWALKER_KILL".into(),
                    "A_VOIDWALKER_ORDER".into(),
                    "A_VOIDWALKER_DISMISS".into()
                ),
                (
                    348,
                    "A_IMP_KILL".into(),
                    "A_IMP_ORDER".into(),
                    "A_Imp_Dismiss".into()
                ),
                (
                    488,
                    "A_DOOMGUARD_KILL".into(),
                    "A_DOOMGUARD_ORDER".into(),
                    "A_DOOMGUARD_DISMISS01".into()
                ),
                (
                    2257,
                    "TEST Craig Steele".into(),
                    "TEST Craig Steele".into(),
                    "TEST Craig Steele".into()
                ),
            ],
        );

        let imp = cat.for_display(904).expect("an imp display resolves");
        assert_eq!(
            (imp.pet_attack, imp.pet_order, imp.pet_dismiss),
            (9097, 9098, 9096)
        );
        let wolf = cat.for_display(903).expect("the Elwynn wolf resolves");
        assert_eq!(
            (wolf.pet_attack, wolf.pet_order, wolf.pet_dismiss),
            (0, 0, 0)
        );

        // The dismiss sound's model join reaches the imp's row too.
        let by_model = cat
            .for_model(
                *cat.model_to_sound
                    .iter()
                    .find(|(_, s)| **s == 11)
                    .expect("a model resolves the imp voice")
                    .0,
            )
            .expect("model join");
        assert_eq!(by_model.pet_dismiss, 9096);
    }
}
