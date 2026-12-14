//! Object effect packages: the sounds a unit's or a GameObject's display carries by state (a siege
//! engine's engine loop while it stands or moves, a tram's start and stop, a gunship's engines).
//! `CreatureDisplayInfo` column 15 and `GameObjectDisplayInfo` column 18 name an
//! `ObjectEffectPackage`; `ObjectEffectPackageElem` lists, per package, the `ObjectEffectGroup`
//! each state turns on; `ObjectEffect` puts each effect in a group as an enter one-shot (trigger
//! 1), a loop (2) or an exit one-shot (3), at an attachment and offset, with an optional
//! `ObjectEffectModifier` (the speed → pitch map). Built as the system init builds its lookups
//! (`0x6f66b0`).
//!
//! Not read: trigger 4, the event effects the init files by `EventType`: no 12340 function reads
//! or plays that list, and no row uses the trigger.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::creatures::creature_display_info_schema;
use crate::dbc::{f32_at, parse, u32_at};
use crate::dbc_layout::LAYOUTS;
use crate::Chain;

/// `CreatureDisplayInfo`'s `ObjectEffectPackageID`.
const DISPLAY_PACKAGE_COLUMN: usize = 15;

/// `ObjectEffect.EffectRecType` for a `SoundEntries` kit, the only kind 12340 plays and the only
/// kind its rows use.
pub const EFFECT_SOUND: u32 = 1;

/// One `ObjectEffect` row as its group holds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectEffect {
    pub id: u32,
    /// `EffectRecType`: [`EFFECT_SOUND`] for a sound kit.
    pub kind: u32,
    /// `EffectRecID`: the `SoundEntries` id for a sound.
    pub rec_id: u32,
    /// `Attachment`: the model attachment the effect sits on, where the model has it (`0x6f1d70`).
    pub attachment: u32,
    /// `Offset`, in the attachment's (else the model's) frame, WoW axes.
    pub offset: [f32; 3],
    /// The row's `ObjectEffectModifier`, kept only where its input, map and output are all
    /// positive, as the init creates one (`0x6f66b0`).
    pub modifier: Option<EffectModifier>,
}

/// An `ObjectEffectModifier` row: an input read off the owner, mapped, written to the effect's
/// sound (`0x6f1790`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectModifier {
    /// `InputType`: 1 the owner's speed (`0x6f1d50`), else a constant -1 (`0x6f1700`).
    pub input: u32,
    /// `MapType`: 1 the clamped linear map (`0x6f1720`), else the input itself (`0x6f1710`).
    pub map: u32,
    /// `OutputType`: 1 the sound's pitch (`0x6f1770`), else nothing.
    pub output: u32,
    /// `Param`: the linear map's input range and its output range.
    pub params: [f32; 4],
}

/// `ObjectEffectModifier.InputType` for the owner's speed.
pub const MODIFIER_INPUT_SPEED: u32 = 1;
/// `ObjectEffectModifier.OutputType` for the sound's pitch.
pub const MODIFIER_OUTPUT_PITCH: u32 = 1;

impl EffectModifier {
    /// The mapped value for an input (`0x6f1790`); `None` for a map type the apply skips (0 or
    /// below).
    pub fn map(&self, input: f32) -> Option<f32> {
        if self.map as i32 <= 0 {
            return None;
        }
        if self.map != 1 {
            return Some(input);
        }
        let [p0, p1, p2, p3] = self.params;
        // `0x6f1720`: at or below the first bound the low output, at or above the second the
        // high one, else the line between; an unordered input takes the line.
        Some(if input <= p0 {
            p2
        } else if input >= p1 {
            p3
        } else {
            (input - p0) / (p1 - p0) * (p3 - p2) + p2
        })
    }

    /// The pitch this modifier sets for an owner moving at `speed`, `None` where it sets none.
    pub fn pitch(&self, speed: f32) -> Option<f32> {
        if self.output != MODIFIER_OUTPUT_PITCH {
            return None;
        }
        let input = if self.input == MODIFIER_INPUT_SPEED {
            speed
        } else {
            -1.0
        };
        self.map(input)
    }
}

impl ObjectEffect {
    /// The sound kit this effect plays, `None` for any other kind.
    pub fn sound_kit(&self) -> Option<u32> {
        (self.kind == EFFECT_SOUND).then_some(self.rec_id)
    }
}

/// An `ObjectEffectGroup`'s effects by trigger, each in table order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EffectGroup {
    pub id: u32,
    /// Trigger 1: played once when a state naming the group is entered.
    pub enter: Vec<ObjectEffect>,
    /// Trigger 2: played while a state naming the group holds.
    pub looping: Vec<ObjectEffect>,
    /// Trigger 3: played once when such a state is left.
    pub exit: Vec<ObjectEffect>,
}

/// The joined tables: display → package → state → groups → effects.
#[derive(Default)]
pub struct ObjectEffectCatalog {
    display_packages: HashMap<u32, u32>,
    /// `GameObjectDisplayInfo` id → package.
    go_display_packages: HashMap<u32, u32>,
    /// Effect id → the row, for the per-frame position and modifier of a playing sound.
    effects: HashMap<u32, ObjectEffect>,
    /// Package id → state → its groups' ids in `ObjectEffectPackageElem` order.
    packages: HashMap<u32, HashMap<u32, Vec<u32>>>,
    groups: HashMap<u32, EffectGroup>,
}

impl ObjectEffectCatalog {
    /// Join display → package, package → state → group ids, and the groups; a state's group
    /// with no entry in `groups` is dropped.
    pub fn from_parts(
        display_packages: HashMap<u32, u32>,
        packages: HashMap<u32, HashMap<u32, Vec<u32>>>,
        groups: impl IntoIterator<Item = EffectGroup>,
    ) -> Self {
        let groups: HashMap<u32, EffectGroup> = groups.into_iter().map(|g| (g.id, g)).collect();
        let effects = groups
            .values()
            .flat_map(|g| g.enter.iter().chain(&g.looping).chain(&g.exit))
            .map(|e| (e.id, *e))
            .collect();
        let mut packages = packages;
        for states in packages.values_mut() {
            for ids in states.values_mut() {
                ids.retain(|g| groups.contains_key(g));
            }
        }
        Self {
            display_packages,
            go_display_packages: HashMap::new(),
            effects,
            packages,
            groups,
        }
    }

    /// The same catalog with `GameObjectDisplayInfo`'s packages.
    pub fn with_go_displays(mut self, go_display_packages: HashMap<u32, u32>) -> Self {
        self.go_display_packages = go_display_packages;
        self
    }

    /// The package a GameObject display carries; `None` for 0 or a display with no row.
    pub fn package_for_go_display(&self, display_id: u32) -> Option<u32> {
        self.go_display_packages.get(&display_id).copied()
    }

    /// The effect row with `id`, as a group holds it.
    pub fn effect(&self, id: u32) -> Option<&ObjectEffect> {
        self.effects.get(&id)
    }

    /// The package a creature display carries; `None` for 0 or a display with no row.
    pub fn package_for_display(&self, display_id: u32) -> Option<u32> {
        self.display_packages.get(&display_id).copied()
    }

    /// Whether `package` is an `ObjectEffectPackage` row: a manager starts only on one (`0x6f7420`).
    pub fn has_package(&self, package: u32) -> bool {
        self.packages.contains_key(&package)
    }

    /// The groups `state` turns on in `package`, in table order; empty for none.
    pub fn state_groups(&self, package: u32, state: u32) -> impl Iterator<Item = &EffectGroup> {
        self.packages
            .get(&package)
            .and_then(|states| states.get(&state))
            .into_iter()
            .flatten()
            .filter_map(|g| self.groups.get(g))
    }

    /// Every group `package` names, under any state.
    pub fn package_groups(&self, package: u32) -> impl Iterator<Item = &EffectGroup> {
        self.packages
            .get(&package)
            .into_iter()
            .flat_map(|states| states.values().flatten())
            .filter_map(|g| self.groups.get(g))
    }

    pub fn len(&self) -> usize {
        self.packages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }
}

pub(crate) fn package_schema() -> Schema {
    id_name("ObjectEffectPackage")
}

pub(crate) fn group_schema() -> Schema {
    id_name("ObjectEffectGroup")
}

fn id_name(what: &str) -> Schema {
    let mut s = Schema::new(what);
    s.add_field(SchemaField::new("ID", FieldType::UInt32));
    s.add_field(SchemaField::new("Name", FieldType::String));
    s.set_key_field("ID");
    s
}

pub(crate) fn modifier_schema() -> Schema {
    let mut s = Schema::new("ObjectEffectModifier");
    for name in ["ID", "InputType", "MapType", "OutputType"] {
        s.add_field(SchemaField::new(name, FieldType::UInt32));
    }
    s.add_field(SchemaField::new_array("Param", FieldType::Float32, 4));
    s.set_key_field("ID");
    s
}

pub(crate) fn package_elem_schema() -> Schema {
    let mut s = Schema::new("ObjectEffectPackageElem");
    for name in [
        "ID",
        "ObjectEffectPackageID",
        "ObjectEffectGroupID",
        "StateType",
    ] {
        s.add_field(SchemaField::new(name, FieldType::UInt32));
    }
    s.set_key_field("ID");
    s
}

pub(crate) fn effect_schema() -> Schema {
    let mut s = Schema::new("ObjectEffect");
    s.add_field(SchemaField::new("ID", FieldType::UInt32));
    s.add_field(SchemaField::new("Name", FieldType::String));
    for name in [
        "ObjectEffectGroupID",
        "TriggerType",
        "EventType",
        "EffectRecType",
        "EffectRecID",
        "Attachment",
    ] {
        s.add_field(SchemaField::new(name, FieldType::UInt32));
    }
    for name in ["OffsetX", "OffsetY", "OffsetZ"] {
        s.add_field(SchemaField::new(name, FieldType::Float32));
    }
    s.add_field(SchemaField::new(
        "ObjectEffectModifierID",
        FieldType::UInt32,
    ));
    s.set_key_field("ID");
    s
}

fn read(chain: &mut Chain, table: &str) -> Result<Vec<u8>> {
    let path = format!("DBFilesClient\\{table}.dbc");
    chain
        .read_file(&path)
        .with_context(|| format!("reading {path}"))
}

/// Load the package tables and the two display tables' package columns off the patch chain.
pub fn load_object_effects(chain: &mut Chain) -> Result<ObjectEffectCatalog> {
    let tables = Tables {
        packages: read(chain, "ObjectEffectPackage")?,
        groups: read(chain, "ObjectEffectGroup")?,
        elems: read(chain, "ObjectEffectPackageElem")?,
        effects: read(chain, "ObjectEffect")?,
        modifiers: read(chain, "ObjectEffectModifier")?,
        displays: read(chain, "CreatureDisplayInfo")?,
        go_displays: read(chain, "GameObjectDisplayInfo")?,
    };
    catalog_from(&tables)
}

struct Tables {
    packages: Vec<u8>,
    groups: Vec<u8>,
    elems: Vec<u8>,
    effects: Vec<u8>,
    modifiers: Vec<u8>,
    displays: Vec<u8>,
    go_displays: Vec<u8>,
}

/// `GameObjectDisplayInfo`'s `ObjectEffectPackageID`.
const GO_DISPLAY_PACKAGE_COLUMN: usize = 18;

fn ids(bytes: &[u8], schema: Schema, what: &str) -> Result<HashSet<u32>> {
    let rs = parse(bytes, schema, what)?;
    Ok(rs.records().iter().filter_map(|r| u32_at(r, 0)).collect())
}

fn catalog_from(t: &Tables) -> Result<ObjectEffectCatalog> {
    let mut packages: HashMap<u32, HashMap<u32, Vec<u32>>> =
        ids(&t.packages, package_schema(), "ObjectEffectPackage")?
            .into_iter()
            .map(|id| (id, HashMap::new()))
            .collect();
    let mut groups: HashMap<u32, EffectGroup> =
        ids(&t.groups, group_schema(), "ObjectEffectGroup")?
            .into_iter()
            .map(|id| {
                let group = EffectGroup {
                    id,
                    ..Default::default()
                };
                (id, group)
            })
            .collect();

    // An element of a missing package is skipped; one naming a missing group is dropped by the
    // join, where the reference would link a null group (`0x6f66b0`).
    let rs = parse(&t.elems, package_elem_schema(), "ObjectEffectPackageElem")?;
    for r in rs.records() {
        let col = |i| u32_at(r, i).unwrap_or(0);
        let (package, group, state) = (col(1), col(2), col(3));
        let Some(states) = packages.get_mut(&package) else {
            continue;
        };
        states.entry(state).or_default().push(group);
    }

    let rs = parse(&t.modifiers, modifier_schema(), "ObjectEffectModifier")?;
    let modifiers: HashMap<u32, EffectModifier> = rs
        .records()
        .iter()
        .filter_map(|r| {
            let col = |i| u32_at(r, i).unwrap_or(0);
            let param = |i: usize| f32_at(r, 4 + i).unwrap_or(0.0);
            let m = EffectModifier {
                input: col(1),
                map: col(2),
                output: col(3),
                params: [param(0), param(1), param(2), param(3)],
            };
            // The init creates a modifier only where all three types are positive (`0x6f66b0`).
            let positive = [m.input, m.map, m.output].iter().all(|&v| v as i32 > 0);
            positive.then_some((col(0), m))
        })
        .collect();

    let rs = parse(&t.effects, effect_schema(), "ObjectEffect")?;
    for r in rs.records() {
        let col = |i| u32_at(r, i).unwrap_or(0);
        let float = |i| f32_at(r, i).unwrap_or(0.0);
        let effect = ObjectEffect {
            id: col(0),
            kind: col(5),
            rec_id: col(6),
            attachment: col(7),
            offset: [float(8), float(9), float(10)],
            modifier: modifiers.get(&col(11)).copied(),
        };
        let Some(group) = groups.get_mut(&col(2)) else {
            continue;
        };
        match col(3) {
            1 => group.enter.push(effect),
            2 => group.looping.push(effect),
            3 => group.exit.push(effect),
            _ => {}
        }
    }

    let rs = parse(
        &t.displays,
        creature_display_info_schema(&LAYOUTS.creature_display_info),
        "CreatureDisplayInfo",
    )?;
    let display_packages = rs
        .records()
        .iter()
        .filter_map(|r| Some((u32_at(r, 0)?, u32_at(r, DISPLAY_PACKAGE_COLUMN)?)))
        .filter(|&(_, package)| package != 0)
        .collect();

    let rs = parse(
        &t.go_displays,
        crate::gameobjects::gameobject_display_info_schema(),
        "GameObjectDisplayInfo",
    )?;
    let go_display_packages = rs
        .records()
        .iter()
        .filter_map(|r| Some((u32_at(r, 0)?, u32_at(r, GO_DISPLAY_PACKAGE_COLUMN)?)))
        .filter(|&(_, package)| package != 0)
        .collect();

    Ok(
        ObjectEffectCatalog::from_parts(display_packages, packages, groups.into_values())
            .with_go_displays(go_display_packages),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A WDBC file of four-byte columns and an empty string block.
    fn dbc(cols: usize, rows: &[Vec<u32>]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"WDBC");
        for v in [rows.len(), cols, cols * 4, 1] {
            out.extend_from_slice(&(v as u32).to_le_bytes());
        }
        for row in rows {
            assert_eq!(row.len(), cols);
            row.iter()
                .for_each(|v| out.extend_from_slice(&v.to_le_bytes()));
        }
        out.push(0);
        out
    }

    /// An `ObjectEffect` row: id, group, trigger, sound kit.
    fn effect(id: u32, group: u32, trigger: u32, kit: u32) -> Vec<u32> {
        vec![id, 0, group, trigger, 0, EFFECT_SOUND, kit, 0, 0, 0, 0, 0]
    }

    /// An `ObjectEffectModifier` row.
    fn modifier(id: u32, types: [u32; 3], params: [f32; 4]) -> Vec<u32> {
        let mut row = vec![id, types[0], types[1], types[2]];
        row.extend(params.map(f32::to_bits));
        row
    }

    fn go_display(id: u32, package: u32) -> Vec<u32> {
        let mut row = vec![0; 19];
        row[0] = id;
        row[GO_DISPLAY_PACKAGE_COLUMN] = package;
        row
    }

    fn display(id: u32, package: u32) -> Vec<u32> {
        let mut row = vec![0; 16];
        row[0] = id;
        row[DISPLAY_PACKAGE_COLUMN] = package;
        row
    }

    fn synthetic() -> ObjectEffectCatalog {
        catalog_from(&Tables {
            packages: dbc(2, &[vec![122, 0]]),
            groups: dbc(2, &[vec![202, 0], vec![204, 0]]),
            elems: dbc(
                4,
                &[
                    vec![1, 122, 202, 38],
                    vec![2, 122, 204, 37],
                    // A missing group and a missing package are dropped.
                    vec![3, 122, 999, 37],
                    vec![4, 77, 202, 38],
                ],
            ),
            effects: dbc(
                12,
                &[
                    effect(1, 202, 2, 13883),
                    effect(2, 204, 2, 13885),
                    effect(3, 204, 1, 14719),
                    effect(4, 204, 3, 1),
                    effect(5, 204, 4, 2),
                    {
                        // On attachment 3, offset (1, -2, 0.5), under modifier 7.
                        let mut row = effect(6, 202, 2, 3);
                        row[7] = 3;
                        row[8..11].copy_from_slice(&[1.0f32, -2.0, 0.5].map(f32::to_bits));
                        row[11] = 7;
                        row
                    },
                    {
                        // Under modifier 8, whose map type is 0: no modifier.
                        let mut row = effect(7, 202, 2, 4);
                        row[11] = 8;
                        row
                    },
                ],
            ),
            modifiers: dbc(
                8,
                &[
                    modifier(7, [1, 1, 1], [10.0, 20.0, 0.5, 1.5]),
                    modifier(8, [1, 0, 1], [10.0, 20.0, 0.5, 1.5]),
                ],
            ),
            displays: dbc(16, &[display(25092, 122), display(1, 0)]),
            go_displays: dbc(19, &[go_display(900, 122), go_display(2, 0)]),
        })
        .unwrap()
    }

    #[test]
    fn a_display_reaches_its_states_groups_and_effects() {
        let cat = synthetic();
        assert_eq!(cat.package_for_display(25092), Some(122));
        assert_eq!(cat.package_for_display(1), None);
        assert!(cat.has_package(122) && !cat.has_package(77));
        let moving: Vec<_> = cat.state_groups(122, 37).collect();
        assert_eq!(moving.len(), 1, "the missing group 999 is dropped");
        let g = moving[0];
        assert_eq!(
            g.looping.iter().map(|e| e.sound_kit()).collect::<Vec<_>>(),
            [Some(13885)]
        );
        assert_eq!(g.enter[0].sound_kit(), Some(14719));
        assert_eq!(g.exit[0].id, 4);
        assert!(cat.state_groups(122, 1).next().is_none());
        assert_eq!(cat.package_groups(122).count(), 2);
    }

    #[test]
    fn an_effect_keeps_its_attachment_offset_and_positive_modifier() {
        let cat = synthetic();
        let e = cat.effect(6).expect("effect 6");
        assert_eq!(e.attachment, 3);
        assert_eq!(e.offset, [1.0, -2.0, 0.5]);
        let m = e.modifier.expect("all three types positive");
        assert_eq!((m.input, m.map, m.output), (1, 1, 1));
        assert_eq!(cat.effect(7).and_then(|e| e.modifier), None, "map type 0");
        assert_eq!(cat.effect(1).and_then(|e| e.modifier), None, "no modifier");
    }

    #[test]
    fn a_go_display_reaches_its_package() {
        let cat = synthetic();
        assert_eq!(cat.package_for_go_display(900), Some(122));
        assert_eq!(cat.package_for_go_display(2), None);
        assert_eq!(
            cat.package_for_display(900),
            None,
            "a creature display is apart"
        );
    }

    #[test]
    fn the_linear_map_clamps_at_both_bounds() {
        let m = EffectModifier {
            input: MODIFIER_INPUT_SPEED,
            map: 1,
            output: MODIFIER_OUTPUT_PITCH,
            params: [10.0, 20.0, 0.5, 1.5],
        };
        assert_eq!(m.pitch(0.0), Some(0.5));
        assert_eq!(m.pitch(10.0), Some(0.5));
        assert_eq!(m.pitch(15.0), Some(1.0));
        assert_eq!(m.pitch(20.0), Some(1.5));
        assert_eq!(m.pitch(99.0), Some(1.5));
        // A unit's speed input is the constant -1, below any range: the low output.
        assert_eq!(m.pitch(-1.0), Some(0.5));
        let constant = EffectModifier { input: 2, ..m };
        assert_eq!(constant.pitch(15.0), Some(0.5), "any other input reads -1");
        let none = EffectModifier { map: 2, ..m };
        assert_eq!(
            none.pitch(15.0),
            Some(15.0),
            "the map that passes the input through"
        );
        assert_eq!(EffectModifier { map: 0, ..m }.pitch(15.0), None);
        assert_eq!(EffectModifier { output: 2, ..m }.pitch(15.0), None);
    }

    /// The install's GameObject packages: each names a package row, and each kept modifier maps
    /// a speed range onto a pitch range.
    #[test]
    fn real_go_packages_and_modifiers() {
        let data = crate::wow_data_or_skip!();
        let mut chain = Chain::open(&data).expect("open patch chain");
        let cat = load_object_effects(&mut chain).expect("object effect tables");
        assert!(!cat.go_display_packages.is_empty());
        for &package in cat.go_display_packages.values() {
            assert!(cat.has_package(package), "{package}");
        }
        let modified: Vec<_> = cat.effects.values().filter_map(|e| e.modifier).collect();
        assert!(!modified.is_empty());
        for m in modified {
            assert_eq!((m.input, m.map, m.output), (1, 1, 1));
            assert!(m.params[0] < m.params[1], "{m:?}");
        }
    }

    /// The Isle of Conquest siege engines: the Demolisher's displays and the Catapult's.
    #[test]
    fn real_siege_engine_packages() {
        let data = crate::wow_data_or_skip!();
        let mut chain = Chain::open(&data).expect("open patch chain");
        let cat = load_object_effects(&mut chain).expect("object effect tables");
        assert_eq!(cat.len(), 29, "every ObjectEffectPackage row");
        for display in [25092, 27655, 27658] {
            assert_eq!(cat.package_for_display(display), Some(122));
        }
        assert_eq!(cat.package_for_display(23884), Some(81));
        let kits = |package, state, pick: fn(&EffectGroup) -> &Vec<ObjectEffect>| {
            cat.state_groups(package, state)
                .flat_map(|g| pick(g).iter().filter_map(|e| e.sound_kit()))
                .collect::<Vec<_>>()
        };
        assert_eq!(kits(122, 38, |g| &g.looping), [13883], "DemolisherIdle");
        assert_eq!(kits(122, 37, |g| &g.looping), [13885], "DemolisherRunWalk");
        assert_eq!(kits(122, 37, |g| &g.enter), [14719], "the gear shift");
        assert_eq!(kits(122, 8, |g| &g.enter), [13880], "the launch");
        assert_eq!(kits(122, 1, |g| &g.looping), [12748]);
        assert_eq!(
            kits(81, 38, |g| &g.looping),
            [13812],
            "ForsakenCatapultStand"
        );
        assert_eq!(
            kits(81, 37, |g| &g.looping),
            [13810],
            "ForsakenCatapultRunWalk"
        );
    }
}
