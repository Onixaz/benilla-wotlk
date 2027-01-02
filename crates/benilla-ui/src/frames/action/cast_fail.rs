//! Cast-failure text, resolved in the three layers of the reference's handler:
//!
//! 1. The wire reason names a `SPELL_FAILED_*` GlobalStrings key ([`CAST_FAIL_KEYS`]).
//! 2. A per-reason errorId goes to the UI's error display: the default `0x2c` is a bare `"%s"`, an
//!    override replaces the text. The pet's handler has its own overrides ([`Caster`]); layers 1
//!    and 3 are shared.
//! 3. An argument arm fills the template's `%s`: the DBC arms in [`FailArgs::fill`], the item,
//!    subclass and two-word arms (`0x78`, `0x5c`, `0x19`-`0x1b`, `0x31`, `0x97`, `0x90`) in the
//!    drain.
//!
//! The combat log reads a second buffer the overrides never touch ([`CastFailLine::arg_text`]).
//! `0x30`'s arm fills nothing in the reference.

use crate::frames::action::errors::Caster;
use benilla_formats::{
    AreaTableCatalog, ShapeshiftForm, SpellDisplay, SpellFocusCatalog, SpellMechanicCatalog,
    TotemCategoryCatalog,
};
use std::collections::HashMap;

/// A shared reason to its `SPELL_FAILED_*` GlobalStrings key: 1.12.1's numbering, then the reasons
/// only 3.3.5a has. A 3.3.5a wire reason reaches this numbering through
/// `benilla_protocol::messages::wotlk_cast_fail_shared`.
pub const CAST_FAIL_KEYS: [&str; 193] = [
    "SPELL_FAILED_AFFECTING_COMBAT",             // 0x00
    "SPELL_FAILED_ALREADY_AT_FULL_HEALTH",       // 0x01
    "SPELL_FAILED_ALREADY_AT_FULL_POWER",        // 0x02
    "SPELL_FAILED_ALREADY_BEING_TAMED",          // 0x03
    "SPELL_FAILED_ALREADY_HAVE_CHARM",           // 0x04
    "SPELL_FAILED_ALREADY_HAVE_SUMMON",          // 0x05
    "SPELL_FAILED_ALREADY_OPEN",                 // 0x06
    "SPELL_FAILED_AURA_BOUNCED",                 // 0x07
    "SPELL_FAILED_AUTOTRACK_INTERRUPTED",        // 0x08
    "SPELL_FAILED_BAD_IMPLICIT_TARGETS",         // 0x09
    "SPELL_FAILED_BAD_TARGETS",                  // 0x0a
    "SPELL_FAILED_CANT_BE_CHARMED",              // 0x0b
    "SPELL_FAILED_CANT_BE_DISENCHANTED",         // 0x0c
    "SPELL_FAILED_CANT_BE_PROSPECTED",           // 0x0d
    "SPELL_FAILED_CANT_CAST_ON_TAPPED",          // 0x0e
    "SPELL_FAILED_CANT_DUEL_WHILE_INVISIBLE",    // 0x0f
    "SPELL_FAILED_CANT_DUEL_WHILE_STEALTHED",    // 0x10
    "SPELL_FAILED_CANT_STEALTH",                 // 0x11
    "SPELL_FAILED_CASTER_AURASTATE",             // 0x12
    "SPELL_FAILED_CASTER_DEAD",                  // 0x13
    "SPELL_FAILED_CHARMED",                      // 0x14
    "SPELL_FAILED_CHEST_IN_USE",                 // 0x15
    "SPELL_FAILED_CONFUSED",                     // 0x16
    "SPELL_FAILED_DONT_REPORT",                  // 0x17
    "SPELL_FAILED_EQUIPPED_ITEM",                // 0x18
    "SPELL_FAILED_EQUIPPED_ITEM_CLASS",          // 0x19
    "SPELL_FAILED_EQUIPPED_ITEM_CLASS_MAINHAND", // 0x1a
    "SPELL_FAILED_EQUIPPED_ITEM_CLASS_OFFHAND",  // 0x1b
    "SPELL_FAILED_ERROR",                        // 0x1c
    "SPELL_FAILED_FIZZLE",                       // 0x1d
    "SPELL_FAILED_FLEEING",                      // 0x1e
    "SPELL_FAILED_FOOD_LOWLEVEL",                // 0x1f
    "SPELL_FAILED_HIGHLEVEL",                    // 0x20
    "SPELL_FAILED_HUNGER_SATIATED",              // 0x21
    "SPELL_FAILED_IMMUNE",                       // 0x22
    "SPELL_FAILED_INTERRUPTED",                  // 0x23
    "SPELL_FAILED_INTERRUPTED_COMBAT",           // 0x24
    "SPELL_FAILED_ITEM_ALREADY_ENCHANTED",       // 0x25
    "SPELL_FAILED_ITEM_GONE",                    // 0x26
    "SPELL_FAILED_ITEM_NOT_FOUND",               // 0x27
    "SPELL_FAILED_ITEM_NOT_READY",               // 0x28
    "SPELL_FAILED_LEVEL_REQUIREMENT",            // 0x29
    "SPELL_FAILED_LINE_OF_SIGHT",                // 0x2a
    "SPELL_FAILED_LOWLEVEL",                     // 0x2b
    "SPELL_FAILED_LOW_CASTLEVEL",                // 0x2c
    "SPELL_FAILED_MAINHAND_EMPTY",               // 0x2d
    "SPELL_FAILED_MOVING",                       // 0x2e
    "SPELL_FAILED_NEED_AMMO",                    // 0x2f
    "SPELL_FAILED_NEED_AMMO_POUCH",              // 0x30
    "SPELL_FAILED_NEED_EXOTIC_AMMO",             // 0x31
    "SPELL_FAILED_NOPATH",                       // 0x32
    "SPELL_FAILED_NOT_BEHIND",                   // 0x33
    "SPELL_FAILED_NOT_FISHABLE",                 // 0x34
    "SPELL_FAILED_NOT_HERE",                     // 0x35
    "SPELL_FAILED_NOT_INFRONT",                  // 0x36
    "SPELL_FAILED_NOT_IN_CONTROL",               // 0x37
    "SPELL_FAILED_NOT_KNOWN",                    // 0x38
    "SPELL_FAILED_NOT_MOUNTED",                  // 0x39
    "SPELL_FAILED_NOT_ON_TAXI",                  // 0x3a
    "SPELL_FAILED_NOT_ON_TRANSPORT",             // 0x3b
    "SPELL_FAILED_NOT_READY",                    // 0x3c
    "SPELL_FAILED_NOT_SHAPESHIFT",               // 0x3d
    "SPELL_FAILED_NOT_STANDING",                 // 0x3e
    "SPELL_FAILED_NOT_TRADEABLE",                // 0x3f
    "SPELL_FAILED_NOT_TRADING",                  // 0x40
    "SPELL_FAILED_NOT_UNSHEATHED",               // 0x41
    "SPELL_FAILED_NOT_WHILE_GHOST",              // 0x42
    "SPELL_FAILED_NO_AMMO",                      // 0x43
    "SPELL_FAILED_NO_CHARGES_REMAIN",            // 0x44
    "SPELL_FAILED_NO_CHAMPION",                  // 0x45
    "SPELL_FAILED_NO_COMBO_POINTS",              // 0x46
    "SPELL_FAILED_NO_DUELING",                   // 0x47
    "SPELL_FAILED_NO_ENDURANCE",                 // 0x48
    "SPELL_FAILED_NO_FISH",                      // 0x49
    "SPELL_FAILED_NO_ITEMS_WHILE_SHAPESHIFTED",  // 0x4a
    "SPELL_FAILED_NO_MOUNTS_ALLOWED",            // 0x4b
    "SPELL_FAILED_NO_PET",                       // 0x4c
    "SPELL_FAILED_NO_POWER",                     // 0x4d
    "SPELL_FAILED_NOTHING_TO_DISPEL",            // 0x4e
    "SPELL_FAILED_NOTHING_TO_STEAL",             // 0x4f
    "SPELL_FAILED_ONLY_ABOVEWATER",              // 0x50
    "SPELL_FAILED_ONLY_DAYTIME",                 // 0x51
    "SPELL_FAILED_ONLY_INDOORS",                 // 0x52
    "SPELL_FAILED_ONLY_MOUNTED",                 // 0x53
    "SPELL_FAILED_ONLY_NIGHTTIME",               // 0x54
    "SPELL_FAILED_ONLY_OUTDOORS",                // 0x55
    "SPELL_FAILED_ONLY_SHAPESHIFT",              // 0x56
    "SPELL_FAILED_ONLY_STEALTHED",               // 0x57
    "SPELL_FAILED_ONLY_UNDERWATER",              // 0x58
    "SPELL_FAILED_OUT_OF_RANGE",                 // 0x59
    "SPELL_FAILED_PACIFIED",                     // 0x5a
    "SPELL_FAILED_POSSESSED",                    // 0x5b
    "SPELL_FAILED_REAGENTS",                     // 0x5c
    "SPELL_FAILED_REQUIRES_AREA",                // 0x5d
    "SPELL_FAILED_REQUIRES_SPELL_FOCUS",         // 0x5e
    "SPELL_FAILED_ROOTED",                       // 0x5f
    "SPELL_FAILED_SILENCED",                     // 0x60
    "SPELL_FAILED_SPELL_IN_PROGRESS",            // 0x61
    "SPELL_FAILED_SPELL_LEARNED",                // 0x62
    "SPELL_FAILED_SPELL_UNAVAILABLE",            // 0x63
    "SPELL_FAILED_STUNNED",                      // 0x64
    "SPELL_FAILED_TARGETS_DEAD",                 // 0x65
    "SPELL_FAILED_TARGET_AFFECTING_COMBAT",      // 0x66
    "SPELL_FAILED_TARGET_AURASTATE",             // 0x67
    "SPELL_FAILED_TARGET_DUELING",               // 0x68
    "SPELL_FAILED_TARGET_ENEMY",                 // 0x69
    "SPELL_FAILED_TARGET_ENRAGED",               // 0x6a
    "SPELL_FAILED_TARGET_FRIENDLY",              // 0x6b
    "SPELL_FAILED_TARGET_IN_COMBAT",             // 0x6c
    "SPELL_FAILED_TARGET_IS_PLAYER",             // 0x6d
    "SPELL_FAILED_TARGET_NOT_DEAD",              // 0x6e
    "SPELL_FAILED_TARGET_NOT_IN_PARTY",          // 0x6f
    "SPELL_FAILED_TARGET_NOT_LOOTED",            // 0x70
    "SPELL_FAILED_TARGET_NOT_PLAYER",            // 0x71
    "SPELL_FAILED_TARGET_NO_POCKETS",            // 0x72
    "SPELL_FAILED_TARGET_NO_WEAPONS",            // 0x73
    "SPELL_FAILED_TARGET_UNSKINNABLE",           // 0x74
    "SPELL_FAILED_THIRST_SATIATED",              // 0x75
    "SPELL_FAILED_TOO_CLOSE",                    // 0x76
    "SPELL_FAILED_TOO_MANY_OF_ITEM",             // 0x77
    "SPELL_FAILED_TOTEMS",                       // 0x78
    "SPELL_FAILED_TRAINING_POINTS",              // 0x79
    "SPELL_FAILED_TRY_AGAIN",                    // 0x7a
    "SPELL_FAILED_UNIT_NOT_BEHIND",              // 0x7b
    "SPELL_FAILED_UNIT_NOT_INFRONT",             // 0x7c
    "SPELL_FAILED_WRONG_PET_FOOD",               // 0x7d
    "SPELL_FAILED_NOT_WHILE_FATIGUED",           // 0x7e
    "SPELL_FAILED_TARGET_NOT_IN_INSTANCE",       // 0x7f
    "SPELL_FAILED_NOT_WHILE_TRADING",            // 0x80
    "SPELL_FAILED_TARGET_NOT_IN_RAID",           // 0x81
    "SPELL_FAILED_DISENCHANT_WHILE_LOOTING",     // 0x82
    "SPELL_FAILED_PROSPECT_WHILE_LOOTING",       // 0x83
    "SPELL_FAILED_PROSPECT_NEED_MORE",           // 0x84
    "SPELL_FAILED_TARGET_FREEFORALL",            // 0x85
    "SPELL_FAILED_NO_EDIBLE_CORPSES",            // 0x86
    "SPELL_FAILED_ONLY_BATTLEGROUNDS",           // 0x87
    "SPELL_FAILED_TARGET_NOT_GHOST",             // 0x88
    "SPELL_FAILED_TOO_MANY_SKILLS",              // 0x89
    "SPELL_FAILED_TRANSFORM_UNUSABLE",           // 0x8a
    "SPELL_FAILED_WRONG_WEATHER",                // 0x8b
    "SPELL_FAILED_DAMAGE_IMMUNE",                // 0x8c
    "SPELL_FAILED_PREVENTED_BY_MECHANIC",        // 0x8d
    "SPELL_FAILED_PLAY_TIME",                    // 0x8e
    "SPELL_FAILED_REPUTATION",                   // 0x8f
    "SPELL_FAILED_MIN_SKILL",                    // 0x90
    "SPELL_FAILED_UNKNOWN",                      // 0x91
    // 3.3.5a's own reasons, appended past 1.12.1's: the shared numbering of
    // `benilla_protocol::messages::wotlk_cast_fail_shared`.
    "SPELL_FAILED_SUCCESS",                        // 0x92
    "SPELL_FAILED_ALREADY_AT_FULL_MANA",           // 0x93
    "SPELL_FAILED_CANT_BE_DISENCHANTED_SKILL",     // 0x94
    "SPELL_FAILED_CANT_BE_MILLED",                 // 0x95
    "SPELL_FAILED_INCORRECT_AREA",                 // 0x96
    "SPELL_FAILED_NEED_MORE_ITEMS",                // 0x97
    "SPELL_FAILED_NOT_FLYING",                     // 0x98
    "SPELL_FAILED_NOT_WHILE_LOOTING",              // 0x99
    "SPELL_FAILED_TARGET_IS_PLAYER_CONTROLLED",    // 0x9a
    "SPELL_FAILED_TARGET_NO_RANGED_WEAPONS",       // 0x9b
    "SPELL_FAILED_TOTEM_CATEGORY",                 // 0x9c
    "SPELL_FAILED_NOT_IN_ARENA",                   // 0x9d
    "SPELL_FAILED_NOT_ON_SHAPESHIFT",              // 0x9e
    "SPELL_FAILED_NOT_ON_STEALTHED",               // 0x9f
    "SPELL_FAILED_NOT_ON_DAMAGE_IMMUNE",           // 0xa0
    "SPELL_FAILED_NOT_ON_MOUNTED",                 // 0xa1
    "SPELL_FAILED_TOO_SHALLOW",                    // 0xa2
    "SPELL_FAILED_TARGET_NOT_IN_SANCTUARY",        // 0xa3
    "SPELL_FAILED_TARGET_IS_TRIVIAL",              // 0xa4
    "SPELL_FAILED_BM_OR_INVISGOD",                 // 0xa5
    "SPELL_FAILED_EXPERT_RIDING_REQUIREMENT",      // 0xa6
    "SPELL_FAILED_ARTISAN_RIDING_REQUIREMENT",     // 0xa7
    "SPELL_FAILED_NOT_IDLE",                       // 0xa8
    "SPELL_FAILED_NOT_INACTIVE",                   // 0xa9
    "SPELL_FAILED_PARTIAL_PLAYTIME",               // 0xaa
    "SPELL_FAILED_NO_PLAYTIME",                    // 0xab
    "SPELL_FAILED_NOT_IN_BATTLEGROUND",            // 0xac
    "SPELL_FAILED_NOT_IN_RAID_INSTANCE",           // 0xad
    "SPELL_FAILED_ONLY_IN_ARENA",                  // 0xae
    "SPELL_FAILED_TARGET_LOCKED_TO_RAID_INSTANCE", // 0xaf
    "SPELL_FAILED_ON_USE_ENCHANT",                 // 0xb0
    "SPELL_FAILED_NOT_ON_GROUND",                  // 0xb1
    "SPELL_FAILED_CUSTOM_ERROR",                   // 0xb2
    "SPELL_FAILED_CANT_DO_THAT_RIGHT_NOW",         // 0xb3
    "SPELL_FAILED_TOO_MANY_SOCKETS",               // 0xb4
    "SPELL_FAILED_INVALID_GLYPH",                  // 0xb5
    "SPELL_FAILED_UNIQUE_GLYPH",                   // 0xb6
    "SPELL_FAILED_GLYPH_SOCKET_LOCKED",            // 0xb7
    "SPELL_FAILED_NO_VALID_TARGETS",               // 0xb8
    "SPELL_FAILED_ITEM_AT_MAX_CHARGES",            // 0xb9
    "SPELL_FAILED_NOT_IN_BARBERSHOP",              // 0xba
    "SPELL_FAILED_FISHING_TOO_LOW",                // 0xbb
    "SPELL_FAILED_ITEM_ENCHANT_TRADE_WINDOW",      // 0xbc
    "SPELL_FAILED_SUMMON_PENDING",                 // 0xbd
    "SPELL_FAILED_MAX_SOCKETS",                    // 0xbe
    "SPELL_FAILED_PET_CAN_RENAME",                 // 0xbf
    "SPELL_FAILED_TARGET_CANNOT_BE_RESURRECTED",   // 0xc0
];

/// A power type (`SpellRec+0xa4`) to its NO_POWER key (`0xa439c8`) and its power noun (`0x7fe4b0`);
/// health is `-2` (`0x808954`).
fn power_keys(power_type: u32) -> (&'static str, &'static str) {
    match power_type {
        1 => ("ERR_OUT_OF_RAGE", "RAGE"),
        2 => ("ERR_OUT_OF_FOCUS", "FOCUS"),
        3 => ("ERR_OUT_OF_ENERGY", "ENERGY"),
        4 => ("ERR_NOT_HAPPY_ENOUGH", "HAPPINESS"),
        5 => ("ERR_OUT_OF_RUNES", "RUNES"),
        6 => ("ERR_OUT_OF_RUNIC_POWER", "RUNIC_POWER"),
        0xFFFFFFFE => ("ERR_OUT_OF_HEALTH", "HEALTH"),
        _ => ("ERR_OUT_OF_MANA", "MANA"),
    }
}

/// The spell categories (`SpellRec+0x8`) the `0x28` and `0x3c` cooldown picks test.
fn is_potion(spell: Option<&SpellDisplay>) -> bool {
    spell.is_some_and(|d| matches!(d.category, 4 | 9))
}

fn is_food(spell: Option<&SpellDisplay>) -> bool {
    spell.is_some_and(|d| matches!(d.category, 0xA | 0xB))
}

/// The argument arms' inputs: the wire's argument word (`benilla-app`'s `CastFail::arg`) and the
/// DBC name tables; an arm whose table is missing declines.
#[derive(Default, Clone, Copy)]
pub struct FailArgs<'a> {
    pub arg: Option<u32>,
    /// `SpellFocusObject.dbc`, for `0x5e`.
    pub focus: Option<&'a SpellFocusCatalog>,
    /// `AreaTable.dbc`, for `0x5d`.
    pub areas: Option<&'a AreaTableCatalog>,
    /// `SpellMechanic.dbc`, for `0x8d`.
    pub mechanics: Option<&'a SpellMechanicCatalog>,
    /// `SpellShapeshiftForm.dbc`, for `0x56`, keyed by form id.
    pub forms: Option<&'a HashMap<u32, ShapeshiftForm>>,
    /// `TotemCategory.dbc`, for `0x9c`.
    pub totems: Option<&'a TotemCategoryCatalog>,
    /// `PowerDisplay.dbc`, for `0x4d`.
    pub power_displays: Option<&'a benilla_formats::PowerDisplayCatalog>,
    /// Our own power type (`UNIT_FIELD_BYTES_0` byte 3, `0x808990`), for `0x02`; `None` with no player.
    pub own_power: Option<u8>,
    /// The casting item's name, else the spell's (`0x808a0a`-`0x808a66`), for `0xb6`.
    pub item_name: Option<&'a str>,
}

/// The power tokens by power type (`0x7fe4b0`); a type past 6 has none.
const POWER_TOKENS: [&str; 7] = [
    "MANA",
    "RAGE",
    "FOCUS",
    "ENERGY",
    "HAPPINESS",
    "RUNES",
    "RUNIC_POWER",
];

/// What an argument arm produced, and when nothing, which exit the reference takes: every arm but
/// `0x56` declines to the shared default, which still displays the template, while `0x56` spends
/// `edi` as its loop counter and exits to the epilogue, past the display, the log and the cast
/// abort.
pub enum Fill {
    /// The name for the template's `%s`.
    Filled(String),
    /// Declined; the reference displays the unfilled template.
    Template,
    /// Declined; the reference displays nothing.
    Nothing,
}

impl FailArgs<'_> {
    /// The `%s` fill for the arms this module owns; `replace` matches the reference's printf
    /// because each template has one `%s`. `0x5e` and `0x5d` read the wire's argument word, never
    /// `Spell.dbc`, and name a `SpellFocusObject` or `AreaTable` row. Deviation: `0x5e` with no
    /// word falls back to the spell's own `RequiresSpellFocus`, which the reference never reads
    /// here, because it is the id vmangos sends (`Spell.cpp:4426`). `0x5d` has no such stand-in:
    /// vmangos takes its area from its own `spell_area` table (`Spell.cpp:4429`), which `Spell.dbc`
    /// does not carry.
    fn fill(&self, caster: Caster, reason: u8, spell: Option<&SpellDisplay>) -> Fill {
        let named = |name: Option<&str>| match name {
            Some(name) => Fill::Filled(name.to_string()),
            None => Fill::Template,
        };
        match reason {
            // `0x8d`, "Can't do that while stunned": the word is the local crowd-control ladder's
            // mechanic id, not the wire's.
            0x8D => named(self.arg.and_then(|id| self.mechanics?.name(id))),
            0x5D => named(self.arg.and_then(|id| self.areas?.name(id))),
            0x5E => {
                let id = self
                    .arg
                    .filter(|&id| id != 0)
                    .or_else(|| spell.map(|d| d.requires_spell_focus).filter(|&id| id != 0));
                named(id.and_then(|id| self.focus?.name(id)))
            }
            0x56 => self.shapeshift_forms(caster, spell),
            // `TOTEM_CATEGORY` (12340's 130, `0x808200`), the player's arm only: the category the
            // word names; a word with no row ends the cast with no line.
            0x9C if caster == Caster::Player => self
                .arg
                .and_then(|id| self.totems?.get(id))
                .map_or(Fill::Nothing, |t| Fill::Filled(t.name.clone())),
            _ => Fill::Template,
        }
    }

    /// `0x56` ONLY_SHAPESHIFT, "Must be in Cat Form": no wire word, but the spell's own `Stances`
    /// mask (`SpellRec+0x2c`), each set bit `b` naming the DBC's row `b`, which in 1.12's file is
    /// form id `b+1`. Empty names are skipped (1.12 ships fourteen) and the rest joined with
    /// `", "`. It never tests `StancesNot`, nor the permissive `AttributesEx2` bit `0x80000` the
    /// tooltip honours. No spell, no DBC or no name is [`Fill::Nothing`].
    fn shapeshift_forms(&self, caster: Caster, spell: Option<&SpellDisplay>) -> Fill {
        let (Some(forms), Some(stances)) = (self.forms, spell.map(|d| d.stances)) else {
            return Fill::Nothing;
        };
        let mut named = (0..u32::BITS)
            .filter(|b| stances & (1 << b) != 0)
            .filter_map(|b| forms.get(&(b + 1)))
            .map(|f| f.name.as_str())
            .filter(|n| !n.is_empty());
        match caster {
            // The pet's arm reads the same rows but leaves the loop at the first name; it never
            // joins.
            Caster::Pet => named.next().map(str::to_string),
            Caster::Player => {
                let all: Vec<&str> = named.collect();
                (!all.is_empty()).then(|| all.join(", "))
            }
        }
        .map_or(Fill::Nothing, Fill::Filled)
    }
}

/// The default errorId `0x2c`, a bare `"%s"`: the line is the first layer's string, and this
/// id's record decides the surface.
pub(crate) const PASSTHROUGH: &str = "ERR_SPELL_FAILED_S";

/// One resolved cast-failure line: the text, and the errorId's key, whose catalog record picks
/// the surface (the error display reads its kind); `ERR_SPELL_FAILED_NOTUNSHEATHED` is the one
/// yellow override.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CastFailLine {
    pub key: &'static str,
    pub text: String,
    /// The argText buffer the combat log reads (`edi`): the first-layer string, since an override
    /// changes only the displayed text. Only a filled arm, `0x02` and `0x4d` rewrite it; empty
    /// means the log reads the displayed text ([`Self::logged`]).
    pub arg_text: String,
    /// Whether the player's handler logs the line; its custom-error arm sets the shown flag
    /// (`0x808537`), which skips the combat log.
    pub logs: bool,
}

impl CastFailLine {
    /// A line on the default errorId, both buffers holding the same text, as after a filled arm.
    pub fn passthrough(text: String) -> Self {
        Self {
            key: PASSTHROUGH,
            arg_text: text.clone(),
            text,
            logs: true,
        }
    }

    /// What the combat log prints: the argText buffer, or when it is empty the last-error cell,
    /// which holds the displayed text.
    pub fn logged(&self) -> &str {
        if self.arg_text.is_empty() {
            &self.text
        } else {
            &self.arg_text
        }
    }

    /// The `0x4d` arm empties the argText buffer, so the log reads the displayed text. The pet's
    /// line is never logged; it is blanked only to keep one shape.
    fn arm_blanked(self) -> Self {
        Self {
            arg_text: String::new(),
            ..self
        }
    }

    fn fill(self, name: &str) -> Self {
        Self {
            text: self.text.replace("%s", name),
            ..self
        }
    }
}

/// The line for a failed cast, `None` where the reference shows nothing; `get` is the VM's
/// GlobalStrings lookup, and an absent or empty key shows nothing. Deviation: a reason past the
/// table prints its hex code, so an unknown reason is visible.
pub fn cast_fail_text(
    caster: Caster,
    reason: u8,
    spell: Option<&SpellDisplay>,
    args: FailArgs<'_>,
    get: &dyn Fn(&str) -> Option<String>,
) -> Option<CastFailLine> {
    let get_text = |key: &str| get(key).filter(|s| !s.is_empty());
    let key = CAST_FAIL_KEYS.get(usize::from(reason));
    // The player's handler reads `<key>_PET` first for a spell that teaches the pet (`0x808481`).
    let pet_text = key
        .filter(|_| caster == Caster::Player && spell.is_some_and(teaches_pet))
        .and_then(|k| get_text(&format!("{k}_PET")));
    // The raw first-layer string: the `_PET` text when there is one.
    let raw = pet_text.clone().or_else(|| key.and_then(|k| get_text(k)));
    // `[ebp-0x488]`, the first-layer string (`edi`): what the log reads for every reason no arm
    // claims, overrides included. Empty when 1.12 ships no such key.
    let first_layer = raw.as_deref().map(strip_tokens).unwrap_or_default();
    let get_display = |key: &'static str| {
        get_text(key).map(|text| CastFailLine {
            key,
            text,
            arg_text: first_layer.clone(),
            logs: true,
        })
    };
    // `0x4d`, both handlers' arm (`0x80569e`, `0x808935`): a spell with a `PowerDisplay.dbc` row
    // says that power's name, the rest their per-power line.
    let no_power = || {
        let row = spell.and_then(|d| args.power_displays?.get(d.power_display_id));
        let line = match row {
            Some(row) => {
                let noun = get_text(&row.tag).unwrap_or_else(|| row.tag.clone());
                get_display("ERR_OUT_OF_POWER_DISPLAY").map(|l| l.fill(&noun))
            }
            None => get_display(power_keys(spell.map_or(0, |d| d.power_type)).0),
        };
        line.map(CastFailLine::arm_blanked)
    };
    // The errorId overrides, from the caster's own handler; everything after this is shared.
    match caster {
        // Reasons above `0x8d` take the default arm, the rest the index table. Six overrides are
        // the `ERR_PET_SPELL_*` rows only this handler raises.
        Caster::Pet => match reason {
            0x00 => return get_display("ERR_PET_SPELL_AFFECTING_COMBAT"), // 0x14c
            0x13 => return get_display("ERR_PET_SPELL_DEAD"),             // 0x150
            0x32 => return get_display("ERR_PET_SPELL_NOPATH"),           // 0x151
            0x33 => return get_display("ERR_PET_SPELL_NOT_BEHIND"),       // 0x14e
            0x59 => return get_display("ERR_PET_SPELL_OUT_OF_RANGE"),     // 0x14d
            0x5F => return get_display("ERR_PET_SPELL_ROOTED"),           // 0x14b
            0x65 => return get_display("ERR_PET_SPELL_TARGETS_DEAD"),     // 0x14f
            // `((SpellRec+0x18 & 0x10) | 0x300) >> 4`, ability or spell only; unlike the player's,
            // no food or potion leg.
            0x3C => {
                return get_display(if spell.is_some_and(|d| d.attributes & 0x10 != 0) {
                    "ERR_ABILITY_COOLDOWN"
                } else {
                    "ERR_SPELL_COOLDOWN"
                });
            }
            // Health takes `0x123`, the rest a per-power table entry, the same five ids as the
            // player's, so [`power_keys`] serves both.
            0x4D => return no_power(),
            // The pet's custom error fills its buffer and shows nothing (`0x8059f5` -> `0x80581c`).
            CUSTOM_ERROR => return None,
            // The pet sends `0x01`, `0x02`, `0x09`, `0x18`, `0x28`, `0x41` and `0x8e` to its
            // generic arm, so it never says those lines. `0x17` goes there too and shows nothing
            // only because 1.12 ships no `SPELL_FAILED_DONT_REPORT`. `0x56`'s pet arm (errorId
            // `0xd6`, a bare `"%s"` like `0x2c`) is in [`FailArgs::fill`].
            _ => {}
        },
        // The player's overrides.
        Caster::Player => match reason {
            0x01 => return get_display("ERR_SPELL_FAILED_ALREADY_AT_FULL_HEALTH"),
            // 12340's 4 (`0x808982`): our own power type's token; no player, a type past 6 or an empty token fails the cast with no line (`0x808984`, `0x808997`, `0x8089b5` -> `0x8086ff`).
            0x02 => {
                let name = full_power_noun(args.own_power, get)?;
                let t = get_display("ERR_SPELL_FAILED_ALREADY_AT_FULL_POWER_S")?;
                // The reference puts only the power noun in the argText buffer: the log reads the
                // bare word.
                return Some(CastFailLine {
                    arg_text: name.clone(),
                    ..t.fill(&name)
                });
            }
            0x09 => return get_display("ERR_GENERIC_NO_TARGET"),
            // 12340's 12 (`0x80803f`): the spell's `Targets` picks the row, item before glyph
            // slot; neither keeps the passthrough.
            0x0A => {
                let targets = spell.map_or(0, |d| d.targets);
                if targets & 0x10 != 0 {
                    return get_display("ERR_INVALID_ITEM_TARGET"); // 0x14f
                }
                if targets & 0x2_0000 != 0 {
                    return get_display("ERR_INVALID_GLYPH_SLOT"); // 0x27c
                }
            }
            0x17 => return None, // DONT_REPORT jumps past the error display
            0x18 => return get_display("ERR_SPELL_FAILED_EQUIPPED_ITEM"),
            // 12340's 45 (`0x807fae`).
            0x28 => {
                return get_display(if is_food(spell) {
                    "ERR_FOOD_COOLDOWN"
                } else if is_potion(spell) {
                    "ERR_POTION_COOLDOWN"
                } else {
                    "ERR_ITEM_COOLDOWN"
                });
            }
            // 12340's 52 (`0x80802b`): the row is `%s`, filled with the reason's own text.
            0x2F => return get_display("ERR_NOAMMO_S").map(|l| l.fill(&first_layer)),
            0x3C => {
                let key = if is_food(spell) {
                    "ERR_FOOD_COOLDOWN"
                } else if is_potion(spell) {
                    "ERR_POTION_COOLDOWN"
                } else if spell.is_some_and(|d| d.attributes & 0x10 != 0) {
                    "ERR_ABILITY_COOLDOWN"
                } else {
                    "ERR_SPELL_COOLDOWN"
                };
                return get_display(key);
            }
            0x41 => return get_display("ERR_SPELL_FAILED_NOTUNSHEATHED"),
            0x4D => return no_power(),
            0x59 => return get_display("ERR_SPELL_OUT_OF_RANGE"),
            0x8E => return get_display("ERR_PLAY_TIME_EXCEEDED"),
            // 12340's 3, 170, 174, 178 and 184: no `SPELL_FAILED_*` string, only the row's.
            0x93 => return get_display("ERR_SPELL_FAILED_ALREADY_AT_FULL_MANA"), // `0x808075`
            0xB0 => return get_display("ERR_BAD_ON_USE_ENCHANT"),                // `0x808093`
            0xB4 => return get_display("ERR_TOO_MANY_SOCKETS"),                  // `0x80809d`
            0xB8 => return get_display("ERR_GENERIC_NO_VALID_TARGETS"),          // `0x808017`
            0xBE => return get_display("ERR_MAX_SOCKETS"),                       // `0x8080a7`
            // `0x808528`, only when the `_PET` read found nothing.
            CUSTOM_ERROR if pet_text.is_none() => return custom_error(args.arg, &get_text),
            _ => {}
        },
    }
    // The passthrough: errorId `0x2c` displays the key's string as is.
    if key.is_none() {
        return Some(CastFailLine::passthrough(format!(
            "Spell failed ({reason:#04x})"
        )));
    }
    let text = raw?;
    let line = CastFailLine::passthrough;
    // 12340's 176 and 181, the player's arms (`0x8089f3`, `0x808acd`): the template printed with the casting item's name, and with the first word as a number.
    if caster == Caster::Player {
        match reason {
            UNIQUE_GLYPH => {
                let name = args
                    .item_name
                    .or(spell.map(|d| d.name.as_str()))
                    .unwrap_or_default();
                return Some(line(text.replace("%s", name)));
            }
            FISHING_TOO_LOW => {
                let word = args.arg.map_or(-1, |w| w as i32);
                return Some(line(crate::strings::fill(
                    &text,
                    &[crate::strings::Arg::D(i64::from(word))],
                )));
            }
            _ => {}
        }
    }
    // The argument arms.
    match args.fill(caster, reason, spell) {
        Fill::Filled(name) => return Some(line(text.replace("%s", &name))),
        // The epilogue skips the log too.
        Fill::Nothing => return None,
        Fill::Template => {}
    }
    Some(line(strip_tokens(&text)))
}

/// Whether the player's display takes its silent exit (`0x8086ff`): no line and no log, and the cast ends as `DONT_REPORT` (`0x808705` -> `0x8055c0`); arms 4 (`0x808984`, `0x808997`, `0x8089b5`), 94 (`0x80885b`, `0x8088d9`) and 130 (`0x808723`).
pub fn exits_quietly(
    reason: u8,
    spell: Option<&SpellDisplay>,
    args: FailArgs<'_>,
    get: &dyn Fn(&str) -> Option<String>,
) -> bool {
    match reason {
        0x02 => full_power_noun(args.own_power, get).is_none(),
        0x56 | 0x9C => matches!(args.fill(Caster::Player, reason, spell), Fill::Nothing),
        _ => false,
    }
}

/// Arm 4's power noun: our power type's token, `None` with no player, a type past 6 or an empty token (`0x808984`, `0x808997`, `0x8089b5`, `0x8089be`).
fn full_power_noun(own_power: Option<u8>, get: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let power = own_power.filter(|&p| p <= 6)?;
    get(POWER_TOKENS[usize::from(power)]).filter(|s| !s.is_empty())
}

/// 12340's `SPELL_FAILED_CUSTOM_ERROR` (wire 172) in the shared numbering.
pub const CUSTOM_ERROR: u8 = 0xB2;

/// 12340's `SPELL_FAILED_DONT_REPORT` (wire 27) in the shared numbering.
pub const DONT_REPORT: u8 = 0x17;

/// 12340's `SPELL_FAILED_UNIQUE_GLYPH` (wire 176) in the shared numbering.
const UNIQUE_GLYPH: u8 = 0xB6;

/// 12340's `SPELL_FAILED_FISHING_TOO_LOW` (wire 181) in the shared numbering.
const FISHING_TOO_LOW: u8 = 0xBB;

/// A spell that teaches the pet: `Effect[0]` 57, or 36 on implicit target 5 (`0x808481`).
fn teaches_pet(d: &SpellDisplay) -> bool {
    d.effects[0] == 57 || (d.effects[0] == 36 && d.implicit_target_a1 == 5)
}

/// `0x7fef10`: the line is `SPELL_FAILED_CUSTOM_ERROR_<word>` on message row `0x30` (`0x7fef4f`). The word prints
/// signed, so a missing one (read as `0xffffffff`, `0x809af0`) asks for `_-1`; an absent key reads
/// empty and shows nothing. Never logged ([`CastFailLine::logs`]).
fn custom_error(
    arg: Option<u32>,
    get_text: &dyn Fn(&str) -> Option<String>,
) -> Option<CastFailLine> {
    let id = arg.map_or(-1, |w| w as i32);
    get_text(&format!("SPELL_FAILED_CUSTOM_ERROR_{id}")).map(|text| CastFailLine {
        key: PASSTHROUGH,
        text,
        arg_text: String::new(),
        logs: false,
    })
}

/// Deviation: a declined arm's template loses its tokens ("Missing reagent: %s" reads "Missing
/// reagent") where the reference shows the literal `%s`, because a raw token reads as broken.
/// Applied to both buffers.
fn strip_tokens(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    text.replace("%s", "")
        .replace("%d", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches([' ', ':', '.', '(', ')'])
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::action::errors::Caster;
    use std::collections::HashMap;

    /// Every 12340 wire reason, through the shared numbering, shows the key the reference's
    /// switch `0x7fcca0` names for it.
    #[test]
    fn each_3_3_5a_reason_reaches_the_reference_key() {
        use benilla_protocol::messages::{wotlk_cast_fail_shared, WOTLK_CAST_FAIL_KEYS};
        for (wire, key) in WOTLK_CAST_FAIL_KEYS.iter().enumerate() {
            let shared = wotlk_cast_fail_shared(wire as u8);
            assert_eq!(
                CAST_FAIL_KEYS[usize::from(shared)],
                *key,
                "wire reason {wire:#x}"
            );
        }
        assert_eq!(
            CAST_FAIL_KEYS[usize::from(wotlk_cast_fail_shared(0xff))],
            "SPELL_FAILED_UNKNOWN"
        );
    }

    /// Shipped 1.12 `GlobalStrings.lua` values.
    fn gs() -> HashMap<&'static str, &'static str> {
        HashMap::from([
            ("SPELL_FAILED_NO_AMMO", "Out of ammo"),
            ("SPELL_FAILED_OUT_OF_RANGE", "Out of range"),
            ("SPELL_FAILED_TOO_CLOSE", "Target too close"),
            ("SPELL_FAILED_NOT_READY", "Not yet recovered"),
            ("SPELL_FAILED_REAGENTS", "Missing reagent: %s"),
            ("SPELL_FAILED_ONLY_SHAPESHIFT", "Must be in %s"),
            ("ERR_SPELL_OUT_OF_RANGE", "Out of range."),
            ("ERR_GENERIC_NO_TARGET", "You have no target."),
            ("ERR_SPELL_COOLDOWN", "Spell is not ready yet."),
            ("ERR_ABILITY_COOLDOWN", "Ability is not ready yet."),
            ("ERR_POTION_COOLDOWN", "Item is not ready yet."),
            ("ERR_OUT_OF_MANA", "Not enough mana"),
            ("ERR_OUT_OF_RAGE", "Not enough rage"),
            (
                // Verbatim from the shipped file.
                "ERR_SPELL_FAILED_NOTUNSHEATHED",
                "You have to be unsheathed to do that!",
            ),
            // The pet's six; 1.12 ships no `ERR_PET_SPELL_NOPATH`.
            ("ERR_PET_SPELL_AFFECTING_COMBAT", "Your pet is in combat."),
            ("ERR_PET_SPELL_DEAD", "Your pet is dead."),
            (
                "ERR_PET_SPELL_NOT_BEHIND",
                "Your pet must be behind its target.",
            ),
            ("ERR_PET_SPELL_OUT_OF_RANGE", "Your pet is out of range."),
            ("ERR_PET_SPELL_ROOTED", "Your pet is unable to move."),
            ("ERR_PET_SPELL_TARGETS_DEAD", "Your pet\'s target is dead."),
            ("SPELL_FAILED_AFFECTING_COMBAT", "You are in combat"),
            ("SPELL_FAILED_CASTER_DEAD", "You are dead"),
            ("SPELL_FAILED_NOPATH", "No path available"),
            ("SPELL_FAILED_NOT_BEHIND", "You must be behind your target"),
            ("SPELL_FAILED_ROOTED", "You are unable to move"),
            ("SPELL_FAILED_TARGETS_DEAD", "Your target is dead"),
            ("SPELL_FAILED_BAD_IMPLICIT_TARGETS", "No target"),
            ("SPELL_FAILED_NOT_UNSHEATHED", "You must be unsheathed"),
            ("ERR_OUT_OF_FOCUS", "Not enough focus"),
        ])
    }

    #[test]
    fn the_pet_speaks_its_own_six_refusals() {
        let m = gs();
        let g = getter(&m);
        let say = |caster, reason| {
            cast_fail_text(caster, reason, None, FailArgs::default(), &g).map(|l| l.text)
        };
        for (reason, pet, player) in [
            (0x00, "Your pet is in combat.", "You are in combat"),
            (0x13, "Your pet is dead.", "You are dead"),
            (
                0x33,
                "Your pet must be behind its target.",
                "You must be behind your target",
            ),
            (0x59, "Your pet is out of range.", "Out of range."),
            (
                0x5F,
                "Your pet is unable to move.",
                "You are unable to move",
            ),
            (0x65, "Your pet\'s target is dead.", "Your target is dead"),
        ] {
            assert_eq!(
                say(Caster::Pet, reason).as_deref(),
                Some(pet),
                "pet {reason:#04x}"
            );
            assert_eq!(
                say(Caster::Player, reason).as_deref(),
                Some(player),
                "player {reason:#04x}"
            );
        }
    }

    /// The pet's `0x32` raises `0x151`, `ERR_PET_SPELL_NOPATH`; the player's is a passthrough.
    #[test]
    fn the_pets_nopath_is_silent_because_5875_ships_no_string() {
        let m = gs();
        let g = getter(&m);
        assert_eq!(
            cast_fail_text(Caster::Pet, 0x32, None, FailArgs::default(), &g),
            None
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x32, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "No path available"
        );
    }

    #[test]
    fn the_pet_has_no_food_or_potion_cooldown_leg() {
        let m = gs();
        let g = getter(&m);
        let potion = spell(0, 4, 0);
        let ability = spell(0, 0, 0x10);
        let text = |caster, d| {
            cast_fail_text(caster, 0x3C, Some(d), FailArgs::default(), &g)
                .unwrap()
                .text
        };
        assert_eq!(text(Caster::Player, &potion), "Item is not ready yet.");
        assert_eq!(text(Caster::Pet, &potion), "Spell is not ready yet.");
        // The ability leg is shared.
        assert_eq!(text(Caster::Player, &ability), "Ability is not ready yet.");
        assert_eq!(text(Caster::Pet, &ability), "Ability is not ready yet.");
    }

    /// `0x41` also changes surface: the player's override is yellow, the pet's passthrough red.
    #[test]
    fn the_pet_does_not_take_the_players_overrides() {
        use crate::messages::{kind_of, MsgKind};
        let m = gs();
        let g = getter(&m);
        let line = |caster, reason| {
            cast_fail_text(caster, reason, None, FailArgs::default(), &g).expect("a line")
        };

        assert_eq!(line(Caster::Player, 0x09).text, "You have no target.");
        assert_eq!(line(Caster::Pet, 0x09).text, "No target");

        let mine = line(Caster::Player, 0x41);
        assert_eq!(mine.key, "ERR_SPELL_FAILED_NOTUNSHEATHED");
        assert_eq!(kind_of(mine.key), MsgKind::Info);
        let its = line(Caster::Pet, 0x41);
        assert_eq!(its.key, PASSTHROUGH);
        assert_eq!(its.text, "You must be unsheathed");
        assert_eq!(kind_of(its.key), MsgKind::Error);
    }

    /// `0x4d` maps all seven power types (`0xa439c8`) plus health (`-2`, `0x808954`) for both the
    /// player and the pet (`0x8056cd`), including Death Knight runes (5) and runic power (6).
    #[test]
    fn no_power_maps_runes_runic_power_and_all_other_types() {
        let mut m = gs();
        m.insert("ERR_OUT_OF_ENERGY", "Not enough energy");
        m.insert("ERR_NOT_HAPPY_ENOUGH", "Not happy enough");
        m.insert("ERR_OUT_OF_RUNES", "Not enough runes");
        m.insert("ERR_OUT_OF_RUNIC_POWER", "Not enough runic power");
        m.insert("ERR_OUT_OF_HEALTH", "Not enough health");
        let g = getter(&m);
        for (ty, expected) in [
            (0, "Not enough mana"),
            (1, "Not enough rage"),
            (2, "Not enough focus"),
            (3, "Not enough energy"),
            (4, "Not happy enough"),
            (5, "Not enough runes"),
            (6, "Not enough runic power"),
            (0xFFFFFFFE, "Not enough health"),
        ] {
            let d = spell(ty, 0, 0);
            for caster in [Caster::Player, Caster::Pet] {
                let line = cast_fail_text(caster, 0x4D, Some(&d), FailArgs::default(), &g)
                    .expect("a line");
                assert_eq!(line.text, expected, "caster {caster:?} power type {ty}");
                assert_eq!(line.logged(), expected, "logged text matches displayed");
            }
        }
    }

    /// The pet's table holds the player's ids.
    #[test]
    fn the_pets_no_power_pick_is_the_players() {
        let m = gs();
        let g = getter(&m);
        let focus = spell(2, 0, 0);
        for caster in [Caster::Player, Caster::Pet] {
            assert_eq!(
                cast_fail_text(caster, 0x4D, Some(&focus), FailArgs::default(), &g)
                    .unwrap()
                    .text,
                "Not enough focus"
            );
        }
    }

    /// The player's handler hides `0x17` by control flow; the pet's passes it through to a string
    /// 1.12 does not ship.
    #[test]
    fn dont_report_is_silent_on_both_paths_for_two_different_reasons() {
        let m = gs();
        let g = getter(&m);
        assert!(!m.contains_key("SPELL_FAILED_DONT_REPORT"));
        for caster in [Caster::Player, Caster::Pet] {
            assert_eq!(
                cast_fail_text(caster, 0x17, None, FailArgs::default(), &g),
                None
            );
        }
    }

    /// `ERR_SPELL_FAILED_NOTUNSHEATHED` (id 320) has kind 1, the yellow `UI_INFO_MESSAGE`.
    #[test]
    fn the_unsheathed_refusal_is_yellow_and_its_neighbours_are_red() {
        use crate::messages::{kind_of, MsgKind};
        let m = gs();
        let g = getter(&m);

        let line =
            cast_fail_text(Caster::Player, 0x41, None, FailArgs::default(), &g).expect("a line");
        assert_eq!(line.key, "ERR_SPELL_FAILED_NOTUNSHEATHED");
        assert_eq!(kind_of(line.key), MsgKind::Info);

        // A red override, and a passthrough on errorId `0x2c`.
        let red =
            cast_fail_text(Caster::Player, 0x59, None, FailArgs::default(), &g).expect("a line");
        assert_eq!(red.key, "ERR_SPELL_OUT_OF_RANGE");
        assert_eq!(kind_of(red.key), MsgKind::Error);

        let through =
            cast_fail_text(Caster::Player, 0x43, None, FailArgs::default(), &g).expect("a line");
        assert_eq!(through.key, PASSTHROUGH);
        assert_eq!(kind_of(through.key), MsgKind::Error);
    }

    /// Prowl's `Stances = 0x1` names form 1, Maul's `0x90` forms 5 and 8, in mask order.
    #[test]
    fn only_shapeshift_names_the_forms_the_stance_mask_asks_for() {
        let m = gs();
        let g = getter(&m);
        let forms = forms([
            (1, "Cat Form"),
            (5, "Bear Form"),
            (8, "Dire Bear Form"),
            (9, ""),
        ]);
        let text = |stances: u32| {
            let d = SpellDisplay {
                stances,
                ..Default::default()
            };
            cast_fail_text(
                Caster::Player,
                0x56,
                Some(&d),
                FailArgs {
                    forms: Some(&forms),
                    ..FailArgs::default()
                },
                &g,
            )
            .map(|l| l.text)
        };
        assert_eq!(text(0x1).as_deref(), Some("Must be in Cat Form"));
        assert_eq!(
            text(0x90).as_deref(),
            Some("Must be in Bear Form, Dire Bear Form"),
        );
        // An empty name is skipped.
        assert_eq!(
            text(0x90 | 0x100).as_deref(),
            Some("Must be in Bear Form, Dire Bear Form"),
        );
        assert_eq!(text(0x101).as_deref(), Some("Must be in Cat Form"));
    }

    /// `0x56` declines to the epilogue and shows nothing; other arms show the stem.
    #[test]
    fn an_unfillable_only_shapeshift_says_nothing_at_all() {
        let m = gs();
        let g = getter(&m);
        let forms = forms([(1, "Cat Form"), (9, "")]);
        let line = |spell: Option<&SpellDisplay>, args| {
            cast_fail_text(Caster::Player, 0x56, spell, args, &g)
        };
        let with = FailArgs {
            forms: Some(&forms),
            ..FailArgs::default()
        };
        let empty_mask = SpellDisplay::default();
        let unnamed = SpellDisplay {
            stances: 0x100,
            ..Default::default()
        };
        let cat = SpellDisplay {
            stances: 0x1,
            ..Default::default()
        };
        assert_eq!(line(None, with), None, "no spell record");
        assert_eq!(line(Some(&cat), FailArgs::default()), None, "no DBC loaded");
        assert_eq!(line(Some(&empty_mask), with), None, "an empty stance mask");
        assert_eq!(
            line(Some(&unnamed), with),
            None,
            "a mask naming only unnamed rows"
        );
        // The control: `0x5c` declines to its stripped stem.
        assert_eq!(
            cast_fail_text(Caster::Player, 0x5C, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "Missing reagent"
        );
    }

    /// The pet's arm breaks at the first named form.
    #[test]
    fn the_pets_only_shapeshift_names_the_first_form_and_never_joins() {
        let m = gs();
        let g = getter(&m);
        let forms = forms([(1, "Cat Form"), (5, "Bear Form"), (8, "Dire Bear Form")]);
        let text = |caster, stances: u32| {
            let d = SpellDisplay {
                stances,
                ..Default::default()
            };
            cast_fail_text(
                caster,
                0x56,
                Some(&d),
                FailArgs {
                    forms: Some(&forms),
                    ..FailArgs::default()
                },
                &g,
            )
            .map(|l| l.text)
        };
        // Maul's mask: the player joins, the pet stops at the first.
        assert_eq!(
            text(Caster::Player, 0x90).as_deref(),
            Some("Must be in Bear Form, Dire Bear Form")
        );
        assert_eq!(
            text(Caster::Pet, 0x90).as_deref(),
            Some("Must be in Bear Form")
        );
        assert_eq!(text(Caster::Player, 0x1), text(Caster::Pet, 0x1));
        assert_eq!(
            text(Caster::Pet, 0x1).as_deref(),
            Some("Must be in Cat Form")
        );
        assert_eq!(text(Caster::Pet, 0x0), None);
    }

    #[test]
    fn the_combat_log_reads_the_argtext_buffer_not_the_displayed_line() {
        let m = gs();
        let g = getter(&m);
        let line = |reason, spell| {
            cast_fail_text(Caster::Player, reason, spell, FailArgs::default(), &g).expect("a line")
        };

        // An override with no arm: the screen and the log differ.
        let plain = spell(0, 0, 0);
        let cooldown = line(0x3C, Some(&plain));
        assert_eq!(cooldown.text, "Spell is not ready yet.");
        assert_eq!(cooldown.logged(), "Not yet recovered");

        let no_target = line(0x09, None);
        assert_eq!(no_target.text, "You have no target.");
        assert_eq!(no_target.logged(), "No target");

        let unsheathed = line(0x41, None);
        assert_eq!(unsheathed.text, "You have to be unsheathed to do that!");
        assert_eq!(unsheathed.logged(), "You must be unsheathed");

        // No override, no arm: one string.
        let ammo = line(0x43, None);
        assert_eq!(ammo.logged(), ammo.text);

        // `0x4d` blanks the buffer, so the log reads the screen's line.
        let rage = spell(1, 0, 0);
        let power = line(0x4D, Some(&rage));
        assert_eq!(power.text, "Not enough rage");
        assert_eq!(power.logged(), "Not enough rage");

        // A declined arm strips both buffers.
        let reagents = line(0x5C, None);
        assert_eq!(reagents.logged(), "Missing reagent");
        assert!(!reagents.logged().contains('%'));
    }

    #[test]
    fn already_at_full_power_logs_the_bare_power_noun() {
        let mut m = gs();
        m.insert(
            "ERR_SPELL_FAILED_ALREADY_AT_FULL_POWER_S",
            "You are already at full %s.",
        );
        m.insert("RAGE", "Rage");
        let g = getter(&m);
        // The spell costs mana; our own power type is rage (`0x808990`).
        let mana = spell(0, 0, 0);
        let ours = |p| FailArgs {
            own_power: Some(p),
            ..FailArgs::default()
        };
        let line = cast_fail_text(Caster::Player, 0x02, Some(&mana), ours(1), &g).unwrap();
        assert_eq!(line.text, "You are already at full Rage.");
        assert_eq!(line.logged(), "Rage");
    }

    /// 12340's 4 (`0x808982`): runic power is type 6's token; no player or a type past 6 shows nothing (`0x808997` -> `0x8086ff`).
    #[test]
    fn full_power_names_our_power_through_the_seven_tokens() {
        let mut m = gs();
        m.insert(
            "ERR_SPELL_FAILED_ALREADY_AT_FULL_POWER_S",
            "You are already at full %s.",
        );
        m.insert("RUNIC_POWER", "Runic Power");
        let g = getter(&m);
        let at = |p: Option<u8>| {
            cast_fail_text(
                Caster::Player,
                0x02,
                None,
                FailArgs {
                    own_power: p,
                    ..FailArgs::default()
                },
                &g,
            )
            .map(|l| l.text)
        };
        assert_eq!(
            at(Some(6)).as_deref(),
            Some("You are already at full Runic Power.")
        );
        assert_eq!(at(Some(7)), None);
        assert_eq!(at(None), None);
        // An empty token shows nothing and takes the silent exit (`0x8089be` -> `0x8086ff`).
        let mut empty = m.clone();
        empty.insert("RUNIC_POWER", "");
        let g = getter(&empty);
        let args = FailArgs {
            own_power: Some(6),
            ..FailArgs::default()
        };
        assert!(cast_fail_text(Caster::Player, 0x02, None, args, &g).is_none());
        assert!(exits_quietly(0x02, None, args, &g));
    }

    /// 12340's 176 (`0x8089f3`) names the casting item, else the spell; 181 (`0x808acd`) prints the first word as a number.
    #[test]
    fn a_unique_glyph_names_the_item_and_fishing_prints_its_word() {
        let mut m = gs();
        m.insert(
            "SPELL_FAILED_UNIQUE_GLYPH",
            "%s: That glyph is already inscribed.",
        );
        m.insert("SPELL_FAILED_FISHING_TOO_LOW", "Requires Fishing %d");
        let g = getter(&m);
        let mut glyph = spell(0, 0, 0);
        glyph.name = "Glyph of Fire".into();
        let item = FailArgs {
            item_name: Some("Glyph of Fireball"),
            ..FailArgs::default()
        };
        let text = |reason, d: Option<&SpellDisplay>, args| {
            cast_fail_text(Caster::Player, reason, d, args, &g).map(|l| l.text)
        };
        assert_eq!(
            text(UNIQUE_GLYPH, Some(&glyph), item).as_deref(),
            Some("Glyph of Fireball: That glyph is already inscribed.")
        );
        assert_eq!(
            text(UNIQUE_GLYPH, Some(&glyph), FailArgs::default()).as_deref(),
            Some("Glyph of Fire: That glyph is already inscribed.")
        );
        let word = FailArgs {
            arg: Some(225),
            ..FailArgs::default()
        };
        assert_eq!(
            text(FISHING_TOO_LOW, None, word).as_deref(),
            Some("Requires Fishing 225")
        );
    }

    fn forms<const N: usize>(
        rows: [(u32, &str); N],
    ) -> HashMap<u32, benilla_formats::ShapeshiftForm> {
        rows.into_iter()
            .map(|(id, name)| {
                (
                    id,
                    benilla_formats::ShapeshiftForm {
                        name: name.to_string(),
                        ..Default::default()
                    },
                )
            })
            .collect()
    }

    fn getter<'a>(
        map: &'a HashMap<&'static str, &'static str>,
    ) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| map.get(k).map(|s| (*s).to_string())
    }

    fn spell(power_type: u32, category: u32, attributes: u32) -> SpellDisplay {
        SpellDisplay {
            power_type,
            category,
            attributes,
            ..Default::default()
        }
    }

    /// The player's line for a 12340 wire reason, with none of the `SPELL_FAILED_*` strings
    /// 12340 lacks (3, 170, 174, 178, 184).
    fn player_line(wire: u8, spell: Option<&SpellDisplay>) -> Option<CastFailLine> {
        let m = HashMap::from([
            ("SPELL_FAILED_BAD_TARGETS", "Invalid target"),
            ("SPELL_FAILED_ITEM_NOT_READY", "Item is not ready yet"),
            (
                "SPELL_FAILED_NEED_AMMO",
                "Ammo needs to be in the paper doll ammo slot",
            ),
            ("ERR_SPELL_FAILED_ALREADY_AT_FULL_MANA", "full mana"),
            ("ERR_INVALID_ITEM_TARGET", "bad item"),
            ("ERR_INVALID_GLYPH_SLOT", "bad glyph slot"),
            ("ERR_ITEM_COOLDOWN", "item cooldown"),
            ("ERR_POTION_COOLDOWN", "potion cooldown"),
            ("ERR_FOOD_COOLDOWN", "too full"),
            ("ERR_NOAMMO_S", "%s"),
            ("ERR_BAD_ON_USE_ENCHANT", "bad on-use enchant"),
            ("ERR_TOO_MANY_SOCKETS", "too many sockets"),
            ("ERR_GENERIC_NO_VALID_TARGETS", "no valid targets"),
            ("ERR_MAX_SOCKETS", "max sockets"),
        ]);
        let reason = benilla_protocol::messages::wotlk_cast_fail_shared(wire);
        let line = cast_fail_text(
            Caster::Player,
            reason,
            spell,
            FailArgs::default(),
            &getter(&m),
        );
        line
    }

    /// The line's row key and text.
    fn player_row(wire: u8, spell: Option<&SpellDisplay>) -> (&'static str, String) {
        let line = player_line(wire, spell).expect("a line");
        (line.key, line.text)
    }

    fn targeting(targets: u32) -> SpellDisplay {
        SpellDisplay {
            targets,
            ..Default::default()
        }
    }

    #[test]
    fn full_mana_shows_its_own_row() {
        assert_eq!(
            player_row(3, None),
            ("ERR_SPELL_FAILED_ALREADY_AT_FULL_MANA", "full mana".into())
        );
        assert_eq!(player_line(3, None).unwrap().logged(), "full mana");
    }

    #[test]
    fn a_bad_item_target_shows_the_item_row() {
        // The item bit wins over the glyph bit.
        for targets in [0x10, 0x2_0010] {
            assert_eq!(
                player_row(12, Some(&targeting(targets))),
                ("ERR_INVALID_ITEM_TARGET", "bad item".into())
            );
        }
        assert_eq!(
            player_row(12, Some(&targeting(0x2))),
            (PASSTHROUGH, "Invalid target".into())
        );
        assert_eq!(player_row(12, None), (PASSTHROUGH, "Invalid target".into()));
    }

    #[test]
    fn a_bad_glyph_target_shows_the_glyph_row() {
        assert_eq!(
            player_row(12, Some(&targeting(0x2_0000))),
            ("ERR_INVALID_GLYPH_SLOT", "bad glyph slot".into())
        );
    }

    #[test]
    fn food_on_cooldown_shows_the_food_row() {
        for (category, key) in [
            (0, "ERR_ITEM_COOLDOWN"),
            (4, "ERR_POTION_COOLDOWN"),
            (9, "ERR_POTION_COOLDOWN"),
            (10, "ERR_FOOD_COOLDOWN"),
            (11, "ERR_FOOD_COOLDOWN"),
        ] {
            let d = spell(0, category, 0);
            assert_eq!(player_row(45, Some(&d)).0, key, "category {category}");
        }
    }

    #[test]
    fn no_ammo_shows_the_voiced_row_with_the_reasons_text() {
        assert_eq!(
            player_row(52, None),
            (
                "ERR_NOAMMO_S",
                "Ammo needs to be in the paper doll ammo slot".into()
            )
        );
    }

    #[test]
    fn a_bad_on_use_enchant_shows_its_own_row() {
        assert_eq!(
            player_row(170, None),
            ("ERR_BAD_ON_USE_ENCHANT", "bad on-use enchant".into())
        );
    }

    #[test]
    fn too_many_sockets_shows_its_own_row() {
        assert_eq!(
            player_row(174, None),
            ("ERR_TOO_MANY_SOCKETS", "too many sockets".into())
        );
    }

    #[test]
    fn no_valid_targets_shows_its_own_row() {
        assert_eq!(
            player_row(178, None),
            ("ERR_GENERIC_NO_VALID_TARGETS", "no valid targets".into())
        );
    }

    #[test]
    fn max_sockets_shows_its_own_row() {
        assert_eq!(
            player_row(184, None),
            ("ERR_MAX_SOCKETS", "max sockets".into())
        );
    }

    /// The table's anchors.
    #[test]
    fn the_key_table_holds_the_verified_anchors() {
        // 1.12.1's 146, then the 47 only 3.3.5a has.
        assert_eq!(CAST_FAIL_KEYS.len(), 146 + 47);
        assert_eq!(CAST_FAIL_KEYS[0x43], "SPELL_FAILED_NO_AMMO");
        assert_eq!(CAST_FAIL_KEYS[0x59], "SPELL_FAILED_OUT_OF_RANGE");
        assert_eq!(CAST_FAIL_KEYS[0x76], "SPELL_FAILED_TOO_CLOSE");
    }

    #[test]
    fn overrides_replace_and_passthrough_reads() {
        let m = gs();
        let g = getter(&m);
        assert_eq!(
            cast_fail_text(Caster::Player, 0x43, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "Out of ammo"
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x59, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "Out of range."
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x76, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "Target too close"
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x09, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "You have no target."
        );
        // 0x3c: a plain spell, an ability (`Attributes & 0x10`), a potion (category 4).
        let plain = spell(0, 0, 0);
        assert_eq!(
            cast_fail_text(Caster::Player, 0x3C, Some(&plain), FailArgs::default(), &g)
                .unwrap()
                .text,
            "Spell is not ready yet."
        );
        let ability = spell(1, 0, 0x10);
        assert_eq!(
            cast_fail_text(
                Caster::Player,
                0x3C,
                Some(&ability),
                FailArgs::default(),
                &g
            )
            .unwrap()
            .text,
            "Ability is not ready yet."
        );
        let potion = spell(0, 4, 0);
        assert_eq!(
            cast_fail_text(Caster::Player, 0x3C, Some(&potion), FailArgs::default(), &g)
                .unwrap()
                .text,
            "Item is not ready yet."
        );
    }

    #[test]
    fn no_power_names_the_spells_power_display_for_player_and_pet() {
        let mut m = gs();
        m.insert("ERR_OUT_OF_POWER_DISPLAY", "Not enough %s");
        m.insert("POWER_TYPE_PYRITE", "Pyrite");
        let g = getter(&m);
        let rows =
            benilla_formats::PowerDisplayCatalog::from_rows([benilla_formats::PowerDisplay {
                id: 41,
                actual_type: 3,
                tag: "POWER_TYPE_PYRITE".into(),
                rgb: [0; 3],
            }]);
        let args = FailArgs {
            power_displays: Some(&rows),
            ..FailArgs::default()
        };
        let barrel = SpellDisplay {
            power_type: 3,
            power_display_id: 41,
            ..Default::default()
        };
        for caster in [Caster::Player, Caster::Pet] {
            let line = cast_fail_text(caster, 0x4D, Some(&barrel), args, &g).unwrap();
            assert_eq!(line.key, "ERR_OUT_OF_POWER_DISPLAY");
            assert_eq!(line.text, "Not enough Pyrite");
        }
        // A row the file lacks falls back to the power's own line.
        let missing = SpellDisplay {
            power_display_id: 9,
            ..spell(1, 0, 0)
        };
        assert_eq!(
            cast_fail_text(Caster::Player, 0x4D, Some(&missing), args, &g)
                .unwrap()
                .text,
            "Not enough rage"
        );
    }

    #[test]
    fn no_power_reads_the_spells_power_family() {
        let m = gs();
        let g = getter(&m);
        let rage = spell(1, 0, 0);
        assert_eq!(
            cast_fail_text(Caster::Player, 0x4D, Some(&rage), FailArgs::default(), &g)
                .unwrap()
                .text,
            "Not enough rage"
        );
        let mana = spell(0, 0, 0);
        assert_eq!(
            cast_fail_text(Caster::Player, 0x4D, Some(&mana), FailArgs::default(), &g)
                .unwrap()
                .text,
            "Not enough mana"
        );
    }

    /// `0x17` is hidden by control flow and `0x08` by an unshipped key; `0x92` is off the table.
    #[test]
    fn suppression_hex_fallback_and_template_strip() {
        let m = gs();
        let g = getter(&m);
        assert_eq!(
            cast_fail_text(Caster::Player, 0x17, None, FailArgs::default(), &g),
            None
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x08, None, FailArgs::default(), &g),
            None
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0xC1, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "Spell failed (0xc1)"
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x5C, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "Missing reagent"
        );
    }

    /// The shipped `GlobalStrings.lua` run in a real VM and read by the drain's lookup.
    #[test]
    fn the_real_boot_resolves_the_real_strings() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let src = chain
            .read_file("Interface\\FrameXML\\GlobalStrings.lua")
            .expect("GlobalStrings.lua in the chain");
        let s = crate::script::UiScript::new().expect("VM");
        s.run(&String::from_utf8_lossy(&src)).expect("runs clean");
        let g = |key: &str| s.lua().globals().get::<String>(key).ok();

        assert_eq!(
            cast_fail_text(Caster::Player, 0x43, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "Out of ammo"
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x59, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "Out of range."
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x3C, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "Spell is not ready yet."
        );
        let rage = spell(1, 0, 0);
        assert_eq!(
            cast_fail_text(Caster::Player, 0x4D, Some(&rage), FailArgs::default(), &g)
                .unwrap()
                .text,
            "Not enough rage"
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x50, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "Cannot use while swimming"
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x58, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "Can only use while swimming"
        );
        // Keys 12340 does not ship show nothing.
        assert_eq!(
            cast_fail_text(Caster::Player, 0x08, None, FailArgs::default(), &g),
            None
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x21, None, FailArgs::default(), &g),
            None
        );

        // The pet's six and its unshipped NOPATH key, against the shipped file.
        for (reason, pet, player) in [
            (0x00, "Your pet is in combat.", "You are in combat"),
            (0x13, "Your pet is dead.", "You are dead"),
            (
                0x33,
                "Your pet must be behind its target.",
                "You must be behind your target.",
            ),
            (0x59, "Your pet is out of range.", "Out of range."),
            (
                0x5F,
                "Your pet is unable to move.",
                "You are unable to move",
            ),
            (0x65, "Your pet\'s target is dead.", "Your target is dead"),
        ] {
            assert_eq!(
                cast_fail_text(Caster::Pet, reason, None, FailArgs::default(), &g)
                    .map(|l| l.text)
                    .as_deref(),
                Some(pet),
                "pet {reason:#04x}"
            );
            assert_eq!(
                cast_fail_text(Caster::Player, reason, None, FailArgs::default(), &g)
                    .map(|l| l.text)
                    .as_deref(),
                Some(player),
                "player {reason:#04x}"
            );
        }
        assert_eq!(
            cast_fail_text(Caster::Pet, 0x32, None, FailArgs::default(), &g),
            None,
            "12340 ships no ERR_PET_SPELL_NOPATH, so the reference shows nothing"
        );
        assert!(
            g("PET_SPELL_NOPATH").is_some(),
            "and the near-miss key that made the old map look right IS shipped — which is the \
             whole trap"
        );

        // The argument arms against the real DBCs and templates.
        let focus =
            benilla_formats::load_spell_focus_catalog(&mut chain).expect("SpellFocusObject");
        let areas = benilla_formats::load_area_table_catalog(&mut chain).expect("AreaTable");
        let mechanics =
            benilla_formats::load_spell_mechanic_catalog(&mut chain).expect("SpellMechanic");
        let forms =
            benilla_formats::load_shapeshift_forms(&mut chain).expect("SpellShapeshiftForm.dbc");
        let totems = benilla_formats::load_totem_categories(&mut chain).expect("TotemCategory");
        let args = |arg: u32| FailArgs {
            arg: Some(arg),
            focus: Some(&focus),
            areas: Some(&areas),
            mechanics: Some(&mechanics),
            forms: Some(&forms),
            totems: Some(&totems),
            power_displays: None,
            own_power: None,
            item_name: None,
        };
        // `TOTEM_CATEGORY` names the tool category: 165 is the Mining Pick. The pet's table has no
        // such arm, and a word with no row shows nothing.
        assert_eq!(
            cast_fail_text(Caster::Player, 0x9C, None, args(165), &g)
                .unwrap()
                .text,
            "Requires Mining Pick"
        );
        assert_eq!(
            cast_fail_text(Caster::Pet, 0x9C, None, args(165), &g)
                .unwrap()
                .text,
            "Requires"
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x9C, None, args(9999), &g),
            None
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x8D, None, args(12), &g)
                .unwrap()
                .text,
            "Can't do that while stunned"
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x8D, None, args(5), &g)
                .unwrap()
                .text,
            "Can't do that while fleeing"
        );
        // An unknown mechanic strips to the stem.
        assert!(!cast_fail_text(Caster::Player, 0x8D, None, args(999), &g)
            .unwrap()
            .text
            .contains('%'));

        assert_eq!(
            cast_fail_text(Caster::Player, 0x5E, None, args(12), &g)
                .unwrap()
                .text,
            "Requires Starbreeze Village Moonwell"
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x5E, None, args(1), &g)
                .unwrap()
                .text,
            "Requires Anvil"
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x5D, None, args(1657), &g)
                .unwrap()
                .text,
            "You need to be in Darnassus."
        );
        // An unnamed id and an absent word both decline to the stem.
        assert_eq!(
            cast_fail_text(Caster::Player, 0x5E, None, args(999_999), &g)
                .unwrap()
                .text,
            "Requires"
        );
        assert_eq!(
            cast_fail_text(Caster::Player, 0x5D, None, FailArgs::default(), &g)
                .unwrap()
                .text,
            "You need to be in"
        );
        // `0x56` on the real `Spell.dbc`; Maul's two forms tell a join from naming the lowest bit.
        let catalog = benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc");
        let shifted = |spell_id: u32| {
            let d = catalog.get(spell_id).expect("a shipped spell");
            cast_fail_text(
                Caster::Player,
                0x56,
                Some(d),
                FailArgs {
                    forms: Some(&forms),
                    ..FailArgs::default()
                },
                &g,
            )
            .map(|l| l.text)
        };
        // Prowl's three ranks, `Stances = 0x1`.
        for prowl in [5215, 6783, 9913] {
            assert_eq!(
                shifted(prowl).as_deref(),
                Some("Must be in Cat Form"),
                "Prowl {prowl}"
            );
        }
        assert_eq!(
            shifted(6807).as_deref(),
            Some("Must be in Bear Form, Dire Bear Form"),
            "Maul's 0x90 names both bear rows, in mask order"
        );
        assert_eq!(
            shifted(1715).as_deref(),
            Some("Must be in Battle Stance, Berserker Stance"),
            "Hamstring's 0x50000 skips the Defensive row between them"
        );
        // A spell with no stance requirement reaches the epilogue, not the stem.
        assert_eq!(
            shifted(22812),
            None,
            "Barkskin carries an empty Stances mask"
        );

        // With no word, `0x5e` falls back to the spell's focus; spell 4976, the Crystal Phial's
        // "Filling", has focus 11.
        let filling = SpellDisplay {
            requires_spell_focus: 11,
            ..Default::default()
        };
        assert_eq!(
            cast_fail_text(
                Caster::Player,
                0x5E,
                Some(&filling),
                FailArgs {
                    focus: Some(&focus),
                    ..FailArgs::default()
                },
                &g
            )
            .unwrap()
            .text,
            "Requires Shadowglen Moonwell"
        );
    }

    /// `SPELL_FAILED_CUSTOM_ERROR` (wire 172) names its line by the word on the player's handler, never logged, a missing word or an id with no plain row showing nothing; the pet's handler shows nothing (`0x8059f5` -> `0x80581c`).
    #[test]
    fn a_custom_refusal_shows_the_row_its_word_names() {
        let m = HashMap::from([
            ("SPELL_FAILED_CUSTOM_ERROR_83", "A fire totem line"),
            // The stock file ships id 14 only under a suffixed key.
            ("SPELL_FAILED_CUSTOM_ERROR_14_NONE", "A tree line"),
        ]);
        let g = getter(&m);
        let say = |caster, arg| {
            cast_fail_text(
                caster,
                CUSTOM_ERROR,
                None,
                FailArgs {
                    arg,
                    ..FailArgs::default()
                },
                &g,
            )
        };
        assert_eq!(
            say(Caster::Pet, Some(83)),
            None,
            "the pet's arm shows nothing"
        );
        let line = say(Caster::Player, Some(83)).expect("the numbered row");
        assert_eq!(line.text, "A fire totem line");
        assert_eq!(line.key, PASSTHROUGH);
        assert!(!line.logs, "the custom arm skips the combat log");
        assert_eq!(say(Caster::Player, None), None, "no word asks for `_-1`");
        assert_eq!(say(Caster::Player, Some(14)), None, "no plain row");
        // The missing word prints signed.
        let m = HashMap::from([("SPELL_FAILED_CUSTOM_ERROR_-1", "A minus-one line")]);
        let g = getter(&m);
        assert_eq!(
            cast_fail_text(Caster::Player, CUSTOM_ERROR, None, FailArgs::default(), &g)
                .map(|l| l.text)
                .as_deref(),
            Some("A minus-one line")
        );
    }

    /// The player's `_PET` read: a pet-teaching spell (effect 57, or 36 on implicit target 5)
    /// takes `<key>_PET` as its first-layer string where one exists; the pet's handler never does.
    #[test]
    fn a_pet_teaching_spell_reads_the_pet_row_first() {
        let m = HashMap::from([
            ("SPELL_FAILED_LEVEL_REQUIREMENT", "A level line"),
            ("SPELL_FAILED_LEVEL_REQUIREMENT_PET", "A pet level line"),
            ("SPELL_FAILED_CUSTOM_ERROR_83", "A fire totem line"),
        ]);
        let g = getter(&m);
        let teach = |effect, target| SpellDisplay {
            effects: [effect, 0, 0],
            implicit_target_a1: target,
            ..Default::default()
        };
        let say = |caster, reason, d: &SpellDisplay| {
            cast_fail_text(
                caster,
                reason,
                Some(d),
                FailArgs {
                    arg: Some(83),
                    ..FailArgs::default()
                },
                &g,
            )
            .map(|l| (l.text, l.arg_text))
        };
        let pet_line = Some((
            "A pet level line".to_string(),
            "A pet level line".to_string(),
        ));
        assert_eq!(say(Caster::Player, 0x29, &teach(57, 0)), pet_line);
        assert_eq!(say(Caster::Player, 0x29, &teach(36, 5)), pet_line);
        for (caster, d) in [
            (Caster::Player, teach(36, 1)),
            (Caster::Player, teach(0, 5)),
            (Caster::Pet, teach(57, 0)),
        ] {
            assert_eq!(
                say(caster, 0x29, &d).map(|l| l.0).as_deref(),
                Some("A level line"),
                "{caster:?} {:?}",
                d.effects
            );
        }
        // No `_PET` custom row, so the custom arm still runs.
        assert_eq!(
            say(Caster::Player, CUSTOM_ERROR, &teach(57, 0))
                .map(|l| l.0)
                .as_deref(),
            Some("A fire totem line")
        );
    }
}
