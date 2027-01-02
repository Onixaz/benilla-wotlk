//! The one `ScreenEffect.dbc` row our player is under: picked once a frame after the packets that
//! move it, as 12340 picks it inside their handlers (`0x4f88b0`), and read by the screen pass, the
//! world's light slot and the zone sounds (`0x4f7020`). Every part switches at once.

use bevy::prelude::*;

use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_formats::{ScreenEffectCatalog, ScreenEffectEntry, SpellCatalog};
use benilla_protocol::ObjectFields;
use benilla_world::ffx_glow::FfxDeathFade;

use crate::units::unit_auras::UnitAuras;
use benilla_session::net::{ObjectStore, SelfPlayer};

/// The effect aura that names a row by its misc value (`0x4f8950`).
const AURA_SCREEN_EFFECT: u32 = 0x104;

/// The row of a ghost outside an arena (`0x4f8982`).
const ROW_GHOST: u32 = 1;

/// The row under `PLAYER_FIELD_BYTES2` byte 3 bit `0x40` (`0x4f89b1`).
const ROW_INVIS_VISION: u32 = 81;

/// `ScreenEffect.dbc`; absent when the client data did not load.
#[derive(Resource)]
struct ScreenEffects(ScreenEffectCatalog);

/// What the selected row puts on the screen, the light and the sound; the default is no row
/// (`0x4f7145`).
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ActiveScreenEffect {
    /// The row's id, 0 for none.
    pub(crate) row: u32,
    /// The death pass in the glow pass's place.
    death_pass: bool,
    /// The `Light.dbc` slot that lights the world, 0 to 7.
    pub(crate) light_slot: Option<usize>,
    /// The row's `SoundAmbience.dbc` and `ZoneMusic.dbc` ids, 0 for none.
    pub(crate) sounds: (i32, i32),
}

impl ActiveScreenEffect {
    /// `0x4f7020`: the row applied over `self`, whose pass an `effect` above 3 leaves standing
    /// (`0x4f705a`). Effects 2 (netherworld) and 3 (swirling fog) hold the glow pass: benilla does
    /// not draw theirs.
    fn apply(self, row: Option<&ScreenEffectEntry>) -> Self {
        let Some(row) = row else {
            return Self::default();
        };
        Self {
            row: row.id,
            death_pass: match row.effect {
                1 => true,
                0 | 2 | 3 => false,
                _ => self.death_pass,
            },
            // Past slot 7 is no override (`0x7ecec6`).
            light_slot: usize::try_from(row.light_params_id)
                .ok()
                .filter(|slot| *slot <= 7),
            sounds: (row.sound_ambience_id as i32, row.zone_music_id as i32),
        }
    }
}

/// The selected row's id (`0x4f88b0`), 0 for none: the last aura with a screen effect, else the
/// ghost's outside an arena (`[0xbea570]` not 4), else the invisibility vision's.
fn selected_row(
    fields: &ObjectFields,
    auras: Option<&UnitAuras>,
    spells: Option<&SpellCatalog>,
    ghost: bool,
    in_arena: bool,
) -> u32 {
    if let (Some(auras), Some(spells)) = (auras, spells) {
        let named = auras.iter().rev().find_map(|aura| {
            let spell = spells.get(aura.spell_id)?;
            let at = spell
                .effect_apply_aura
                .iter()
                .position(|effect| *effect == AURA_SCREEN_EFFECT)?;
            Some(spell.effect_misc_value[at])
        });
        if let Some(row) = named {
            return u32::try_from(row).unwrap_or(0);
        }
    }
    if ghost && !in_arena {
        return ROW_GHOST;
    }
    if fields.player_aura_vision().is_some_and(|v| v & 0x40 != 0) {
        return ROW_INVIS_VISION;
    }
    0
}

/// `WOW_GHOST_PROBE=1|0`: pin the ghost-world look on or off without dying: on is row 1 whatever
/// else holds (the screen pass, the light slot, its sky and the sounds), off ignores the ghost flag.
/// The death events still follow the wire.
pub(crate) fn ghost_probe() -> Option<bool> {
    static PROBE: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *PROBE.get_or_init(|| match std::env::var("WOW_GHOST_PROBE").ok()?.trim() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    })
}

/// Selects the row and applies it. 12340 selects again at each of its inputs' changes: the aura's
/// application and fade (`0x71ea17`, `0x724a19`), the ghost bit (`0x6df769`), the vision bit
/// (`0x6da7ac`) and our player's creation (`0x6e6da0`, `0x6e8080`).
fn select_screen_effect(
    effects: Option<Res<ScreenEffects>>,
    spells: Option<Res<crate::windows::action::Spells>>,
    arena: crate::windows::arena::ArenaInstance,
    me: Query<(&ObjectStore, Option<&UnitAuras>), With<SelfPlayer>>,
    mut active: ResMut<ActiveScreenEffect>,
    mut ffx: ResMut<FfxDeathFade>,
) {
    let probe = ghost_probe();
    let id = match me.single() {
        _ if probe == Some(true) => ROW_GHOST,
        Ok((store, auras)) => selected_row(
            &store.0,
            auras,
            spells.as_deref().map(|s| &s.catalog),
            probe.unwrap_or_else(|| store.0.player_is_ghost()),
            arena.active(),
        ),
        Err(_) => 0,
    };
    let next = active.apply(effects.as_deref().and_then(|e| e.0.get(id)));
    active.set_if_neq(next);
    let pass = if next.death_pass { 1.0 } else { 0.0 };
    if ffx.0 != pass {
        ffx.0 = pass;
    }
}

fn load_screen_effects(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = benilla_formats::load_screen_effects(&mut assets.chain.lock_recover());
    match loaded {
        Ok(rows) => {
            info!("screen effects: {} rows", rows.len());
            commands.insert_resource(ScreenEffects(rows));
        }
        Err(e) => warn!("screen effects: ScreenEffect.dbc failed to load: {e:#}"),
    }
}

pub(super) fn plugin(app: &mut App) {
    app.init_resource::<ActiveScreenEffect>()
        .add_systems(Startup, load_screen_effects.after(AssetSet::Open))
        .add_systems(
            Update,
            // Ahead of the idle's zone sounds and the paint's light and pass.
            select_screen_effect.in_set(crate::game_loop::NetStep::Handlers),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::action::Spells;
    use crate::windows::battlefield::BattlefieldQueue;
    use benilla_protocol::field::{FIELD_PLAYER_FIELD_BYTES2, FIELD_PLAYER_FLAGS};
    use benilla_protocol::messages::{BattlefieldActive, BattlefieldStatus};

    const GHOST: (u16, u32) = (FIELD_PLAYER_FLAGS, 0x10);
    const VISION: (u16, u32) = (FIELD_PLAYER_FIELD_BYTES2, 0x4000_0000);

    /// Our player under the shipped tables and the one selection system.
    struct Rig(App);

    impl Rig {
        fn new() -> Option<Self> {
            let data = benilla_formats::wow_data_or_skip!(None);
            let mut chain = benilla_formats::open_chain(&data).expect("open the chain");
            let mut app = App::new();
            app.insert_resource(ScreenEffects(
                benilla_formats::load_screen_effects(&mut chain).expect("ScreenEffect"),
            ))
            .insert_resource(Spells {
                catalog: benilla_formats::load_spell_catalog(&mut chain).expect("Spell"),
                ..Spells::empty_for_tests()
            })
            .init_resource::<BattlefieldQueue>()
            .init_resource::<ActiveScreenEffect>()
            .init_resource::<FfxDeathFade>()
            .add_systems(Update, select_screen_effect);
            app.world_mut().spawn(SelfPlayer);
            Some(Self(app))
        }

        /// The row, pass and slot after one frame with these fields and `(slot, spell)` auras.
        fn under(
            &mut self,
            fields: &[(u16, u32)],
            auras: &[(u8, u32)],
        ) -> (u32, f32, Option<usize>) {
            let world = self.0.world_mut();
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(world)
                .expect("our player");
            let auras: Vec<_> = auras.iter().map(|&(slot, id)| (slot, id, 1)).collect();
            world.entity_mut(me).insert((
                ObjectStore(ObjectFields::from_pairs(fields)),
                UnitAuras::of(1, &auras),
            ));
            self.0.update();
            let active = self.0.world().resource::<ActiveScreenEffect>();
            let pass = self.0.world().resource::<FfxDeathFade>().0;
            (active.row, pass, active.light_slot)
        }

        fn sounds(&self) -> (i32, i32) {
            self.0.world().resource::<ActiveScreenEffect>().sounds
        }

        fn enter(&mut self, instance_type: u32) {
            let active = BattlefieldActive {
                map_id: 0,
                joined_queue: 1,
                shutdown_ms: 0,
                run_ms: 0,
                arena_faction: 0,
            };
            let status = BattlefieldStatus {
                queue: 1,
                status: 3,
                active: Some(active),
                ..Default::default()
            };
            let mut queue = self.0.world_mut().resource_mut::<BattlefieldQueue>();
            queue.apply(status, Some(instance_type));
        }
    }

    /// `0x4f88b0`: a ghost has row 1 in the world and in a battleground, and nothing in an arena.
    #[test]
    fn a_ghost_in_an_arena_has_no_row() {
        let Some(mut rig) = Rig::new() else { return };
        assert_eq!(rig.under(&[], &[]), (0, 0.0, None));
        assert_eq!(rig.sounds(), (0, 0));
        assert_eq!(rig.under(&[GHOST], &[]), (1, 1.0, Some(4)));
        assert_eq!(rig.sounds(), (462, 36));
        rig.enter(3);
        assert_eq!(rig.under(&[GHOST], &[]), (1, 1.0, Some(4)));
        rig.enter(4);
        assert_eq!(rig.under(&[GHOST], &[]), (0, 0.0, None));
        assert_eq!(rig.sounds(), (0, 0));
        // The vision's row is behind the ghost's and holds the glow pass.
        assert_eq!(rig.under(&[GHOST, VISION], &[]), (81, 0.0, Some(4)));
    }

    /// An aura's row needs no ghost, outranks the ghost's, and the last aura's wins; the death rows
    /// (82, 462, 482) take the death pass and it all ends with the aura.
    #[test]
    fn the_last_aura_s_row_outranks_the_ghost_s() {
        let Some(mut rig) = Rig::new() else { return };
        for (spell, row) in [(51671, 82), (61611, 462), (65250, 482)] {
            assert_eq!(rig.under(&[], &[(0, spell)]), (row, 1.0, Some(4)));
            assert_eq!(rig.under(&[], &[]), (0, 0.0, None));
        }
        // Ebon Hold's sky: the glow pass and slot 5, over the ghost's row too.
        assert_eq!(rig.under(&[GHOST], &[(0, 52598)]), (141, 0.0, Some(5)));
        assert_eq!(rig.sounds(), (472, 449));
        assert_eq!(
            rig.under(&[], &[(0, 52598), (3, 51671)]),
            (82, 1.0, Some(4))
        );
        assert_eq!(
            rig.under(&[], &[(0, 51671), (3, 52598)]),
            (141, 0.0, Some(5))
        );
        // Mist of the Kvaldir: the swirling fog's row, whose slot -1 is no override.
        assert_eq!(rig.under(&[], &[(0, 50203)]), (41, 0.0, None));
    }

    /// `0x4f7020`: slot 7 is the last one, an effect above 3 leaves the pass as it was with the
    /// row's light and sound applied, and no row clears all of it.
    #[test]
    fn a_row_applies_its_pass_light_and_sound() {
        let row = |effect, light_params_id| ScreenEffectEntry {
            id: 9,
            name: String::new(),
            effect,
            param: [0; 4],
            light_params_id,
            sound_ambience_id: 5,
            zone_music_id: 6,
        };
        let none = ActiveScreenEffect::default();
        let death = none.apply(Some(&row(1, 7)));
        assert!(death.death_pass);
        assert_eq!((death.light_slot, death.sounds), (Some(7), (5, 6)));
        for slot in [8, u32::MAX] {
            assert_eq!(none.apply(Some(&row(1, slot))).light_slot, None);
        }
        let kept = death.apply(Some(&row(4, 0)));
        assert!(kept.death_pass);
        assert_eq!(kept.light_slot, Some(0));
        for effect in [0, 2, 3] {
            assert!(!death.apply(Some(&row(effect, 4))).death_pass, "{effect}");
        }
        assert_eq!(death.apply(None), none);
    }
}
