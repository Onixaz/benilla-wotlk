//! Creature display resolution: a `displayId` to its M2, skin textures and scale through
//! `CreatureDisplayInfo` and `CreatureModelData`. A humanoid NPC's look is not on the wire: it
//! comes from `CreatureDisplayInfoExtra` and a baked atlas under `Textures\BakedNpcTextures\`.

use std::collections::HashMap;

use crate::dbc_layout;
use crate::Chain;
use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::dbc::{f32_at, parse, str_at, u32_at};

const CREATURE_MODEL_DATA: &str = "DBFilesClient\\CreatureModelData.dbc";
const CREATURE_DISPLAY_INFO: &str = "DBFilesClient\\CreatureDisplayInfo.dbc";
const CREATURE_DISPLAY_INFO_EXTRA: &str = "DBFilesClient\\CreatureDisplayInfoExtra.dbc";
const CHR_RACES: &str = "DBFilesClient\\ChrRaces.dbc";

/// A resolved creature display: model, scale, skins and, for a humanoid NPC, its appearance.
#[derive(Debug, Clone)]
pub struct CreatureModel {
    /// `.mdx` path (the M2 loader maps it to `.m2`), e.g. `Creature\Basilisk\Basilisk.mdx`.
    pub model_path: String,
    /// `CreatureModelData.modelScale * CreatureDisplayInfo.creatureModelScale`.
    pub scale: f32,
    /// `textureVariation[0..2]`, bare names found beside the model, for its `Monster1/2/3` slots; a
    /// humanoid NPC's body build never reads them.
    pub textures: [Option<String>; 3],
    /// A character-model NPC's appearance; `None` for a plain creature (`ExtendedDisplayInfoID` 0).
    pub npc_appearance: Option<NpcAppearance>,
    /// `CreatureDisplayInfo.BloodLevel` (+0x28), tier 1 of the reference's `UnitBloodLevels` row
    /// resolve, which [`crate::BloodCatalog::level_key`] performs.
    pub blood_display: i32,
    /// `CreatureModelData.BloodID` (+0x14), tier 2 of the same resolve: `−1` is a miss that falls
    /// through to tier 3, not bloodlessness.
    pub blood_model: i32,
    /// `CreatureModelData.collisionHeight`, in raw model units.
    pub collision_height: f32,
    /// The display's particle colour override (`ParticleColorID`, `0x4f20c0` → `0x4ea9e0`);
    /// `None` for id 0.
    pub particle_colors: Option<crate::ParticleColors>,
}

/// A character-model NPC's appearance, from `CreatureDisplayInfoExtra.dbc`. `skin` and `face` are
/// already in the baked atlas; they serve the live composite when a row has no bake name.
#[derive(Debug, Clone)]
pub struct NpcAppearance {
    pub race: u8,
    pub sex: u8,
    pub skin: u8,
    pub face: u8,
    pub hair_style: u8,
    pub hair_color: u8,
    pub facial_hair: u8,
    /// Worn `ItemDisplayInfo` ids (fields 8..17), 0 = empty, by body slot: head, shoulder, shirt,
    /// chest, belt, pants, boots, wrist, gloves, tabard.
    pub equipment: [u32; 10],
    /// The cape's `ItemDisplayInfo` id, the eleventh `NPCItemDisplay` slot (field 18); 0 = none.
    pub cape: u32,
    /// The baked body atlas under `Textures\BakedNpcTextures\`; `None` composites the body live.
    pub bake_name: Option<String>,
    /// `Flags` (field 19); bit 0x1 lets a player in this display wear items (`0x7202c0`).
    pub flags: u32,
}

/// One CreatureDisplayInfo row (the parts we use).
#[derive(Debug, Clone, Default)]
struct DisplayRow {
    model_id: u32,
    /// `ExtendedDisplayInfoID`: the `CreatureDisplayInfoExtra` key; 0 = none.
    extended_id: u32,
    scale: f32,
    textures: [Option<String>; 3],
    /// `BloodLevel` (field 11), a per-display `UnitBloodLevels` override; 0 names no row.
    blood_level: u32,
    /// `SizeClass` (field 10, +0x28), the display's override, read signed: `−1` defers to the model.
    size_class: i32,
    /// `CreatureModelAlpha` (field 5, +0x14), 0..=255: the `baseAlpha` of the reference's unit
    /// alpha product (× 1/255), which is a flat 1.0 for players.
    model_alpha: u32,
    /// `ParticleColorID` (field 13), a `ParticleColor.dbc` key; 0 = none.
    particle_color: u32,
}

/// One CreatureModelData row (the parts we use).
#[derive(Debug, Clone, Default)]
struct ModelRow {
    path: String,
    scale: f32,
    /// `Flags` (field 1); bit 0x2 is the no-breath flag.
    flags: u32,
    /// `SizeClass` (field 3, +0x0c), 0 Small to 4 Colossal, read signed like the display's.
    size_class: i32,
    /// `BloodID`, read signed: `−1` is a tier-2 miss, not bloodlessness.
    blood: i32,
    /// `FootprintTextureID` (field 6), read signed: `−1` leaves no prints.
    footprint_texture: i32,
    /// `FootprintTextureLength`/`Width` (fields 7/8), in inches (× 1/36 to yards). The length is
    /// the print's side across the walk: see [`CreatureCatalog::footprint`].
    footprint_length: f32,
    footprint_width: f32,
    /// `collisionHeight` (field 15), raw model units.
    collision_height: f32,
    /// `CollisionWidth` (field 14), raw model units.
    collision_width: f32,
    /// `MountHeight` (field 16, `+0x40`), raw model units: a rider's seat over the mount.
    mount_height: f32,
    /// `FoleyMaterialID` (field 10): the reference reads `[unit+0xb3c]+0x28`, field 10 of 16.
    foley_material: u32,
    /// `FootstepShakeSize`/`DeathThudShakeSize` (fields 11/12), `CameraShakes.dbc` ids; 0 = none.
    footstep_shake: u32,
    death_thud_shake: u32,
    /// `MissileCollisionRadius`, `…Push` and `…Raise` (fields 25-27).
    missile_collision: [f32; 3],
    /// `GeoBoxMin` and `GeoBoxMax` (fields 17-22, `+0x44`-`+0x58`), raw model units, WoW axes.
    geo_box: [[f32; 3]; 2],
    /// `WorldEffectScale` (field 23, `+0x5c`): the size of an effect planted on the unit
    /// (`0x6f79a4`).
    world_effect_scale: f32,
}

/// A model's missile hit sphere inputs (`0x6fbff0`), before the unit's scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MissileCollision {
    /// `MissileCollisionRadius`; 0 takes half the collision height.
    pub radius: f32,
    /// `MissileCollisionPush`: the sphere moves back along the missile's flight by this.
    pub push: f32,
    /// `MissileCollisionRaise`: the sphere rises by this.
    pub raise: f32,
    /// `collisionHeight`, raw model units.
    pub collision_height: f32,
}

/// A footprint decal: the `FootprintTextures.dbc` key and the texture's size on the ground in
/// yards, across the facing and along it, before the unit's scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FootprintParams {
    pub texture_id: u32,
    pub across: f32,
    pub along: f32,
}

/// The creature display tables; `Default` is empty, which consumers treat as a failed load.
#[derive(Default)]
pub struct CreatureCatalog {
    display: HashMap<u32, DisplayRow>,
    models: HashMap<u32, ModelRow>,
    extra: HashMap<u32, NpcAppearance>,
    /// `ChrRaces` id → (male, female) body display, the extra display scale's key (`0x71c050`).
    race_displays: HashMap<u32, (u32, u32)>,
    particle_colors: crate::ParticleColorTable,
}

/// A unit's model scale from its DBC product (`0x71c110`): a product `<= 0` is 1.0, and the family
/// term, when the unit has one, wins when larger and always on a pet (`UNIT_FIELD_PETNUMBER`).
pub fn compose_unit_model_scale(product: f32, family: Option<f32>, is_pet: bool) -> f32 {
    let scale = if product <= 0.0 { 1.0 } else { product };
    match family {
        Some(f) if f > scale || is_pet => f,
        _ => scale,
    }
}

/// The selection ring's radius for a box with no width and no depth, at any scale (`0x720374`).
const EMPTY_BOX_RING: f32 = 1.2;
/// The widest selection ring (`0x7203e5`).
const RING_MAX: f32 = 10.0;

/// A unit's selection ring radius in yards (`0x720330`), from its box
/// ([`CreatureCatalog::unit_box`]) and its true scale: the root of half the box's diagonal over the
/// ground, scaled, so a unit of four times the scale has a ring of twice the radius. Past 5 yd the
/// half diagonal adds 0.06 of the square of the rest (`0x7203be`-`0x7203d5`).
pub fn ring_radius([min, max]: [[f32; 3]; 2], scale: f32) -> f32 {
    let (dx, dy) = (max[0] - min[0], max[1] - min[1]);
    // `0x9ea27c`.
    if dx.abs() < f32::EPSILON * 2.0 && dy.abs() < f32::EPSILON * 2.0 {
        return EMPTY_BOX_RING;
    }
    let half = 0.5 * dx.hypot(dy) * scale;
    let past = (half - 5.0).max(0.0);
    (half.sqrt() + 0.06 * past * past).min(RING_MAX)
}

impl CreatureCatalog {
    /// One display per `(display id, MountHeight, GeoBoxMin and GeoBoxMax)`, all at scale 1.
    pub fn from_geo_boxes(rows: impl IntoIterator<Item = (u32, f32, [[f32; 3]; 2])>) -> Self {
        let mut catalog = Self::default();
        for (id, mount_height, geo_box) in rows {
            let model = ModelRow {
                scale: 1.0,
                mount_height,
                geo_box,
                ..Default::default()
            };
            let display = DisplayRow {
                model_id: id,
                scale: 1.0,
                ..Default::default()
            };
            catalog.models.insert(id, model);
            catalog.display.insert(id, display);
        }
        catalog
    }

    /// One display per `(display id, CreatureModelData.ModelScale, CreatureDisplayInfo
    /// CreatureModelScale, CreatureModelAlpha)`.
    pub fn from_scales_and_alphas(rows: impl IntoIterator<Item = (u32, f32, f32, u32)>) -> Self {
        let mut catalog = Self::default();
        for (id, model_scale, scale, model_alpha) in rows {
            let model = ModelRow {
                scale: model_scale,
                ..Default::default()
            };
            let display = DisplayRow {
                model_id: id,
                scale,
                model_alpha,
                ..Default::default()
            };
            catalog.models.insert(id, model);
            catalog.display.insert(id, display);
        }
        catalog
    }

    /// One display per `(display id, WorldEffectScale, creatureModelScale)`.
    pub fn from_effect_scales(rows: impl IntoIterator<Item = (u32, f32, f32)>) -> Self {
        let mut catalog = Self::default();
        for (id, world_effect_scale, scale) in rows {
            let model = ModelRow {
                scale: 1.0,
                world_effect_scale,
                ..Default::default()
            };
            let display = DisplayRow {
                model_id: id,
                scale,
                ..Default::default()
            };
            catalog.models.insert(id, model);
            catalog.display.insert(id, display);
        }
        catalog
    }

    /// One display per `(display id, CreatureModelData.Flags, extra row's Flags)`, the extra row
    /// (keyed by the display id) only where its flags are given.
    pub fn from_worn_flags(rows: impl IntoIterator<Item = (u32, u32, Option<u32>)>) -> Self {
        let mut catalog = Self::default();
        for (id, flags, extra_flags) in rows {
            let model = ModelRow {
                scale: 1.0,
                flags,
                ..Default::default()
            };
            let display = DisplayRow {
                model_id: id,
                extended_id: extra_flags.map_or(0, |_| id),
                scale: 1.0,
                ..Default::default()
            };
            if let Some(flags) = extra_flags {
                catalog.extra.insert(
                    id,
                    NpcAppearance {
                        race: 0,
                        sex: 0,
                        skin: 0,
                        face: 0,
                        hair_style: 0,
                        hair_color: 0,
                        facial_hair: 0,
                        equipment: [0; 10],
                        cape: 0,
                        bake_name: None,
                        flags,
                    },
                );
            }
            catalog.models.insert(id, model);
            catalog.display.insert(id, display);
        }
        catalog
    }

    /// The size a display's model row gives an effect planted on its unit; 1 with no row.
    pub fn world_effect_scale(&self, display_id: u32) -> f32 {
        self.display
            .get(&display_id)
            .and_then(|row| self.models.get(&row.model_id))
            .map_or(1.0, |m| m.world_effect_scale)
    }

    /// One display per `(display id, Flags, FootprintTextureID, shake id)`: a yard square of print,
    /// and the shake for a step and for the death thud alike.
    pub fn from_footfalls(rows: impl IntoIterator<Item = (u32, u32, i32, u32)>) -> Self {
        let mut catalog = Self::default();
        for (id, flags, footprint_texture, shake) in rows {
            let model = ModelRow {
                scale: 1.0,
                flags,
                footprint_texture,
                footprint_length: 36.0,
                footprint_width: 18.0,
                footstep_shake: shake,
                death_thud_shake: shake,
                ..Default::default()
            };
            let display = DisplayRow {
                model_id: id,
                scale: 1.0,
                ..Default::default()
            };
            catalog.models.insert(id, model);
            catalog.display.insert(id, display);
        }
        catalog
    }

    /// A display's own `creatureModelScale`, the mount scale law: a mounted unit's true scale takes
    /// the mount display's column alone (`0x73d5d0`), without its `modelScale`.
    pub fn display_scale(&self, display_id: u32) -> Option<f32> {
        self.display.get(&display_id).map(|r| r.scale)
    }

    /// A display's footstep camera shake, a `CameraShakes.dbc` id (`FootstepShakeSize`).
    pub fn footstep_shake(&self, display_id: u32) -> Option<u32> {
        let row = self.display.get(&display_id)?;
        let id = self.models.get(&row.model_id)?.footstep_shake;
        (id != 0).then_some(id)
    }

    /// A display's camera shake as the body lands (`DeathThudShakeSize`).
    pub fn death_thud_shake(&self, display_id: u32) -> Option<u32> {
        let row = self.display.get(&display_id)?;
        let id = self.models.get(&row.model_id)?.death_thud_shake;
        (id != 0).then_some(id)
    }

    /// A display's audible size class, 0 Small to 4 Colossal, the axis of
    /// [`crate::DeathThudCatalog`]. The display's `SizeClass` wins and only its `−1` defers to the
    /// model's; `None` when both are `−1`, which the reference's unsigned `>= 5` gate also
    /// silences.
    pub fn size_class(&self, display_id: u32) -> Option<u32> {
        let row = self.display.get(&display_id)?;
        let class = match row.size_class {
            -1 => self.models.get(&row.model_id)?.size_class,
            c => c,
        };
        u32::try_from(class).ok()
    }

    /// Every model row naming a shake: `(model id, path, footstep id, death-thud id)`.
    pub fn shaking_models(&self) -> impl Iterator<Item = (u32, &str, u32, u32)> + '_ {
        self.models
            .iter()
            .filter(|(_, m)| m.footstep_shake != 0 || m.death_thud_shake != 0)
            .map(|(id, m)| (*id, m.path.as_str(), m.footstep_shake, m.death_thud_shake))
    }

    /// Every model path: being a creature model decides whether an M2's animation events reach
    /// the unit's anim-event handler.
    pub fn model_paths(&self) -> impl Iterator<Item = &str> + '_ {
        self.models.values().map(|m| m.path.as_str())
    }

    /// Every model row as `(model id, path, SizeClass)`; most displays override the column.
    pub fn sized_models(&self) -> impl Iterator<Item = (u32, &str, i32)> + '_ {
        self.models
            .iter()
            .map(|(id, m)| (*id, m.path.as_str(), m.size_class))
    }

    /// Every display as `(display id, model id)`.
    pub fn display_models(&self) -> impl Iterator<Item = (u32, u32)> + '_ {
        self.display.iter().map(|(id, r)| (*id, r.model_id))
    }

    /// `modelScale × creatureModelScale`, without the extra display scale: the character-select
    /// pet's product and a corpse's display scale (`0x705ac0`).
    pub fn model_scale(&self, display_id: u32) -> Option<f32> {
        let row = self.display.get(&display_id)?;
        let model = self.models.get(&row.model_id)?;
        Some(model.scale * row.scale)
    }

    /// The extra display scale (`0x71c050`): a character-model display takes its race's body
    /// display's `creatureModelScale` (male for sex 0, female for 1); 1.0 on any miss.
    fn extra_display_scale(&self, row: &DisplayRow) -> f32 {
        let Some(extra) = self.extra.get(&row.extended_id) else {
            return 1.0;
        };
        let Some(&(male, female)) = self.race_displays.get(&u32::from(extra.race)) else {
            return 1.0;
        };
        let body = match extra.sex {
            0 => male,
            1 => female,
            _ => 0,
        };
        self.display.get(&body).map_or(1.0, |r| r.scale)
    }

    /// A unit's model scale for a display (`0x722ae0` → `0x71c110`): extra display scale ×
    /// `creatureModelScale` × `modelScale`, composed with the family term by
    /// [`compose_unit_model_scale`]; 1.0 when the display or its model row is missing.
    pub fn unit_model_scale(&self, display_id: u32, family: Option<f32>, is_pet: bool) -> f32 {
        let Some(row) = self.display.get(&display_id) else {
            return 1.0;
        };
        let Some(model) = self.models.get(&row.model_id) else {
            return 1.0;
        };
        let product = self.extra_display_scale(row) * row.scale * model.scale;
        compose_unit_model_scale(product, family, is_pet)
    }

    /// `CreatureModelAlpha / 255`, the first factor of the unit alpha product.
    pub fn display_base_alpha(&self, display_id: u32) -> Option<f32> {
        self.display
            .get(&display_id)
            .map(|r| f32::from(r.model_alpha.min(255) as u8) / 255.0)
    }

    /// `CreatureModelData.collisionHeight`, the `h` of every depth line (swim `0.75·h`, splash
    /// `0.4·h`, foam gate `2·h`, read against the movement block's `+0xb4`). It is the M2's
    /// collision-box Z extent, pre-scale: the prism is this × the native display's model scale ×
    /// `max(OBJECT_FIELD_SCALE_X, 1)` (`0x726061`). A miss takes the constructor default,
    /// `2.0277777`.
    pub fn collision_height(&self, display_id: u32) -> Option<f32> {
        let row = self.display.get(&display_id)?;
        Some(self.models.get(&row.model_id)?.collision_height)
    }

    /// A display's `CreatureModelData.CollisionWidth`, pre-scale: the movement box's width,
    /// half of which times the scale is its radius (`0x6e95af`).
    pub fn collision_width(&self, display_id: u32) -> Option<f32> {
        let row = self.display.get(&display_id)?;
        Some(self.models.get(&row.model_id)?.collision_width)
    }

    /// A mount display's `CreatureModelData.MountHeight`, pre-scale: the rider's box rises by it
    /// (`0x72a5e7`, `0x73d8b4`).
    pub fn mount_height(&self, display_id: u32) -> Option<f32> {
        let row = self.display.get(&display_id)?;
        Some(self.models.get(&row.model_id)?.mount_height)
    }

    /// A display's stand height before the unit's true scale: its geometry box's Z extent
    /// (`0x717ad0`).
    pub fn stand_height(&self, display_id: u32) -> Option<f32> {
        let row = self.display.get(&display_id)?;
        let [low, high] = self.models.get(&row.model_id)?.geo_box;
        Some(high[2] - low[2])
    }

    /// A unit's box, `[min, max]` before its model's scale (`0x71ed80`): its display's geometry box
    /// (`0x71edb3`), and mounted, that box raised by the mount's `MountHeight` less half its own
    /// height (`0x71ee30`-`0x71ee54`), joined with the mount's (`0x71ee57`). Zero with no row.
    pub fn unit_box(&self, display: Option<u32>, mount: Option<u32>) -> [[f32; 3]; 2] {
        let model = |id: Option<u32>| self.models.get(&self.display.get(&id?)?.model_id);
        let own = model(display).map_or([[0.0; 3]; 2], |m| m.geo_box);
        let Some(mount) = model(mount) else {
            return own;
        };
        let [mut min, mut max] = own;
        let rise = mount.mount_height - (max[2] - min[2]) * 0.5;
        min[2] += rise;
        max[2] += rise;
        let [mount_min, mount_max] = mount.geo_box;
        [
            std::array::from_fn(|i| min[i].min(mount_min[i])),
            std::array::from_fn(|i| max[i].max(mount_max[i])),
        ]
    }

    /// A display's missile hit sphere inputs, `CreatureModelData` fields 15 and 25-27.
    pub fn missile_collision(&self, display_id: u32) -> Option<MissileCollision> {
        let row = self.display.get(&display_id)?;
        let model = self.models.get(&row.model_id)?;
        let [radius, push, raise] = model.missile_collision;
        Some(MissileCollision {
            radius,
            push,
            raise,
            collision_height: model.collision_height,
        })
    }

    /// A display's foley material (`Material.dbc`), the creature half of the footfall rustle: the
    /// reference hands `[[unit+0xb3c]+0x28]`, while a player reads its chest. Every shipped row is
    /// 0, so an NPC's silent armor is the data, not a bug.
    pub fn foley_material(&self, display_id: u32) -> Option<u32> {
        let row = self.display.get(&display_id)?;
        Some(self.models.get(&row.model_id)?.foley_material)
    }

    /// Whether the model may wear the `$BTH` breath effects: `CreatureModelData.Flags & 0x2`
    /// suppresses them (`0x600003`, the row at `[unit+0xb3c]`); an unknown display breathes.
    pub fn breathes(&self, display_id: u32) -> bool {
        self.display
            .get(&display_id)
            .and_then(|row| self.models.get(&row.model_id))
            .is_none_or(|m| m.flags & 0x2 == 0)
    }

    /// Whether a mount of this model jumps standing still: `CreatureModelData.Flags & 0x400`
    /// (`0x72ec25`).
    pub fn mount_jumps_when_still(&self, display_id: u32) -> bool {
        self.display
            .get(&display_id)
            .and_then(|row| self.models.get(&row.model_id))
            .is_some_and(|m| m.flags & 0x400 != 0)
    }

    /// Whether the model plays every anim on the whole body: `CreatureModelData.Flags & 0x8`
    /// (`0x72db73`, `0x73e6dc`).
    pub fn plays_whole_body(&self, display_id: u32) -> bool {
        self.display
            .get(&display_id)
            .and_then(|row| self.models.get(&row.model_id))
            .is_some_and(|m| m.flags & 0x8 != 0)
    }

    /// Whether a unit of this display never brightens under the mouse or as the target:
    /// `CreatureModelData.Flags & 0x40` (`0x72db8f`, `0x73e70c`).
    pub fn refuses_highlight(&self, display_id: u32) -> bool {
        self.display
            .get(&display_id)
            .and_then(|row| self.models.get(&row.model_id))
            .is_some_and(|m| m.flags & 0x40 != 0)
    }

    /// Whether the model drops hand-attached effects: `CreatureModelData.Flags & 0x10` (`0x6f8d6e`).
    pub fn hides_hand_effects(&self, display_id: u32) -> bool {
        self.display
            .get(&display_id)
            .and_then(|row| self.models.get(&row.model_id))
            .is_some_and(|m| m.flags & 0x10 != 0)
    }

    /// Whether a unit of this display leaves footprints at all: `CreatureModelData.Flags & 0x20`
    /// forbids it, on a mount too (`0x723b14`).
    pub fn may_leave_footprints(&self, display_id: u32) -> bool {
        self.display
            .get(&display_id)
            .and_then(|row| self.models.get(&row.model_id))
            .is_none_or(|m| m.flags & 0x20 == 0)
    }

    /// Whether a unit of this display's steps spray and splash: `CreatureModelData.Flags & 1`
    /// forbids it, on a mount too (`0x723bcd`).
    pub fn may_spray(&self, display_id: u32) -> bool {
        self.display
            .get(&display_id)
            .and_then(|row| self.models.get(&row.model_id))
            .is_none_or(|m| m.flags & 1 == 0)
    }

    /// A display's footprint decal, fields 6..=8; `None` for a `−1` texture or a 0×0 print.
    ///
    /// The columns' names mislead: `FootprintTextureLength` is the side **across** the walk and
    /// `FootprintTextureWidth` the one along it. `0x73e5cf`-`0x73e5ea` stores them in that order,
    /// width first, and `0x79f760` shrinks the texture's v, heel to toe, to the first. The texture
    /// covers a box of `0.66` (`0xa3e9b4`) times the size to each side of the foot (`0x79f6f0`).
    pub fn footprint(&self, display_id: u32) -> Option<FootprintParams> {
        let row = self.display.get(&display_id)?;
        let model = self.models.get(&row.model_id)?;
        let texture_id = u32::try_from(model.footprint_texture).ok()?;
        /// Yards an inch of the columns covers.
        const SPAN: f32 = 2.0 * 0.66 / 36.0;
        let across = model.footprint_length * SPAN;
        let along = model.footprint_width * SPAN;
        (across > 0.0 && along > 0.0).then_some(FootprintParams {
            texture_id,
            across,
            along,
        })
    }

    /// Resolve an NPC display id to its model.
    pub fn model(&self, display_id: u32) -> Option<CreatureModel> {
        let row = self.display.get(&display_id)?;
        let model = self.models.get(&row.model_id)?;
        // A non-zero `ExtendedDisplayInfoID` with an extra row marks a character-model NPC.
        let npc_appearance = (row.extended_id != 0)
            .then(|| self.extra.get(&row.extended_id).cloned())
            .flatten();
        Some(CreatureModel {
            model_path: model.path.clone(),
            scale: model.scale * row.scale,
            textures: row.textures.clone(),
            npc_appearance,
            blood_display: row.blood_level as i32,
            blood_model: model.blood,
            collision_height: model.collision_height,
            particle_colors: self.particle_colors.resolve(row.particle_color),
        })
    }

    /// The `(race, sex)` of a display's `CreatureDisplayInfoExtra` row, the unit's display override
    /// (`[unit+0xb38]`); `None` for a display with no extra row.
    pub fn display_race_sex(&self, display_id: u32) -> Option<(u8, u8)> {
        let extra = self.display.get(&display_id)?.extended_id;
        let row = (extra != 0).then(|| self.extra.get(&extra)).flatten()?;
        Some((row.race, row.sex))
    }

    /// A player in this display wears items, the first leg of the form gate (`0x7202c0`):
    /// `CreatureModelData.Flags & 0x4` and its extra row's `Flags & 0x1`.
    pub fn wears_items(&self, display_id: u32) -> bool {
        let Some(row) = self.display.get(&display_id) else {
            return false;
        };
        let model = self
            .models
            .get(&row.model_id)
            .is_some_and(|m| m.flags & 0x4 != 0);
        model
            && self
                .extra
                .get(&row.extended_id)
                .is_some_and(|e| e.flags & 0x1 != 0)
    }

    /// Number of display entries (for logging/diagnostics).
    pub fn len(&self) -> usize {
        self.display.len()
    }

    /// Whether the catalog has no display entries.
    pub fn is_empty(&self) -> bool {
        self.display.is_empty()
    }

    /// Number of appearance rows; 0 means `CreatureDisplayInfoExtra` failed to load.
    pub fn extra_len(&self) -> usize {
        self.extra.len()
    }
}

/// CreatureModelData.dbc: 28 fields in 12340; the first 16 are named, the rest read as raw words
/// (`mountHeight`, the geo box, the scales and the missile collision).
pub(crate) fn creature_model_data_schema(l: &dbc_layout::CreatureModelData) -> Schema {
    let mut s = Schema::new("CreatureModelData");
    for (name, ty) in [
        ("ID", FieldType::UInt32),
        ("Flags", FieldType::UInt32),
        ("ModelName", FieldType::String),
        ("SizeClass", FieldType::UInt32),
        ("ModelScale", FieldType::Float32),
        ("BloodID", FieldType::UInt32),
        ("FootprintTextureID", FieldType::UInt32),
        ("FootprintTextureLength", FieldType::Float32),
        ("FootprintTextureWidth", FieldType::Float32),
        ("FootprintParticleScale", FieldType::Float32),
        ("FoleyMaterialID", FieldType::UInt32),
        ("FootstepShakeSize", FieldType::UInt32),
        ("DeathThudShakeSize", FieldType::UInt32),
        ("SoundID", FieldType::UInt32),
        ("CollisionWidth", FieldType::Float32),
        ("CollisionHeight", FieldType::Float32),
    ] {
        s.add_field(SchemaField::new(name, ty));
    }
    for i in s.fields.len()..l.fields {
        s.add_field(SchemaField::new(format!("c{i}"), FieldType::UInt32));
    }
    s
}

/// CreatureDisplayInfo.dbc: 16 fields in 12340.
pub(crate) fn creature_display_info_schema(l: &dbc_layout::CreatureDisplayInfo) -> Schema {
    let mut s = Schema::new("CreatureDisplayInfo");
    for (name, ty) in [
        ("ID", FieldType::UInt32),
        ("ModelID", FieldType::UInt32),
        ("SoundID", FieldType::UInt32),
        ("ExtendedDisplayInfoID", FieldType::UInt32),
        ("CreatureModelScale", FieldType::Float32),
        ("CreatureModelAlpha", FieldType::UInt32),
        ("TextureVariation0", FieldType::String),
        ("TextureVariation1", FieldType::String),
        ("TextureVariation2", FieldType::String),
    ] {
        s.add_field(SchemaField::new(name, ty));
    }
    for i in s.fields.len()..l.fields {
        let name = match i {
            // After `PortraitTextureName` at 9: a signed size class, tested for -1.
            _ if i == l.size_class => "SizeClass".into(),
            _ if i == l.blood_level => "BloodLevel".into(),
            // Some maps label this BloodID, but its values are NPC sound ids.
            _ if i == l.npc_sound => "NPCSoundID".into(),
            _ if i == l.particle_color => "ParticleColorID".into(),
            _ => format!("c{i}"),
        };
        s.add_field(SchemaField::new(name, FieldType::UInt32));
    }
    s
}

/// CreatureDisplayInfoExtra.dbc: 21 fields, 84-byte records in 12340.
pub(crate) fn creature_display_info_extra_schema(
    l: &dbc_layout::CreatureDisplayInfoExtra,
) -> Schema {
    let mut s = Schema::new("CreatureDisplayInfoExtra");
    for (name, ty) in [
        ("ID", FieldType::UInt32),
        ("Race", FieldType::UInt32),
        ("Sex", FieldType::UInt32),
        ("SkinColor", FieldType::UInt32),
        ("FaceType", FieldType::UInt32),
        ("HairStyle", FieldType::UInt32),
        ("HairColor", FieldType::UInt32),
        ("FacialHair", FieldType::UInt32),
    ] {
        s.add_field(SchemaField::new(name, ty));
    }
    for i in 0..l.equipment_slots {
        s.add_field(SchemaField::new(format!("Equipment{i}"), FieldType::UInt32));
    }
    for i in s.fields.len()..l.fields {
        if i == l.bake_name {
            s.add_field(SchemaField::new("BakeName", FieldType::String));
        } else {
            s.add_field(SchemaField::new(format!("c{i}"), FieldType::UInt32));
        }
    }
    s
}

/// Load the creature DBCs from the patch chain into a [`CreatureCatalog`].
pub fn load_creature_catalog(chain: &mut Chain) -> Result<CreatureCatalog> {
    let layouts = &crate::dbc_layout::LAYOUTS;
    let models = {
        let bytes = chain
            .read_file(CREATURE_MODEL_DATA)
            .with_context(|| format!("reading {CREATURE_MODEL_DATA}"))?;
        let rs = parse(
            &bytes,
            creature_model_data_schema(&layouts.creature_model_data),
            "CreatureModelData",
        )?;
        let mut m = HashMap::with_capacity(rs.records().len());
        for r in rs.records() {
            if let (Some(id), Some(name)) = (u32_at(r, 0), str_at(&rs, r, 2)) {
                m.insert(
                    id,
                    ModelRow {
                        path: name,
                        scale: f32_at(r, 4).unwrap_or(1.0),
                        flags: u32_at(r, 1).unwrap_or(0),
                        size_class: u32_at(r, 3).map_or(-1, |v| v as i32),
                        blood: u32_at(r, 5).map_or(0, |v| v as i32),
                        footprint_texture: u32_at(r, 6).map_or(-1, |v| v as i32),
                        footprint_length: f32_at(r, 7).unwrap_or(0.0),
                        footprint_width: f32_at(r, 8).unwrap_or(0.0),
                        collision_height: f32_at(r, 15).unwrap_or(0.0),
                        collision_width: f32_at(r, 14).unwrap_or(0.0),
                        mount_height: f32::from_bits(u32_at(r, 16).unwrap_or(0)),
                        foley_material: u32_at(r, 10).unwrap_or(0),
                        footstep_shake: u32_at(r, 11).unwrap_or(0),
                        death_thud_shake: u32_at(r, 12).unwrap_or(0),
                        // Past the named columns the schema reads raw words.
                        missile_collision: std::array::from_fn(|i| {
                            f32::from_bits(u32_at(r, 25 + i).unwrap_or(0))
                        }),
                        geo_box: [17, 20].map(|corner| {
                            std::array::from_fn(|i| {
                                f32::from_bits(u32_at(r, corner + i).unwrap_or(0))
                            })
                        }),
                        world_effect_scale: u32_at(r, 23).map_or(1.0, f32::from_bits),
                    },
                );
            }
        }
        m
    };

    let display = {
        let bytes = chain
            .read_file(CREATURE_DISPLAY_INFO)
            .with_context(|| format!("reading {CREATURE_DISPLAY_INFO}"))?;
        let l = &layouts.creature_display_info;
        let rs = parse(
            &bytes,
            creature_display_info_schema(l),
            "CreatureDisplayInfo",
        )?;
        let mut d = HashMap::with_capacity(rs.records().len());
        for r in rs.records() {
            if let (Some(id), Some(model_id)) = (u32_at(r, 0), u32_at(r, 1)) {
                d.insert(
                    id,
                    DisplayRow {
                        model_id,
                        extended_id: u32_at(r, 3).unwrap_or(0),
                        scale: f32_at(r, 4).unwrap_or(1.0),
                        textures: [str_at(&rs, r, 6), str_at(&rs, r, 7), str_at(&rs, r, 8)],
                        blood_level: u32_at(r, l.blood_level).unwrap_or(0),
                        size_class: u32_at(r, l.size_class).map_or(-1, |v| v as i32),
                        model_alpha: u32_at(r, 5).unwrap_or(255),
                        particle_color: u32_at(r, l.particle_color).unwrap_or(0),
                    },
                );
            }
        }
        d
    };

    // Best-effort: without it only humanoid NPCs lose their skins; the caller logs `extra_len()`.
    let extra = load_creature_display_info_extra(chain).unwrap_or_default();

    // Best-effort too: without it every override resolves as a missing row.
    let particle_colors = crate::load_particle_colors(chain).unwrap_or_default();

    // Best-effort: without it every extra display scale is 1.0.
    let race_displays = load_race_displays(chain).unwrap_or_default();

    Ok(CreatureCatalog {
        display,
        models,
        extra,
        race_displays,
        particle_colors,
    })
}

/// `ChrRaces.dbc` → each race's (male, female) body display, columns 4 and 5 (`+0x10`/`+0x14`,
/// read by sex, `0x6d5c30`, `0x6dc810`).
fn load_race_displays(chain: &mut Chain) -> Result<HashMap<u32, (u32, u32)>> {
    let bytes = chain
        .read_file(CHR_RACES)
        .with_context(|| format!("reading {CHR_RACES}"))?;
    let schema = crate::characters::chr_races_schema(&crate::dbc_layout::LAYOUTS.chr_races);
    let rs = parse(&bytes, schema, "ChrRaces")?;
    Ok(rs
        .records()
        .iter()
        .filter_map(|r| {
            let id = u32_at(r, 0)?;
            Some((id, (u32_at(r, 4).unwrap_or(0), u32_at(r, 5).unwrap_or(0))))
        })
        .collect())
}

/// Load CreatureDisplayInfoExtra.dbc: `extendedDisplayInfoId` → [`NpcAppearance`].
fn load_creature_display_info_extra(chain: &mut Chain) -> Result<HashMap<u32, NpcAppearance>> {
    let bytes = chain
        .read_file(CREATURE_DISPLAY_INFO_EXTRA)
        .with_context(|| format!("reading {CREATURE_DISPLAY_INFO_EXTRA}"))?;
    let l = &crate::dbc_layout::LAYOUTS.creature_display_info_extra;
    let rs = parse(
        &bytes,
        creature_display_info_extra_schema(l),
        "CreatureDisplayInfoExtra",
    )?;
    let mut e = HashMap::with_capacity(rs.records().len());
    for r in rs.records() {
        if let Some(id) = u32_at(r, 0) {
            e.insert(
                id,
                NpcAppearance {
                    race: u32_at(r, 1).unwrap_or(0) as u8,
                    sex: u32_at(r, 2).unwrap_or(0) as u8,
                    skin: u32_at(r, 3).unwrap_or(0) as u8,
                    face: u32_at(r, 4).unwrap_or(0) as u8,
                    hair_style: u32_at(r, 5).unwrap_or(0) as u8,
                    hair_color: u32_at(r, 6).unwrap_or(0) as u8,
                    facial_hair: u32_at(r, 7).unwrap_or(0) as u8,
                    equipment: std::array::from_fn(|i| u32_at(r, l.equipment + i).unwrap_or(0)),
                    cape: u32_at(r, l.equipment + 10).unwrap_or(0),
                    bake_name: str_at(&rs, r, l.bake_name),
                    flags: u32_at(r, l.equipment + l.equipment_slots).unwrap_or(0),
                },
            );
        }
    }
    Ok(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The form gate's first leg (`0x7202ce`-`0x7202ec`): the model's `Flags & 0x4` and an extra
    /// row with `Flags & 0x1`, both; a missing row or model refuses.
    #[test]
    fn a_display_wears_items_only_with_both_flags() {
        let cat = CreatureCatalog::from_worn_flags([
            (1, 0x4, Some(0x1)),
            (2, 0x4, Some(0x0)),
            (3, 0x4, None),
            (4, 0x10, Some(0x1)),
            (5, 0x805, Some(0x3)),
        ]);
        assert!(cat.wears_items(1));
        assert!(!cat.wears_items(2), "the extra row's bit 0x1 is needed");
        assert!(!cat.wears_items(3), "a character model with no extra row");
        assert!(!cat.wears_items(4), "the model's bit 0x4 is needed");
        assert!(cat.wears_items(5), "other bits beside them don't matter");
        assert!(!cat.wears_items(6), "no display row");
    }

    /// `BloodID = −1` is a tier-2 miss, so 595 displays reach tier 3 and bleed red.
    #[test]
    fn blood_row_tiers_over_the_shipped_displays() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");
        let blood = crate::load_blood_catalog(&mut chain).expect("blood tables");

        // A tier resolves iff `level_key` finds its id with the other tier forced to miss.
        let resolves = |v: i32| {
            u32::try_from(v)
                .ok()
                .is_some_and(|k| blood.level_key(v, i32::MIN) == Some(k))
        };
        let mut tiers = [0usize; 3];
        for &display_id in cat.display.keys() {
            let Some(m) = cat.model(display_id) else {
                continue;
            };
            tiers[if resolves(m.blood_display) {
                0
            } else if resolves(m.blood_model) {
                1
            } else {
                2
            }] += 1;
        }
        assert_eq!(
            tiers,
            [79, 22851, 1332],
            "tier 1 / tier 2 / tier 3 over the 24262 shipped displays"
        );
        assert_eq!(tiers.iter().sum::<usize>(), cat.display.len());
    }

    /// Tier 3 is ordinary fauna, so its records base cannot mean no blood.
    #[test]
    fn the_tier_three_fallback_bleeds_red_on_ordinary_creatures() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");
        let blood = crate::load_blood_catalog(&mut chain).expect("blood tables");

        // Each has `BloodID = −1` and no display override: tier 3 alone resolves it.
        for path in [
            r"Creature\Quillboar\QuillBoar.mdx",
            r"Creature\Crocodile\Crocodile.mdx",
            r"Creature\GnollMelee\GnollMelee.mdx",
            r"Creature\NagaFemale\Siren.mdx",
            r"Creature\Troll\TrollMelee.mdx",
        ] {
            let mut seen = 0usize;
            for &display_id in cat.display.keys() {
                let Some(m) = cat.model(display_id) else {
                    continue;
                };
                if !m.model_path.eq_ignore_ascii_case(path) {
                    continue;
                }
                seen += 1;
                assert_eq!(
                    (m.blood_display, m.blood_model),
                    (0, -1),
                    "{path} display {display_id} is no longer a pure tier-3 case"
                );
                assert_eq!(
                    blood.level_key(m.blood_display, m.blood_model),
                    Some(1),
                    "{path} display {display_id} must fall through to the records base (RED)"
                );
            }
            assert!(seen > 0, "{path} is missing from the shipped display table");
        }

        // The records-base row draws, both facings and both sizes.
        for (front, large) in [(true, false), (true, true), (false, false), (false, true)] {
            assert!(
                blood.effect_id(1, 2, front, large).is_some(),
                "the records-base row draws nothing (front {front}, large {large})"
            );
        }
    }

    /// Nine models have two `CreatureModelData` rows that disagree about blood, eight with one side
    /// `−1`: the value is unfilled, which tier 3 handles.
    #[test]
    fn the_minus_one_blood_id_is_unfilled_data() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");

        let mut by_path: HashMap<String, Vec<i32>> = HashMap::new();
        for m in cat.models.values() {
            by_path
                .entry(m.path.to_ascii_lowercase())
                .or_default()
                .push(m.blood);
        }
        let mut split: Vec<&str> = by_path
            .iter()
            .filter(|(_, ids)| ids.contains(&-1) && ids.iter().any(|&v| v > 0))
            .map(|(p, _)| p.as_str())
            .collect();
        split.sort_unstable();
        assert_eq!(
            split.len(),
            48,
            "models whose duplicate rows disagree about blood, one of them −1: {split:?}"
        );
        assert!(
            split.iter().any(|p| p.ends_with(r"horse\horse.mdx")),
            "the Horse pair (65 and 143) is the clearest case and must be among them: {split:?}"
        );

        // Within one creature family, one model says −1 and its siblings name a colour.
        let blood_of = |needle: &str| {
            cat.models
                .values()
                .find(|m| m.path.to_ascii_lowercase().ends_with(needle))
                .unwrap_or_else(|| panic!("{needle} is not in CreatureModelData"))
                .blood
        };
        for (unspecified, sibling) in [
            (
                r"quillboar\quillboar.mdx",
                r"quillboar\quillboarwarrior.mdx",
            ),
            (r"gnollmelee\gnollmelee.mdx", r"gnollcaster\gnollcaster.mdx"),
            (r"troll\trollmelee.mdx", r"troll\troll.mdx"),
            (r"nagafemale\siren.mdx", r"nagamale\nagamale.mdx"),
        ] {
            assert_eq!(
                blood_of(unspecified),
                -1,
                "{unspecified} should be the unfilled one"
            );
            assert!(
                blood_of(sibling) > 0,
                "{sibling} should name a real colour, splitting its own family"
            );
        }
    }

    fn display_row(model_id: u32, extended_id: u32, scale: f32) -> DisplayRow {
        DisplayRow {
            model_id,
            extended_id,
            scale,
            textures: [None, None, None],
            blood_level: 0,
            size_class: -1,
            model_alpha: 255,
            particle_color: 0,
        }
    }

    fn model_row(scale: f32) -> ModelRow {
        ModelRow {
            path: String::new(),
            scale,
            flags: 0,
            size_class: -1,
            blood: 0,
            footprint_texture: -1,
            footprint_length: 0.0,
            footprint_width: 0.0,
            collision_height: 0.0,
            collision_width: 0.0,
            mount_height: 0.0,
            foley_material: 0,
            footstep_shake: 0,
            death_thud_shake: 0,
            missile_collision: [0.0; 3],
            geo_box: [[0.0; 3]; 2],
            world_effect_scale: 1.0,
        }
    }

    fn appearance(race: u8, sex: u8) -> NpcAppearance {
        NpcAppearance {
            race,
            sex,
            skin: 0,
            face: 0,
            hair_style: 0,
            hair_color: 0,
            facial_hair: 0,
            equipment: [0; 10],
            cape: 0,
            bake_name: None,
            flags: 0,
        }
    }

    /// `0x71c110`: a non-positive product is 1.0; the family term wins when larger, or on a pet.
    #[test]
    fn the_unit_model_scale_composes_the_family_term() {
        assert_eq!(compose_unit_model_scale(1.5, None, false), 1.5);
        assert_eq!(compose_unit_model_scale(0.0, None, false), 1.0);
        assert_eq!(compose_unit_model_scale(-2.0, None, true), 1.0);
        assert_eq!(
            compose_unit_model_scale(0.8, Some(1.1), false),
            1.1,
            "larger wins"
        );
        assert_eq!(
            compose_unit_model_scale(1.2, Some(0.9), false),
            1.2,
            "smaller loses"
        );
        assert_eq!(
            compose_unit_model_scale(1.2, Some(0.9), true),
            0.9,
            "a pet always takes it"
        );
        assert_eq!(compose_unit_model_scale(1.0, Some(1.0), false), 1.0);
    }

    /// `0x717ad0`: a display's stand height is its model's geometry box Z extent, before scale.
    #[test]
    fn the_stand_height_is_the_geometry_box_z_extent() {
        let mut cat = CreatureCatalog::default();
        let mut m = model_row(2.0);
        m.geo_box = [[0.0, 0.0, -0.5], [0.0, 0.0, 3.0]];
        cat.models.insert(1, m);
        cat.display.insert(10, display_row(1, 0, 1.5));
        cat.display.insert(30, display_row(99, 0, 1.0));
        assert_eq!(cat.stand_height(10), Some(3.5));
        assert_eq!(cat.stand_height(30), None, "no model row");
        assert_eq!(cat.stand_height(11), None, "no display row");
    }

    /// `0x71ed80`: the display's geometry box, a mount's joined after the rider's rises by
    /// `MountHeight` less half its height, and a missing row at either end left out.
    #[test]
    fn a_units_box_joins_its_mounts() {
        let rider = [[-0.5, -1.0, 0.0], [0.5, 1.0, 2.0]];
        let horse = [[-1.5, -0.5, -0.25], [1.0, 0.5, 1.5]];
        let cat = CreatureCatalog::from_geo_boxes([(1, 0.0, rider), (2, 1.75, horse)]);
        assert_eq!(cat.unit_box(Some(1), None), rider);
        assert_eq!(cat.unit_box(Some(1), Some(3)), rider, "no mount row");
        let joined = [[-1.5, -1.0, -0.25], [1.0, 1.0, 2.75]];
        assert_eq!(cat.unit_box(Some(1), Some(2)), joined);
        let seat = [[-1.5, -0.5, -0.25], [1.0, 0.5, 1.75]];
        assert_eq!(cat.unit_box(None, Some(2)), seat, "a rider with no row");
        assert_eq!(cat.unit_box(Some(3), None), [[0.0; 3]; 2]);
    }

    /// `0x720330`: the scale goes under the root, a box past 5 yd grows by the square of the rest
    /// up to 10 yd, and an empty box has 1.2 yd at any scale.
    #[test]
    fn the_ring_grows_by_the_root_of_the_scale() {
        // 3 by 4, a diagonal of 5.
        let cube = [[-1.0, -2.0, 0.0], [2.0, 2.0, 9.0]];
        let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-4, "{a} for {b}");
        near(ring_radius(cube, 1.0), 2.5_f32.sqrt());
        near(ring_radius(cube, 0.25), 0.625_f32.sqrt());
        near(ring_radius(cube, 2.0), 5.0_f32.sqrt());
        near(ring_radius(cube, 4.0), 10.0_f32.sqrt() + 0.06 * 25.0);
        assert_eq!(ring_radius(cube, 8.0), 10.0);
        assert_eq!(ring_radius([[0.0; 3]; 2], 2.25), 1.2);
        // A box with its corners swapped is as wide.
        near(ring_radius([cube[1], cube[0]], 1.0), 2.5_f32.sqrt());
        // No width alone is no empty box.
        near(ring_radius([[0.0; 3], [0.0, 2.0, 0.0]], 1.0), 1.0);
    }

    /// `GeoBoxMin` and `GeoBoxMax` are fields 17-22: boxes about the model's origin, the lower
    /// corner first on every axis.
    #[test]
    fn the_geometry_box_is_fields_seventeen_to_twenty_two() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");
        let boxes: Vec<_> = cat.models.values().map(|m| m.geo_box).collect();
        let ordered = |b: &&[[f32; 3]; 2]| (0..3).all(|i| b[0][i] < b[1][i]);
        let spans = |b: &&[[f32; 3]; 2]| (0..2).all(|i| b[0][i] < 0.0 && b[1][i] > 0.0);
        let filled = boxes.iter().filter(ordered).count();
        let about = boxes.iter().filter(ordered).filter(spans).count();
        assert!(filled * 10 > boxes.len() * 8, "{filled} of {}", boxes.len());
        assert!(about * 10 > filled * 9, "{about} of {filled}");
    }

    /// `0x71c050` × `creatureModelScale` × `modelScale`: a character-model display multiplies in
    /// its race's body display column by sex; a plain display, or a missing row, does not.
    #[test]
    fn the_unit_model_scale_multiplies_the_extra_display_scale() {
        let mut cat = CreatureCatalog::default();
        cat.models.insert(1, model_row(2.0));
        cat.display.insert(10, display_row(1, 0, 1.5)); // plain: 1.5 × 2.0
        cat.display.insert(11, display_row(1, 7, 1.0)); // male body of race 6
        cat.display.insert(12, display_row(1, 8, 1.0)); // female body of race 6
        cat.display.insert(13, display_row(1, 9, 1.0)); // sex 2: body display 0
        cat.display.insert(20, display_row(1, 0, 1.25)); // race 6 male body
        cat.display.insert(21, display_row(1, 0, 1.1)); // race 6 female body
        cat.display.insert(30, display_row(99, 0, 3.0)); // no model row
        cat.extra.insert(7, appearance(6, 0));
        cat.extra.insert(8, appearance(6, 1));
        cat.extra.insert(9, appearance(6, 2));
        cat.race_displays.insert(6, (20, 21));

        assert_eq!(cat.unit_model_scale(10, None, false), 3.0);
        assert_eq!(cat.unit_model_scale(11, None, false), 1.25 * 2.0);
        assert_eq!(cat.unit_model_scale(12, None, false), 1.1 * 2.0);
        assert_eq!(cat.unit_model_scale(13, None, false), 2.0);
        assert_eq!(cat.unit_model_scale(30, None, false), 1.0, "no model row");
        assert_eq!(
            cat.unit_model_scale(404, Some(5.0), true),
            1.0,
            "no display row"
        );
        assert_eq!(cat.unit_model_scale(10, Some(4.0), false), 4.0);
    }

    /// The Lich King on the Acherus platform (display 24191), a Lifeblood flower (24890) and a
    /// hunter's wolf on the shipped DBCs: each is the DBC product, and the pet takes its family's
    /// level ramp.
    #[test]
    fn unit_model_scales_on_real_data() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");
        let families = crate::load_creature_families(&mut chain).expect("families");
        let product = |d: u32| {
            let row = &cat.display[&d];
            row.scale * cat.models[&row.model_id].scale
        };
        let lich_king = cat.unit_model_scale(24191, None, false);
        assert!(lich_king > 1.5, "the Lich King draws large: {lich_king}");
        assert_eq!(lich_king, product(24191));
        let flower = cat.unit_model_scale(24890, None, false);
        assert!(
            (0.05..0.2).contains(&flower),
            "a knee-high flower: {flower}"
        );
        assert_eq!(flower, product(24890));
        let wolf = families.unit_scale(1, 80).expect("Wolf");
        let pet = cat.unit_model_scale(903, Some(wolf), true);
        assert_eq!(pet, wolf, "a pet always takes its family scale");
        eprintln!(
            "lich king {lich_king}, flower {flower}, wolf pet {pet}, wild {}",
            cat.unit_model_scale(903, Some(wolf), false)
        );
    }

    /// `WorldEffectScale` on 12340 data: above 0 on every row a display wears, and 1 on most.
    #[test]
    fn world_effect_scales_read_as_scales_on_real_data() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");
        let scales: Vec<f32> = cat.models.values().map(|m| m.world_effect_scale).collect();
        assert!(
            scales.iter().all(|s| (0.01..100.0).contains(s)),
            "{scales:?}"
        );
        let plain = scales.iter().filter(|s| **s == 1.0).count();
        assert!(plain * 2 > scales.len(), "{plain} of {}", scales.len());
        assert!(plain < scales.len(), "some model scales its effects");
    }

    /// HumanMale's Base boot print (id 1) has a length of 12 inches and a width of 10, which is
    /// 0.44 yd across the walk and 0.37 along it; the iron golem's, 100 and 50, is twice as wide
    /// as long. A `−1` model has none.
    #[test]
    fn footprints_resolve_on_real_data() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");
        let human = cat
            .display
            .iter()
            .find(|(_, r)| {
                cat.models.get(&r.model_id).is_some_and(|m| {
                    m.path
                        .eq_ignore_ascii_case(r"Character\Human\Male\HumanMale.mdx")
                })
            })
            .map(|(&d, _)| d)
            .expect("some display wears the HumanMale body");
        let p = cat.footprint(human).expect("HumanMale leaves prints");
        assert_eq!(p.texture_id, 1, "the Base boot print");
        assert!((p.across - 0.44).abs() < 1e-3, "across {}", p.across);
        assert!((p.along - 0.3667).abs() < 1e-3, "along {}", p.along);
        let golem = cat.footprint(26128).expect("the iron golem leaves prints");
        assert!((golem.across - 3.667).abs() < 1e-3, "{}", golem.across);
        assert!((golem.along - 1.833).abs() < 1e-3, "{}", golem.along);
        let printless = cat
            .display
            .iter()
            .find(|(_, r)| {
                cat.models
                    .get(&r.model_id)
                    .is_some_and(|m| m.footprint_texture == -1)
            })
            .map(|(&d, _)| d)
            .expect("some display over a printless model");
        assert_eq!(cat.footprint(printless), None);
    }

    #[test]
    fn character_model_npcs_resolve_a_shipped_baked_atlas() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");
        assert!(
            cat.extra_len() > 1000,
            "CreatureDisplayInfoExtra loaded ({} rows)",
            cat.extra_len()
        );

        let mut verified = 0;
        for (&disp, row) in &cat.display {
            if row.extended_id == 0 {
                continue;
            }
            let Some(m) = cat.model(disp) else { continue };
            let Some(bake) = m.npc_appearance.as_ref().and_then(|a| a.bake_name.as_ref()) else {
                continue;
            };
            assert!(
                m.model_path.to_ascii_lowercase().starts_with("character\\"),
                "an extended-display NPC wears a Character\\ body, got {}",
                m.model_path
            );
            let path = format!("Textures\\BakedNpcTextures\\{bake}");
            assert!(
                chain.read_file(&path).is_ok(),
                "the baked body atlas ships: {path}"
            );
            verified += 1;
            if verified >= 20 {
                break;
            }
        }
        assert!(
            verified >= 5,
            "found + verified several baked character-model NPCs (got {verified})"
        );
    }

    /// The three arms: an override, a `−1` deferral and an agreeing row.
    #[test]
    fn the_size_class_column_resolves_its_three_arms() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");

        assert_eq!(
            cat.size_class(792),
            Some(3),
            "Gorilla display overrides to Giant"
        );
        assert_eq!(
            cat.size_class(170),
            Some(4),
            "Sea Giant falls back to Colossal"
        );
        assert_eq!(
            cat.size_class(1921),
            Some(3),
            "Ancient Protector agrees at Giant"
        );
        assert_eq!(cat.size_class(49), Some(1), "HumanMale is Medium");
        assert_eq!(cat.size_class(0), None, "no such display");

        // Every display lands in `0..=4`, so the reference's unsigned `>= 5` gate never fires here.
        let mut n = 0;
        for &id in cat.display.keys() {
            let class = cat
                .size_class(id)
                .expect("every display resolves a size class");
            assert!(
                class <= 4,
                "display {id} resolves to {class}, past Colossal"
            );
            n += 1;
        }
        assert_eq!(n, 24_262, "the whole shipped display table");
    }

    /// Fields 11 and 12 are `CameraShakes.dbc` ids; 25 models, all heavy, carry a footstep shake.
    #[test]
    fn the_footstep_shake_columns_are_the_thumping_giants() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");

        // Display 1921 is the plain Ancient Protector (model 67): footstep row 1, thud row 11.
        assert_eq!(
            cat.footstep_shake(1921),
            Some(1),
            "Ancient Protector footstep"
        );
        assert_eq!(
            cat.death_thud_shake(1921),
            Some(11),
            "Ancient Protector thud"
        );
        // Display 1460 is Onu's Ancient of Lore (model 187), the heavier row 2.
        assert_eq!(
            cat.footstep_shake(1460),
            Some(2),
            "Ancient of Lore footstep"
        );

        // The control: a player body shakes nothing in either column.
        assert_eq!(cat.footstep_shake(49), None, "HumanMale leaves no thump");
        assert_eq!(cat.death_thud_shake(49), None, "nor a thud");

        // Every id a creature names lands on a row of the 78-row table.
        let shakes = crate::load_camera_shakes(&mut chain).expect("load CameraShakes.dbc");
        let mut footstep = 0;
        for (_, path, foot, thud) in cat.shaking_models() {
            if foot != 0 {
                footstep += 1;
                assert!(shakes.get(foot).is_some(), "{path} footstep {foot} dangles");
            }
            if thud != 0 {
                assert!(shakes.get(thud).is_some(), "{path} thud {thud} dangles");
            }
        }
        assert_eq!(footstep, 67, "the shipped footstep-shake census");
    }

    #[test]
    fn stormwind_guard_equipment_columns_decode_in_bodyslot_order() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");
        let guard = cat
            .model(3167)
            .expect("Stormwind City Guard display 3167 resolves");
        let npc = guard
            .npc_appearance
            .expect("display 3167 is a character-model NPC with an appearance row");
        // Body-slot order: head, shoulder, shirt, chest, belt, pants, boots, wrist, gloves, tabard.
        assert_eq!(
            npc.equipment,
            [14964, 7541, 7223, 0, 7224, 7225, 7255, 0, 7698, 6255],
            "SW Guard worn-equipment ids in bodyslot order"
        );
    }

    /// The whole-body flag is bit `0x8` of the model row's second word (`0x72db73`), whatever the
    /// row's other bits, for every display.
    #[test]
    fn a_display_plays_on_the_whole_body_by_bit_0x8_of_its_model_row() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        // The table's first two words by row, read off the file itself: a 20-byte header, then rows.
        let mut words = |path: &str| -> Vec<[u32; 2]> {
            let bytes = chain.read_file(path).expect("read table");
            let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            let (rows, size) = (u32_at(4) as usize, u32_at(12) as usize);
            (0..rows)
                .map(|r| [u32_at(20 + r * size), u32_at(24 + r * size)])
                .collect()
        };
        let flags: HashMap<u32, u32> = words(CREATURE_MODEL_DATA)
            .into_iter()
            .map(|[id, flags]| (id, flags))
            .collect();
        let displays = words(CREATURE_DISPLAY_INFO);
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");
        for [display, model] in displays {
            assert_eq!(
                cat.plays_whole_body(display),
                flags.get(&model).is_some_and(|f| f & 0x8 != 0),
                "display {display}"
            );
        }
    }

    #[test]
    fn the_models_that_never_brighten() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");

        assert_eq!(
            cat.models.values().filter(|m| m.flags & 0x40 != 0).count(),
            9,
            "the shipped census"
        );
        // The Lightwell's display, one of the twelve that use those models.
        assert!(cat.refuses_highlight(27769));
        for (display_id, label) in [(49, "HumanMale"), (50, "HumanFemale")] {
            assert!(!cat.refuses_highlight(display_id), "{label} brightens");
        }
    }

    #[test]
    fn the_breathless_models_are_the_ones_with_no_breath() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");

        assert_eq!(
            cat.models.values().filter(|m| m.flags & 0x2 != 0).count(),
            246,
            "the shipped census: 246 of {} models suppress breath",
            cat.models.len()
        );
        for (display_id, label) in [
            (49, "HumanMale"),
            (50, "HumanFemale"),
            (53, "DwarfMale"),
            (59, "TaurenMale"),
            (1564, "GnomeFemale"),
        ] {
            assert!(cat.breathes(display_id), "{label} breathes");
        }
        for (display_id, label) in [
            (158, "Skeleton"),
            (110, "WaterElemental"),
            (169, "Infernal"),
        ] {
            assert!(!cat.breathes(display_id), "{label} has no breath to see");
        }
        assert!(
            cat.breathes(0),
            "an unknown display falls to the common case"
        );
    }

    /// Every shipped model has `FoleyMaterialID` 0; a data file that grows one fails here.
    #[test]
    fn no_shipped_model_carries_a_foley() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("creature catalog");

        assert!(!cat.models.is_empty(), "models loaded");
        let foleyed: Vec<u32> = cat
            .models
            .iter()
            .filter(|(_, m)| m.foley_material != 0)
            .map(|(&id, _)| id)
            .collect();
        assert!(
            foleyed.is_empty(),
            "shipped data grew a creature foley material: models {foleyed:?}"
        );

        // Field 11 is not all zero, so the zero at field 10 is the data, not a slid schema.
        let shakers = cat
            .models
            .values()
            .filter(|m| m.footstep_shake != 0)
            .count();
        assert_eq!(shakers, 67, "footstep-shake rows (schema alignment guard)");
    }

    /// The geometry box columns are aligned: every race body stands taller than its collision
    /// box's half and under four yards.
    #[test]
    fn the_race_bodies_stand_heights_are_their_geometry_boxes() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");
        for display_id in [49, 50, 53, 55, 59, 1563, 1478] {
            let h = cat.stand_height(display_id).expect("stand height");
            let c = cat.collision_height(display_id).expect("collision height");
            assert!(h > c * 0.5 && h < 4.0, "display {display_id}: {h} vs {c}");
        }
    }

    /// `MountHeight` is the raw word at field 16 (`+0x40`), a float in seat range.
    #[test]
    fn mount_height_is_field_sixteen() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");
        let seated = cat
            .display_models()
            .filter(|&(d, _)| cat.mount_height(d).is_some_and(|h| h > 0.5 && h < 20.0))
            .count();
        assert!(seated > 100, "{seated} displays seat a rider");
    }

    #[test]
    fn collision_height_is_the_m2_collision_box() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");

        // (display id, label, expected column); ids from ChrRaces Male/FemaleDisplayId.
        let races: &[(u32, &str, f32)] = &[
            (49, "HumanMale", 2.031),
            (50, "HumanFemale", 1.913),
            (51, "OrcMale", 2.031),
            (52, "OrcFemale", 2.051),
            (53, "DwarfMale", 1.607),
            (54, "DwarfFemale", 1.528),
            (55, "NightElfMale", 2.438),
            (56, "NightElfFemale", 2.250),
            (57, "ScourgeMale", 1.861),
            (58, "ScourgeFemale", 1.844),
            (59, "TaurenMale", 1.653),
            (60, "TaurenFemale", 2.111),
            (1563, "GnomeMale", 1.056),
            (1564, "GnomeFemale", 1.056),
            (1478, "TrollMale", 2.031),
            (1479, "TrollFemale", 2.427),
        ];
        for &(display_id, label, expect) in races {
            let m = cat
                .model(display_id)
                .unwrap_or_else(|| panic!("{label}: display {display_id} resolves"));
            let h = cat.collision_height(display_id).expect("collision height");
            assert!(
                (h - expect).abs() < 5e-4,
                "{label}: column is {h}, expected {expect}"
            );
            assert_eq!(h, m.collision_height, "{label}: accessor vs CreatureModel");

            let bytes = crate::read_m2(&chain, &crate::models::model_path(&m.model_path))
                .unwrap_or_else(|e| panic!("{label}: read {}: {e:#}", m.model_path));
            let hdr = &bytes.header;
            let box_z = (hdr.collision_box_max[2] - hdr.collision_box_min[2]).abs();
            assert!(
                (box_z - h).abs() < 5e-4,
                "{label}: MD20 collision box Z extent {box_z} != column {h}"
            );
        }

        // Not vacuous: the races differ.
        let gnome = cat.collision_height(1564).unwrap();
        let nelf = cat.collision_height(55).unwrap();
        assert!(
            nelf > gnome * 2.0,
            "a night elf is over twice a gnome ({nelf} vs {gnome}) — the whole point of the plumb"
        );
    }

    /// vmangos folds both scales into `SCALE_X`, so the prism's `max(SCALE_X, display scale)` floor
    /// bites only where `modelScale < 1`, and no shipped row is below 1.
    #[test]
    fn no_shipped_model_scales_below_one_so_the_prism_floor_is_inert_at_rest() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");

        let under: Vec<_> = cat
            .models
            .iter()
            .filter(|(_, m)| m.scale < 1.0)
            .map(|(id, m)| (*id, m.scale))
            .collect();
        assert!(
            under.is_empty(),
            "a sub-1 modelScale would make the floor bite at rest: {under:?}"
        );
        // Not vacuous: the column is read, and varies.
        assert!(
            cat.models.values().any(|m| m.scale > 1.0),
            "some row scales above 1.0, or this is asserting on a zeroed column"
        );
    }

    /// The prism comes from `UNIT_FIELD_NATIVEDISPLAYID`, so a druid in form keeps the druid's
    /// depth lines, where the form's row would move the swim line by up to 0.38 yd on 12340's
    /// rows. Each form keeps the body's `SCALE_X`.
    #[test]
    fn a_shapeshift_moves_the_collision_prism_and_the_native_row_is_what_stops_it() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");

        let h = |display: u32, scale_x: f32| {
            let col = cat.collision_height(display).expect("collision height");
            let s = cat.display_scale(display).expect("display scale");
            col * scale_x.max(s)
        };

        // (label, native display, form display, SCALE_X)
        let cases: &[(&str, u32, u32, f32)] = &[
            ("NElf M → cat", 55, 892, 1.0),
            ("NElf M → bear", 55, 2281, 1.0),
            ("Tauren M → moonkin", 59, 15375, 1.35),
            ("Tauren M → bear", 59, 2289, 1.35),
        ];
        let mut worst: f32 = 0.0;
        for &(label, native, form, scale_x) in cases {
            let (reference, ours_before) = (h(native, scale_x), h(form, scale_x));
            let swim_delta = 0.75 * (ours_before - reference);
            assert!(
                swim_delta.abs() > 0.05,
                "{label}: the two readings must actually differ, else this test asserts nothing \
                 (reference {reference}, form-derived {ours_before})"
            );
            worst = worst.max(swim_delta.abs());
        }
        assert!(
            (worst - 0.38).abs() < 0.02,
            "worst swim-line divergence is {worst} yd, the doc says 0.38"
        );

        // The sign flips with the form, so this is no constant offset.
        assert!(h(892, 1.0) < h(55, 1.0), "NElf cat: form row is shorter");
        assert!(
            h(15375, 1.35) > h(59, 1.35),
            "Tauren moonkin: form row is taller"
        );

        // The tauren bear's form row: h = 2.031 × 1.35.
        assert!(
            (h(2289, 1.35) - 2.031 * 1.35).abs() < 5e-3,
            "tauren bear form-derived h is its 2.031 column at the body's scale"
        );
    }

    /// The Shore Strider (display 4945, model 35): column 2.083 × display scale 1.75 = 3.645 yd
    /// with or without the floor, since its `modelScale` is 1.0.
    #[test]
    fn the_shore_strider_prism_is_the_same_under_both_readings() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let cat = load_creature_catalog(&mut chain).expect("load creature catalog");

        let m = cat.model(4945).expect("display 4945 resolves");
        assert_eq!(m.model_path, "Creature\\SeaGiant\\SeaGiant.mdx");
        let column = cat.collision_height(4945).expect("collision height");
        let display_scale = cat.display_scale(4945).expect("display scale");
        assert!((column - 2.083).abs() < 5e-4, "column is {column}");
        assert!(
            (display_scale - 1.75).abs() < 5e-4,
            "CreatureDisplayInfo.scale is {display_scale}"
        );
        // vmangos ships `creature_template.display_scale = 0` for entry 5359, so SCALE_X is the
        // folded `modelScale × displayScale` = 1.0 × 1.75.
        let scale_x = m.scale;
        assert!((scale_x - 1.75).abs() < 5e-4, "folded SCALE_X is {scale_x}");
        assert_eq!(
            column * scale_x,
            column * scale_x.max(display_scale),
            "the floor is inert on this row — the height was not the bug"
        );
    }
}
