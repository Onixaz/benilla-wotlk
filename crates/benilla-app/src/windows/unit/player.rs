//! The player-side state the verbs read at the call, as 12340's verbs read the live object: the
//! combo banks, the known and default languages, the player tests the macro conditions and their
//! verbs make, the equipped items `equipped` matches, and the name records `GetPlayerInfoByGUID`
//! reads and asks.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_ui::script::{ComboBank, EquippedRow, PlayerTest};

use benilla_session::net::ObjectStore;

/// `SPELL_AURA_COMPREHEND_LANGUAGE`, the aura the known test walks without a language spell
/// (`0x6e0700`).
const AURA_COMPREHEND_LANGUAGE: u32 = 0xf4;

/// `UNIT_FIELD_FLAGS_2` bit 3, the comprehend flag the known test reads first (`0x6e0690`) and the
/// flags watch announces (`0x73c650`).
pub(crate) const UNIT_FLAG2_COMPREHEND_LANG: u32 = 0x8;

/// What the player-side verbs read at the call beside the live view's own inputs.
#[derive(SystemParam)]
pub(crate) struct PlayerStateLive<'w, 's> {
    combo: Option<Res<'w, crate::spell::ComboPoints>>,
    languages: Option<Res<'w, super::LanguagesRes>>,
    default_languages: Option<Res<'w, super::DefaultLanguagesRes>>,
    player: Option<Res<'w, crate::player::Player>>,
    map: Option<Res<'w, benilla_world::world_map::CurrentMap>>,
    vehicle: super::SeatedVehicle<'w, 's>,
    classes: Option<Res<'w, crate::windows::items::ItemClasses>>,
    sub_classes: Option<Res<'w, crate::windows::items::ItemSubClasses>>,
}

/// Our player as the verbs find it, and the live view's other inputs a read takes.
pub(crate) struct Me<'a> {
    pub(crate) store: &'a ObjectStore,
    pub(crate) auras: Option<&'a crate::units::unit_auras::UnitAuras>,
}

impl PlayerStateLive<'_, '_> {
    /// Our active mover's pitch in radians (`GetUnitPitch`, `0x613330`, `0x6e6fc0`).
    pub(crate) fn mover_pitch(&self) -> f32 {
        self.player.as_deref().map_or(0.0, |p| p.mover_pitch())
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
        place: Option<&crate::game_world::area::PlayerPlace>,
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
            // Our body's swim status bit (`0x6124c2`, `0x5efa63`), not the movement word.
            PlayerTest::Swimming => player.is_some_and(|p| p.swim_status),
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
        names: Option<&crate::units::names::NameCache>,
        name_waits: Option<&mut crate::units::names::NameWaits>,
        commands: Option<&benilla_session::net::NetCommands>,
    ) {
        let (Some(names), Some(commands)) = (names, commands) else {
            return;
        };
        if names.full_name_record(guid, commands).is_none() {
            if let Some(waits) = name_waits {
                waits.wait_once(
                    crate::units::names::NameKey::Player(guid),
                    crate::units::names::NameWait::PlayerInfo,
                );
            }
        }
    }
}

/// `GetPlayerInfoByGUID`'s callback on its record (`0x608370`): on a success, the unit-name update
/// (`0x512b00`), which refreshes a held unit's tooltip (`0x512b2a`) and signals `UNIT_NAME_UPDATE`
/// to every token naming the guid (`0x512b3f`); a failure drops it silently (`0x608377`).
pub(crate) fn player_info_landed(world: &mut World, guid: u64, named: bool) {
    if !named {
        return;
    }
    // The update's unit lookup (`0x512b1b`, type mask 8): only a held unit's tooltip refreshes.
    let held = world
        .get_resource::<benilla_session::net::GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied())
        .and_then(|e| world.get::<ObjectStore>(e))
        .is_some_and(|s| s.0.is_unit());
    let mut ui = world.resource_mut::<crate::ui_host::script::live::UiEvents>();
    if held {
        ui.write(move |script| script.refresh_unit_tooltip(guid));
    }
    ui.unit_signal(guid, "UNIT_NAME_UPDATE", Vec::new());
}

/// The learn registrar's language case (`0x5420de`-`0x5420ec`): a learned spell whose first effect
/// declares a language files it and signals `LANGUAGE_LIST_CHANGED` (`0x4fb537`), whether or not
/// the list changed.
pub(crate) fn language_learned(
    ui: &mut dyn crate::windows::action::signals::SignalSink,
    spells: Option<&crate::windows::action::Spells>,
    spell_id: u32,
) {
    if spells.is_some_and(|s| s.catalog.declared_language(spell_id).is_some()) {
        ui.fire("LANGUAGE_LIST_CHANGED", Vec::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    /// `IsSwimming` and `[swimming]` read our body's swim status bit (`0x6124c2`, `0x5efa63`), not
    /// the movement word: set while a launch still holds the start back, and kept through the
    /// stopping decision.
    #[test]
    fn the_swimming_test_reads_the_swim_status_bit() {
        let read = |status: bool, word: crate::units::creature_anim::move_flags::MoveFlags| {
            let mut world = World::new();
            let mut player = crate::player::Player::with_move_flags(word);
            player.swim_status = status;
            world.insert_resource(player);
            world
                .run_system_once(|state: PlayerStateLive| {
                    let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[]));
                    let me = Me {
                        store: &store,
                        auras: None,
                    };
                    state.player_test(PlayerTest::Swimming, Some(me), None, false)
                })
                .unwrap()
        };
        let swimming = crate::units::creature_anim::move_flags::SWIMMING;
        let none = crate::units::creature_anim::move_flags::MoveFlags::empty();
        assert_eq!(read(true, none), Some(true), "the bit without the word");
        assert_eq!(
            read(false, swimming),
            Some(false),
            "the word without the bit"
        );
    }
}
