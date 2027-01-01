//! Minimap tracking, the minimap frame's two globals: the active tracking spell (`0xbeba68`) and
//! the town type (`0xbeba64`), one of the fifteen rows at `0xa11c50`. The verbs are the ones the
//! stock `MiniMapTracking` button and its menu call (`Minimap.lua:408-468`).

use mlua::{Lua, MultiValue, Value};

use super::calls::{CastAt, ScriptCall};

/// What a town type tracks, `TrackingTypeInfo +0x0` with its `+0x4` operand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TownKind {
    /// Type 1: a unit sharing a bit with this `UNIT_NPC_FLAGS` mask (`0x71acf0`).
    Npc(u32),
    /// Type 2: a GameObject of this `GAMEOBJECT_TYPE` (`0x70f850`).
    GameObject(u32),
    /// Type 3: low-level quest givers draw as available ones (`0x57bf30`).
    TrivialQuests,
}

/// One `0xa11c50` row: what it tracks, its `GlobalStrings` token, its file under
/// `Interface\Minimap\Tracking` and the `1 << class` mask that limits it (0: every class).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TownType {
    pub kind: TownKind,
    pub token: &'static str,
    pub file: &'static str,
    pub class_mask: u32,
}

const fn npc(flags: u32, token: &'static str, file: &'static str, class_mask: u32) -> TownType {
    TownType {
        kind: TownKind::Npc(flags),
        token,
        file,
        class_mask,
    }
}

/// The town types in menu order (`0xa11c50`, stride `0x14`).
pub const TOWN_TYPES: [TownType; 15] = [
    npc(0x1000, "MINIMAP_TRACKING_REPAIR", "Repair", 0),
    npc(0x200, "MINIMAP_TRACKING_VENDOR_FOOD", "Food", 0),
    npc(0x400, "MINIMAP_TRACKING_VENDOR_POISON", "Poisons", 0x10),
    npc(0x100, "MINIMAP_TRACKING_VENDOR_AMMO", "Ammunition", 0x1a),
    npc(0x800, "MINIMAP_TRACKING_VENDOR_REAGENT", "Reagents", 0),
    npc(0x10000, "MINIMAP_TRACKING_INNKEEPER", "Innkeeper", 0),
    npc(0x2000, "MINIMAP_TRACKING_FLIGHTMASTER", "FlightMaster", 0),
    npc(
        0x400000,
        "MINIMAP_TRACKING_STABLEMASTER",
        "StableMaster",
        0x8,
    ),
    npc(0x100000, "MINIMAP_TRACKING_BATTLEMASTER", "BattleMaster", 0),
    npc(0x20, "MINIMAP_TRACKING_TRAINER_CLASS", "Class", 0),
    npc(0x40, "MINIMAP_TRACKING_TRAINER_PROFESSION", "Profession", 0),
    npc(0x200000, "MINIMAP_TRACKING_AUCTIONEER", "Auctioneer", 0),
    npc(0x20000, "MINIMAP_TRACKING_BANKER", "Banker", 0),
    TownType {
        kind: TownKind::GameObject(19),
        token: "MINIMAP_TRACKING_MAILBOX",
        file: "Mailbox",
        class_mask: 0,
    },
    TownType {
        kind: TownKind::TrivialQuests,
        token: "MINIMAP_TRACKING_TRIVIAL_QUESTS",
        file: "TrivialQuests",
        class_mask: 0,
    },
];

/// The folder every town texture and the `None` fallback live in (`0xa1206c`).
const TRACKING_DIR: &str = "Interface\\Minimap\\Tracking";

/// A known tracking spell, a spell with an aura of type 44, 45 or 151 (`0x7fdf60`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackingSpell {
    pub spell_id: u32,
    pub name: String,
    /// `SpellIconID`'s texture.
    pub icon: Option<String>,
    /// `ActiveIconID`'s texture, shown while the spell is the active one.
    pub active_icon: Option<String>,
}

impl TrackingSpell {
    /// The active icon when there is one, else the spell's own (`0x57f4f0`).
    fn shown_icon(&self, active: bool) -> Option<&String> {
        self.active_icon
            .as_ref()
            .filter(|_| active)
            .or(self.icon.as_ref())
    }
}

/// The VM's tracking state.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TrackingModel {
    /// A test's tracking spell where no view lends the engine's global, 0 for none.
    pub(crate) spell: u32,
    /// The active town type, an index into [`TOWN_TYPES`].
    pub(crate) town: Option<usize>,
}

/// The active player's class bit at the call, 0 with no active player (`0x57e996`).
fn live_class_mask() -> u32 {
    let class_id = super::read_live(|l| l.player_fields())
        .flatten()
        .map_or_else(
            || u32::from(super::spellbook::stand_in_class()),
            |f| f.class_id,
        );
    if class_id == 0 {
        0
    } else {
        1u32.wrapping_shl(class_id)
    }
}

/// Whether the row is offered to the class bit `class_mask` (`0x57e980`).
fn offered(class_mask: u32, row: &TownType) -> bool {
    row.class_mask == 0 || row.class_mask & class_mask != 0
}

/// The town types offered to `class_mask`, menu order (`0x57eb00`).
fn towns(class_mask: u32) -> impl Iterator<Item = usize> {
    (0..TOWN_TYPES.len()).filter(move |&i| offered(class_mask, &TOWN_TYPES[i]))
}

/// The book at the call, whose tracking spells are the book update's sorted list (`0x53ca70`).
fn live_spells() -> std::sync::Arc<super::PlayerBook> {
    super::spellbook::live_book()
}

impl TrackingModel {
    /// The tracking spell global (`0xbeba68`) at the call: the engine's, else a test's.
    pub(crate) fn spell(&self) -> u32 {
        super::read_live(|l| l.tracking_spell())
            .flatten()
            .unwrap_or(self.spell)
    }

    /// Write the global inside the call, else a test's copy.
    fn set_spell(&mut self, spell_id: u32) {
        if super::write_live(|l| l.set_tracking_spell(spell_id)) != Some(true) {
            self.spell = spell_id;
        }
    }

    /// `GetTrackingTexture` (`0x57f4f0`): the town file, else the active spell's icon, else
    /// `Tracking\None`.
    fn texture(&self, spells: &[TrackingSpell]) -> String {
        if let Some(t) = self.town {
            return format!("{TRACKING_DIR}\\{}", TOWN_TYPES[t].file);
        }
        let spell = self.spell();
        spells
            .iter()
            .find(|s| s.spell_id == spell && spell != 0)
            .and_then(|s| s.shown_icon(true).cloned())
            .unwrap_or_else(|| format!("{TRACKING_DIR}\\None"))
    }
}

/// A menu row, as the 1-based `GetTrackingInfo` index resolves: the spells, then the town types.
enum Row<'a> {
    Spell(&'a TrackingSpell),
    Town(usize),
}

fn row(spells: &[TrackingSpell], class_mask: u32, index: i64) -> Option<Row<'_>> {
    let i = usize::try_from(index.checked_sub(1)?).ok()?;
    match spells.get(i) {
        Some(s) => Some(Row::Spell(s)),
        None => towns(class_mask).nth(i - spells.len()).map(Row::Town),
    }
}

/// The tracking-info load (`0x57e070`): the town type into the global and `minimapTrackedInfo`,
/// then `MINIMAP_UPDATE_TRACKING` queued with the frame's unique signals (`0x57e0ed`).
fn load_town(lua: &Lua, town: Option<usize>) {
    let trivial =
        |t: Option<usize>| t.is_some_and(|i| TOWN_TYPES[i].kind == TownKind::TrivialQuests);
    let was = {
        let mut model = super::model_mut_of(lua);
        let was = trivial(model.minimap_tracking.town);
        model.minimap_tracking.town = town;
        let token = town.map_or("", |t| TOWN_TYPES[t].token);
        super::cvars::set_from_engine(&mut model, "minimapTrackedInfo", token.to_string());
        was
    };
    // The low-level quest type coming or going refreshes every visible object's marker inside the load (`0x57e0d4`, `0x57e0e0`), ahead of the signal.
    if was != trivial(town) {
        let request = super::QuestRequest::TrivialTracking(trivial(town));
        super::calls::make(lua, ScriptCall::Quest(request));
    }
    super::live::unique_signal(&mut super::model_mut_of(lua), "MINIMAP_UPDATE_TRACKING");
}

fn model_of(lua: &Lua) -> mlua::AppDataRef<'_, super::ModelCell> {
    lua.app_data_ref::<super::ModelCell>()
        .expect("model app_data")
}

/// A number argument chopped to a qword, its low dword kept as an unsigned row number (`0x57f1e0`,
/// `0x57f3c3`, then less one against the row count unsigned): 2^32 + 1 is row 1, a negative none.
fn index_arg(lua: &Lua, v: &Value) -> mlua::Result<Option<i64>> {
    Ok(lua
        .coerce_number(v.clone())?
        .map(|n| i64::from(super::binding_abi::chop(n) as u32)))
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // GetNumTrackingTypes() (`0x57f170`): the known tracking spells plus the offered town types.
    g.set(
        "GetNumTrackingTypes",
        lua.create_function(|_, ()| {
            Ok(live_spells().tracking.len() + towns(live_class_mask()).count())
        })?,
    )?;

    // GetTrackingInfo(index) (`0x57f1b0`): `name, texture, active, category`, a spell row as
    // `"spell"` and a town row as `"other"`; past the list, nothing.
    g.set(
        "GetTrackingInfo",
        lua.create_function(|lua, index: Value| {
            let index = index_arg(lua, &index)?.unwrap_or(0);
            let (name, texture, active, category) = {
                let model = model_of(lua);
                let t = &model.minimap_tracking;
                let book = live_spells();
                match row(&book.tracking, live_class_mask(), index) {
                    None => return Ok(MultiValue::new()),
                    Some(Row::Spell(s)) => {
                        let active = t.spell() == s.spell_id;
                        (
                            s.name.clone(),
                            s.shown_icon(active).cloned(),
                            active,
                            "spell",
                        )
                    }
                    Some(Row::Town(i)) => (
                        TOWN_TYPES[i].token.to_string(),
                        Some(format!("{TRACKING_DIR}\\{}", TOWN_TYPES[i].file)),
                        t.town == Some(i),
                        "other",
                    ),
                }
            };
            // A town row names itself through its global string.
            let name = if category == "other" {
                super::get_text::global_text(lua, &name)
            } else {
                name
            };
            let str_or_nil = |s: Option<String>| -> mlua::Result<Value> {
                s.map_or(Ok(Value::Nil), |s| lua.create_string(&s).map(Value::String))
            };
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(&name)?),
                str_or_nil(texture)?,
                if active {
                    Value::Number(1.0)
                } else {
                    Value::Nil
                },
                Value::String(lua.create_string(category)?),
            ]))
        })?,
    )?;

    // SetTracking([index]) (`0x57f380`): a spell row casts the spell; a town row cancels the
    // tracking aura and loads the type; no number cancels the aura and clears the type.
    g.set(
        "SetTracking",
        lua.create_function(|lua, index: Value| {
            let index = index_arg(lua, &index)?;
            let Some(index) = index else {
                let spell = super::model_mut_of(lua).minimap_tracking.spell();
                if spell != 0 {
                    // The aura's cancel inside the call (`0x57f4b8`), then the spell's clear (`0x57f4c2`).
                    super::calls::make(lua, ScriptCall::CancelAura(spell));
                    let mut model = super::model_mut_of(lua);
                    model.minimap_tracking.set_spell(0);
                    // Queued with the frame's unique signals (`0x57f4cc`).
                    super::live::unique_signal(&mut model, "MINIMAP_UPDATE_TRACKING");
                }
                load_town(lua, None);
                return Ok(());
            };
            let town = {
                let model = super::model_mut_of(lua);
                let book = live_spells();
                let picked = match row(&book.tracking, live_class_mask(), index) {
                    None => return Ok(()),
                    Some(Row::Spell(s)) => Err(s.spell_id),
                    Some(Row::Town(i)) => Ok(i),
                };
                match picked {
                    Err(spell_id) => {
                        // The spell cast at the null guid.
                        drop(model);
                        super::calls::make(
                            lua,
                            ScriptCall::CastSpell {
                                spell_id,
                                at: CastAt::Selection,
                                via_book: false,
                            },
                        );
                        return Ok(());
                    }
                    Ok(i) => {
                        let spell = model.minimap_tracking.spell();
                        drop(model);
                        if spell != 0 {
                            // The tracking aura's cancel inside the call (`0x57f444`), ahead of the type's load (`0x57f458`).
                            super::calls::make(lua, ScriptCall::CancelAura(spell));
                        }
                        i
                    }
                }
            };
            load_town(lua, Some(town));
            Ok(())
        })?,
    )?;

    // GetTrackingTexture() (`0x57f4f0`), the stock button's icon.
    g.set(
        "GetTrackingTexture",
        lua.create_function(|lua, ()| {
            let book = live_spells();
            Ok(model_of(lua).minimap_tracking.texture(&book.tracking))
        })?,
    )?;

    Ok(())
}

impl super::UiScript {
    /// Stand `spells` in for the book's tracking spells and `class_id` for the player's class on
    /// this thread while no live view answers, for a test or a fixture.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_tracking_spells(&mut self, spells: Vec<TrackingSpell>, class_id: u8) {
        let book = live_spells();
        let book = super::PlayerBook {
            tracking: spells,
            ..(*book).clone()
        };
        super::spellbook::set_stand_in(Some(book), Some(class_id));
    }

    /// Whether `spell_id` is a known tracking spell (`0x53bd10`).
    pub fn is_tracking_spell(&self, spell_id: u32) -> bool {
        live_spells()
            .tracking
            .iter()
            .any(|s| s.spell_id == spell_id)
    }

    /// A test's tracking-spell setter (`0x57ea30`) where no view lends the global: the write, then
    /// [`tracking_spell_moved`](Self::tracking_spell_moved).
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_tracking_spell(&mut self, spell_id: u32) {
        // Only a known tracking spell moves it (`0x727760` add, `0x722090` removal).
        if spell_id != 0 && !self.is_tracking_spell(spell_id) {
            return;
        }
        self.model_mut().minimap_tracking.set_spell(spell_id);
        self.tracking_spell_moved(spell_id);
    }

    /// The tracking-spell setter's tail once the engine wrote the global (`0x57ea3d`): a spell
    /// clears the town type (`0x57ea41`), and either way `MINIMAP_UPDATE_TRACKING` is queued with
    /// the frame's unique signals (`0x57e0ed`, `0x57ea50`).
    pub fn tracking_spell_moved(&mut self, spell_id: u32) {
        if spell_id != 0 {
            load_town(&self.lua, None);
        } else {
            super::live::unique_signal(&mut self.model_mut(), "MINIMAP_UPDATE_TRACKING");
        }
    }

    /// The tracked-state load (`0x5128d0` → `0x57ea60`), before `VARIABLES_LOADED`: the town type
    /// `minimapTrackedInfo` names, if this class is offered it.
    pub fn load_tracked_state(&mut self, class_id: u8) {
        let town = {
            let model = self.model_ref();
            let saved = model
                .cvars
                .get("minimaptrackedinfo")
                .map(|s| s.value.clone())
                .unwrap_or_default();
            let class_mask = if class_id == 0 { 0 } else { 1u32 << class_id };
            towns(class_mask).find(|&i| TOWN_TYPES[i].token == saved)
        };
        if let Some(town) = town {
            load_town(&self.lua, Some(town));
        }
    }

    /// The active town type, which filters the minimap's blips.
    pub fn minimap_town_tracking(&self) -> Option<&'static TownType> {
        self.model_ref()
            .minimap_tracking
            .town
            .map(|i| &TOWN_TYPES[i])
    }

    /// The shapeshift-form update (`0x6da130`): a form entered with nothing tracked casts the first
    /// known tracking spell `allowed` admits in it.
    pub fn track_in_form(&mut self, allowed: impl Fn(u32) -> bool) {
        let pick = {
            let t = &self.model_ref().minimap_tracking;
            if t.spell() != 0 || t.town.is_some() {
                return;
            }
            live_spells()
                .tracking
                .iter()
                .map(|s| s.spell_id)
                .find(|&id| allowed(id))
        };
        if let Some(spell_id) = pick {
            super::calls::make(
                self.lua(),
                ScriptCall::CastSpell {
                    spell_id,
                    at: CastAt::Selection,
                    via_book: false,
                },
            );
        }
    }

    /// The trivial-quest tracking test (`0x57bf30`): the low-level quest type is the town type.
    pub fn tracking_trivial_quests(&self) -> bool {
        self.minimap_town_tracking()
            .is_some_and(|t| t.kind == TownKind::TrivialQuests)
    }

    /// The active tracking spell at the call, 0 for none.
    pub fn tracking_spell(&self) -> u32 {
        self.model_ref().minimap_tracking.spell()
    }
}

#[cfg(test)]
mod tests;
