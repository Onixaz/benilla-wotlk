//! The player-side state the verbs read at the call, as 12340's verbs read the live object: the
//! combo banks, the known and default languages, the player tests the macro conditions and their
//! verbs make, the equipped items `equipped` matches, and the name records `GetPlayerInfoByGUID`
//! reads and asks.

use std::collections::HashSet;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_ui::script::{ComboBank, EquippedRow, PlayerTest, ScriptValue};

use crate::net::ObjectStore;

/// `SPELL_AURA_COMPREHEND_LANGUAGE`, the aura the known test walks without a language spell
/// (`0x6e0700`).
const AURA_COMPREHEND_LANGUAGE: u32 = 0xf4;

/// `UNIT_FIELD_FLAGS_2` bit 3, the comprehend flag the known test reads first (`0x6e0690`) and the
/// flags watch announces (`0x73c650`).
pub(crate) const UNIT_FLAG2_COMPREHEND_LANG: u32 = 0x8;

/// The guids `GetPlayerInfoByGUID` asked with its callback (`0x614032`), once each while pending,
/// as the lookup adds a callback only once (`0x67d770` with unique set); the answer runs it
/// (`0x608370`). The world entry's wipe drops the pending records and their callbacks.
#[derive(Resource, Default)]
pub(crate) struct PlayerInfoAsks(pub(crate) HashSet<u64>);

impl crate::query_cache::AskOnce for PlayerInfoAsks {
    fn clear_pending(&mut self) {
        self.0.clear();
    }
}

/// What the player-side verbs read at the call beside the live view's own inputs.
#[derive(SystemParam)]
pub(crate) struct PlayerStateLive<'w, 's> {
    combo: Option<Res<'w, crate::spell::ComboPoints>>,
    languages: Option<Res<'w, super::LanguagesRes>>,
    default_languages: Option<Res<'w, super::DefaultLanguagesRes>>,
    player: Option<Res<'w, crate::player::Player>>,
    map: Option<Res<'w, benilla_world::world_map::CurrentMap>>,
    vehicle: super::SeatedVehicle<'w, 's>,
    classes: Option<Res<'w, crate::ui_items::ItemClasses>>,
    sub_classes: Option<Res<'w, crate::ui_items::ItemSubClasses>>,
    info_asks: Option<ResMut<'w, PlayerInfoAsks>>,
    /// Our player object (`0x4d4db0` on the active player).
    me: Query<'w, 's, Entity, With<crate::net::SelfPlayer>>,
}

/// Our player as the verbs find it, and the live view's other inputs a read takes.
pub(crate) struct Me<'a> {
    pub(crate) store: &'a ObjectStore,
    pub(crate) auras: Option<&'a crate::unit_auras::UnitAuras>,
}

impl PlayerStateLive<'_, '_> {
    /// Our player object's entity, `None` without it.
    pub(crate) fn me_entity(&self) -> Option<Entity> {
        self.me.iter().next()
    }

    /// `[player, pet]` (`0x513920`, `0x5d3520`).
    pub(crate) fn combo_banks(&self) -> Option<[ComboBank; 2]> {
        let c = self.combo.as_deref()?;
        let bank = |b: crate::spell::combo::Banked| ComboBank {
            points: b.points,
            target: b.target,
        };
        Some([bank(c.player), bank(c.pet)])
    }

    /// `GetNumLanguages`' walk (`0x500791`-`0x5007d4`): each `Languages.dbc` row through the known
    /// test (`0x6e0640`), by name.
    pub(crate) fn known_languages(
        &self,
        me: Me<'_>,
        known: impl IntoIterator<Item = u32>,
        spells: &benilla_formats::SpellCatalog,
        skill_lines: Option<&benilla_formats::SkillLineCatalog>,
    ) -> Vec<String> {
        let Some(languages) = self.languages.as_deref() else {
            return Vec::new();
        };
        let fields = &me.store.0;
        let has_skill_line = |line: u32| {
            (0..benilla_protocol::messages::PLAYER_SKILL_SLOTS)
                .filter_map(|i| fields.player_skill(i))
                .any(|slot| u32::from(slot.skill_id) == line)
        };
        // Without a language spell, the comprehend flag and an aura naming the language
        // (`0x6e0690`-`0x6e0717`).
        let comprehends = |lang: u32| {
            fields.unit_flags2() & UNIT_FLAG2_COMPREHEND_LANG != 0
                && me.auras.is_some_and(|auras| {
                    auras.slot_spells().iter().any(|&(spell, _)| {
                        spells.get(spell).is_some_and(|d| {
                            (0..3).any(|i| {
                                d.effect_apply_aura[i] == AURA_COMPREHEND_LANGUAGE
                                    && d.effect_misc_value[i] == lang as i32
                            })
                        })
                    })
                })
        };
        super::known_languages(
            known,
            spells,
            skill_lines,
            (
                fields.unit_race().unwrap_or(0),
                fields.unit_class().unwrap_or(0),
            ),
            has_skill_line,
            comprehends,
            &languages.0,
        )
    }

    /// `GetDefaultLanguage`'s name: our race's `BaseLanguage` (`0x6d5e70`) through `Languages.dbc`
    /// (`0x500939`-`0x50095a`).
    pub(crate) fn default_language(&self, me: Me<'_>) -> Option<String> {
        let race = me.store.0.unit_race()?;
        self.default_languages
            .as_deref()?
            .0
            .name(u32::from(race), 0)
            .map(str::to_string)
    }

    /// One player test; `me` is `None` without our player object, which answers only the two
    /// flyable tests (`0x7261b0`, `0x51a1d0`).
    pub(crate) fn player_test(
        &self,
        test: PlayerTest,
        me: Option<Me<'_>>,
        place: Option<&crate::area::PlayerPlace>,
        knows_cold_weather_flying: bool,
    ) -> Option<bool> {
        let flyable = || {
            crate::spell::usable::UsablePlace::of(
                place,
                self.map.as_deref().map(|m| m.0),
                Some(knows_cold_weather_flying),
            )
        };
        match test {
            PlayerTest::FlyableZone => return Some(flyable().flyable_zone),
            PlayerTest::FlyableArea => return Some(place.is_some_and(|p| p.flyable_area)),
            _ => {}
        }
        let fields = &me?.store.0;
        let player = self.player.as_deref();
        let flying = player.is_some_and(|p| p.flying);
        Some(match test {
            PlayerTest::Swimming => player
                .is_some_and(|p| p.move_flags() & crate::creature_anim::move_flags::SWIMMING != 0),
            PlayerTest::Mounted => fields.unit_is_mounted(),
            PlayerTest::Flying => flying,
            PlayerTest::FlyingOrVehicle => self.vehicle.flying(player).unwrap_or(flying),
            PlayerTest::Outdoors => flyable().outdoors,
            PlayerTest::Stealthed => fields.unit_is_stealthed(),
            PlayerTest::FlyableZone | PlayerTest::FlyableArea => unreachable!("answered above"),
        })
    }

    /// Our equipped items (`0x5efe81`, the bag's find over the worn slots): each slot's item, its
    /// inventory type and its class and subclass names, lowercased.
    pub(crate) fn equipped_for_macros(
        &self,
        me: Me<'_>,
        object: impl Fn(u64) -> Option<u32>,
        items: Option<&crate::items::Items>,
    ) -> Vec<EquippedRow> {
        let Some(items) = items else {
            return Vec::new();
        };
        (0u8..19)
            .filter_map(|slot| {
                let entry = object(me.store.0.player_inv_slot(slot)?)?;
                let t = items.template_cached(entry)?;
                let class = self.classes.as_deref().and_then(|c| c.0.name(t.class));
                let sub = self.sub_classes.as_deref();
                let names = [
                    class,
                    sub.and_then(|s| s.0.name(t.class, t.subclass)),
                    sub.and_then(|s| s.0.display_name(t.class, t.subclass)),
                ]
                .into_iter()
                .flatten()
                .map(str::to_lowercase)
                .collect();
                Some(EquippedRow {
                    inventory_type: t.inventory_type,
                    names,
                })
            })
            .collect()
    }

    /// `GetPlayerInfoByGUID`'s ask (`0x614032`): the callback filed once while the record pends,
    /// the query sent inside the call on a miss, and again after a denial (`0x67d770`).
    pub(crate) fn ask_player_info(
        &mut self,
        guid: u64,
        names: Option<&crate::names::NameCache>,
        commands: Option<&crate::net::NetCommands>,
    ) {
        let (Some(names), Some(commands), Some(asks)) =
            (names, commands, self.info_asks.as_deref_mut())
        else {
            return;
        };
        if names.full_name_record(guid, commands).is_none() {
            asks.0.insert(guid);
        }
    }
}

/// `GetPlayerInfoByGUID`'s callback on its record (`0x608370`): on a success, the unit-name update
/// (`0x512b00`), which refreshes a held unit's tooltip (`0x512b2a`) and signals `UNIT_NAME_UPDATE`
/// to every token naming the guid (`0x512b3f`); a failure drops it silently (`0x608377`).
pub(crate) fn player_info_landed(world: &mut World, guid: u64, named: bool) {
    let Some(mut asks) = world.get_resource_mut::<PlayerInfoAsks>() else {
        return;
    };
    if !asks.0.remove(&guid) || !named {
        return;
    }
    // The update's unit lookup (`0x512b1b`, type mask 8): only a held unit's tooltip refreshes.
    let held = world
        .get_resource::<crate::net::GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied())
        .and_then(|e| world.get::<ObjectStore>(e))
        .is_some_and(|s| s.0.is_unit());
    let mut ui = world.resource_mut::<crate::ui_script::live::UiEvents>();
    if held {
        ui.write(move |script| script.refresh_unit_tooltip(guid));
    }
    signal_unit(&mut ui, guid, "UNIT_NAME_UPDATE", Vec::new());
}

/// The unit-signal send (`0x60bf10`): `event` once to every token naming `guid` at the send, each
/// token its first argument (`0x60bf1f`, then `0x60bf32`-`0x60bf4c`); a guid no token names fires
/// nothing.
pub(crate) fn signal_unit(
    ui: &mut crate::ui_script::live::UiEvents,
    guid: u64,
    event: &'static str,
    args: Vec<ScriptValue>,
) {
    ui.write(move |script| script.fire_unit_event(guid, event, args));
}

/// The learn registrar's language case (`0x5420de`-`0x5420ec`): a learned spell whose first effect
/// declares a language files it and signals `LANGUAGE_LIST_CHANGED` (`0x4fb537`), whether or not
/// the list changed.
pub(crate) fn language_learned(
    ui: &mut dyn crate::ui_action::signals::SignalSink,
    spells: Option<&crate::ui_action::Spells>,
    spell_id: u32,
) {
    if spells.is_some_and(|s| s.catalog.declared_language(spell_id).is_some()) {
        ui.fire("LANGUAGE_LIST_CHANGED", Vec::new());
    }
}
