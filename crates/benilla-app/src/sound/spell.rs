//! Spell-visual kit sounds: [`SpellKitSound`] (the kit's `SoundEntries.dbc` id, `SpellVisualKit`
//! column 15) played at the casting unit, split as the reference's looping test splits it. A plain
//! kit is a positioned one-shot; a looping kit (Fireball's buildup 702, Arcane Missiles' hum 3136)
//! is a channel tracked to the caster and owned by the spell effect that plays it, as the effect
//! holds its sound (`effect+0x34`), and stops when that effect ends (`0x6f87c0`). A kit whose
//! advanced row is no one-shot is its effect's too, one played once ending with its model, or with
//! its unit's effect list when it makes none.

use bevy::prelude::*;

use crate::creature_anim::{
    kit_makes_no_model, KitEffectClear, LoopHold, SpellKitSound, SpellVisuals, UnitEffectClear,
};
use crate::entities::dest_fx::BurstVoice;
use crate::entities::spell_fx::FxAttached;
use benilla_assets::WorldAssets;
use benilla_world::schedule::WorldStage;

use super::kit::{
    any_sound, kit_lasts, kit_looping, play_kit_ext, stop_spell_loops, Follow, KitRef, PlayExtras,
    SoundCategory, SoundKits, SpellLoop,
};
use super::{advanced, AudioListener, SoundConfig, SoundOutput};

#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
fn route_spell_kit_sounds(
    mut events: MessageReader<SpellKitSound>,
    mut list_clears: MessageReader<UnitEffectClear>,
    mut kit_clears: MessageReader<KitEffectClear>,
    spells: Option<Res<crate::ui_action::Spells>>,
    visuals: Option<Res<SpellVisuals>>,
    transforms: Query<&Transform, Without<Camera3d>>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
    effects: Query<&FxAttached>,
    bursts: Query<(Entity, &BurstVoice)>,
    mut ended_bursts: RemovedComponents<BurstVoice>,
) {
    for model in ended_bursts.read() {
        stop_spell_loops(&mut out, model, |_| true);
    }
    end_one_shots(&mut out, &effects);
    if !events.is_empty() {
        if let (Some(mut kits), Some(assets)) = (kits, assets) {
            route_kit_events(
                &mut events,
                visuals.as_deref(),
                &transforms,
                &effects,
                &bursts,
                &mut kits,
                &assets,
                &mut out,
                &config,
                listener.pos,
            );
        }
        events.clear();
    }
    for c in kit_clears.read() {
        end_flight_loops(&mut out, c);
    }
    for c in list_clears.read() {
        end_unit_loops(&mut out, c, spells.as_deref());
    }
}

/// End the advanced sounds of the kits played once whose carrying model is gone (`0x6f8843`).
fn end_one_shots(out: &mut SoundOutput, effects: &Query<&FxAttached>) {
    let ended = |s: &advanced::AdvancedSound| {
        let (unit, l) = (s.tag.source?, s.tag.spell_loop?);
        let LoopHold::OneShot(Some(carrier)) = l.hold else {
            return None;
        };
        let live = effects.get(unit);
        let live = live.is_ok_and(|e| e.has(l.spell_id, l.kit_id, carrier));
        (!live).then_some((unit, l))
    };
    while let Some((unit, l)) = out.advanced.sounds().iter().find_map(ended) {
        stop_spell_loops(out, unit, |o| o == l);
    }
}

/// A missile's flight ends the loops its targeting kit plays on the target (`0x6ff410`), named by
/// the fade stamp. A cast's and a channel object's kit clears come as [`SpellKitSound`]s, in order
/// with the plays.
fn end_flight_loops(out: &mut SoundOutput, c: &KitEffectClear) {
    let (Some(spell_id), Some(fade)) = (c.spell_id, c.fade) else {
        return;
    };
    let hold = LoopHold::Targeting(fade);
    stop_spell_loops(out, c.entity, |l| l.spell_id == spell_id && l.hold == hold);
}

/// The effect-list clear stops each looping effect's sound it ends, a one-shot rings out
/// (`0x6f8843`).
fn end_unit_loops(
    out: &mut SoundOutput,
    c: &UnitEffectClear,
    spells: Option<&crate::ui_action::Spells>,
) {
    stop_spell_loops(out, c.entity, |l| c.mode.ends(spells, l.spell_id));
}

/// Stop the loops of the effects an end message names, each effect's own sound alone
/// (`0x6f885d`).
fn end_loops(out: &mut SoundOutput, end: SpellKitSound) {
    match end {
        SpellKitSound::EndPrecast { entity, spell_id } => stop_spell_loops(out, entity, |l| {
            l.hold == LoopHold::Precast && spell_id.is_none_or(|id| id == l.spell_id)
        }),
        // `0x743b7a`
        SpellKitSound::EndSpell { entity, spell_id } => stop_spell_loops(out, entity, |l| {
            l.spell_id == spell_id && !matches!(l.hold, LoopHold::OneShot(_))
        }),
        SpellKitSound::EndKit { entity, kit_id } => {
            stop_spell_loops(out, entity, |l| l.kit_id == kit_id);
        }
        SpellKitSound::Play { .. } | SpellKitSound::PlayAt { .. } => {}
    }
}

/// Whether a looping effect's sound loops whatever its advanced row (`0x6f7ec4`, `0x6f7f47`): kit
/// `sound` loops and the visual kit `kit_id` makes no model.
fn forced_loop(
    kits: &SoundKits,
    visuals: Option<&SpellVisuals>,
    sound: u32,
    kit_id: u32,
    at_point: bool,
) -> bool {
    kit_looping(kits, sound)
        && kits.row(sound).is_some()
        && visuals.is_some_and(|v| kit_makes_no_model(&v.0, kit_id, at_point))
}

/// How a kit's sound at a point plays: a held one that `lasts` as its effect's own, any other once.
fn point_play(hold: Option<(Entity, u32, u32, LoopHold)>, lasts: bool) -> PlayExtras {
    let owner = hold.filter(|_| lasts);
    PlayExtras {
        source: owner.map(|(entity, ..)| entity),
        spell_loop: owner.map(|(_, spell_id, kit_id, hold)| SpellLoop {
            spell_id,
            kit_id,
            hold,
        }),
        once: owner.is_none(),
        // A point play stays at its position even when the caster owns it (`0x745c4d`).
        follow: Follow::Stay,
        ..default()
    }
}

/// Ring and stop this frame's kit sounds.
#[allow(clippy::too_many_arguments)] // the router's full sound state
fn route_kit_events(
    events: &mut MessageReader<SpellKitSound>,
    visuals: Option<&SpellVisuals>,
    transforms: &Query<&Transform, Without<Camera3d>>,
    effects: &Query<&FxAttached>,
    bursts: &Query<(Entity, &BurstVoice)>,
    kits: &mut SoundKits,
    assets: &WorldAssets,
    out: &mut SoundOutput,
    config: &SoundConfig,
    listener: Vec3,
) {
    // One ring per unit and kit per frame: the impact flash and the aura watcher's add edge can
    // both play a state kit in one packet burst. Plays in different frames both ring, and so do
    // the loops of two effects, each its own sound.
    let mut played_now: Vec<(Entity, u32, Option<SpellLoop>)> = Vec::new();
    for ev in events.read() {
        match *ev {
            SpellKitSound::Play {
                entity,
                kit_sound,
                spell_id,
                kit_id,
                hold,
            } => {
                let force_loop =
                    hold.is_some() && forced_loop(kits, visuals, kit_sound, kit_id, false);
                // A play that drops the loop flag (`0x7453f2`) keeps its row's usage (`0x4c6e4e`).
                let hold = match hold {
                    Some(hold) => kit_lasts(kits, kit_sound).then_some(hold),
                    None => (kits.usage(kit_sound) != advanced::USAGE_ONCE).then(|| {
                        let on = effects.get(entity).ok();
                        LoopHold::OneShot(on.and_then(|e| e.voice_of(spell_id, kit_id)))
                    }),
                };
                let spell_loop = hold.map(|hold| SpellLoop {
                    spell_id,
                    kit_id,
                    hold,
                });
                if played_now.contains(&(entity, kit_sound, spell_loop)) {
                    continue;
                }
                played_now.push((entity, kit_sound, spell_loop));
                if let Some(LoopHold::OneShot(Some(_))) = hold {
                    // The model took the place of the last play's, which ended (`0x6f87c0`).
                    stop_spell_loops(out, entity, |l| Some(l) == spell_loop);
                }
                let pos = transforms.get(entity).map(|t| t.translation).ok();
                let looping = spell_loop.is_some();
                // The line a headless probe greps to prove a spell's sound fired.
                debug!("spell kit sound {kit_sound} on {entity:?} (looping {looping})");
                if let Err(e) = play_kit_ext(
                    kits,
                    assets,
                    out,
                    config,
                    listener,
                    KitRef::Id(kit_sound),
                    pos,
                    SoundCategory::Sfx,
                    PlayExtras {
                        // A one-shot is no effect's to stop (`0x6f8868`).
                        source: spell_loop.map(|_| entity),
                        once: !looping,
                        force_loop,
                        spell_loop,
                        ..default()
                    },
                ) {
                    warn!("spell kit sound {kit_sound}: {e:#}");
                }
            }
            SpellKitSound::PlayAt {
                pos,
                kit_sound,
                hold,
            } => {
                // A kit played once sounds for the model that carries it.
                let carried = || {
                    let sounds = |v: &BurstVoice| v.kit_sound == kit_sound && v.at == pos;
                    let taken = |e| any_sound(out, |t| t.source == Some(e));
                    let mut models = bursts.iter().filter(|(_, v)| sounds(v)).map(|(e, _)| e);
                    let model = models.find(|&e| !taken(e))?;
                    Some((model, 0, 0, LoopHold::OneShot(None)))
                };
                let advanced = kits.usage(kit_sound) != advanced::USAGE_ONCE;
                let hold = hold.or_else(|| carried().filter(|_| advanced));
                let mut extras = match hold {
                    // An impact or area play drops the loop flag (`0x7453f8`), not the row's usage.
                    Some((.., LoopHold::OneShot(_))) => point_play(hold, advanced),
                    // Nothing would end it: its model is gone already.
                    None if advanced => continue,
                    _ => point_play(hold, kit_lasts(kits, kit_sound)),
                };
                if let Some((_, _, kit_id, LoopHold::Targeting(_))) = hold {
                    extras.force_loop = forced_loop(kits, visuals, kit_sound, kit_id, true);
                }
                debug!("spell kit sound {kit_sound} at {pos:?}");
                if let Err(e) = play_kit_ext(
                    kits,
                    assets,
                    out,
                    config,
                    listener,
                    KitRef::Id(kit_sound),
                    Some(pos),
                    SoundCategory::Sfx,
                    extras,
                ) {
                    warn!("spell kit sound {kit_sound}: {e:#}");
                }
            }
            SpellKitSound::EndPrecast { .. }
            | SpellKitSound::EndSpell { .. }
            | SpellKitSound::EndKit { .. } => {
                end_loops(out, *ev);
            }
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_systems(
        PostUpdate,
        route_spell_kit_sounds
            .in_set(super::SoundPlays)
            .in_set(WorldStage::Present),
    );
}

/// The live spell loops over a mock device, for the tests that follow a loop from its kit's play
/// to its effect's end.
#[cfg(test)]
pub(crate) struct LoopRig {
    device: kira::AudioManager<kira::backend::mock::MockBackend>,
    out: SoundOutput,
}

#[cfg(test)]
impl LoopRig {
    pub(crate) fn new() -> Self {
        Self {
            device: kira::AudioManager::new(Default::default()).expect("mock device"),
            out: SoundOutput {
                mixer: None,
                channels: Vec::new(),
                advanced: Default::default(),
                probe: None,
                zone_streams: 0,
                glue_streams: 0,
                cinematic_streams: 0,
                movie_streams: 0,
                voices_stolen: 0,
                voices_denied: 0,
                copies_dropped: 0,
                engine: super::engine::EngineSettings::default(),
                voice_filters: super::dsp::VoiceFilters::default(),
            },
        }
    }

    /// Take the messages as the router does, every kit a looping one.
    pub(crate) fn take(&mut self, msgs: impl IntoIterator<Item = SpellKitSound>) {
        for msg in msgs {
            if let SpellKitSound::Play {
                entity,
                kit_sound,
                spell_id,
                kit_id,
                hold: Some(hold),
            }
            | SpellKitSound::PlayAt {
                kit_sound,
                hold: Some((entity, spell_id, kit_id, hold)),
                ..
            } = msg
            {
                let fade = super::kit::ChannelFade::from_silence(1.0, 1.0);
                let mut c = super::kit::silent_loop(&mut self.device, kit_sound, entity, 0, fade);
                (c.effect, c.fade) = (None, None);
                c.spell_loop = Some(SpellLoop {
                    spell_id,
                    kit_id,
                    hold,
                });
                self.out.channels.push(c);
            }
            end_loops(&mut self.out, msg);
        }
    }

    pub(crate) fn end_flight(&mut self, clear: &KitEffectClear) {
        end_flight_loops(&mut self.out, clear);
    }

    /// The live loops' `(unit, kit sound, spell)`, oldest first.
    pub(crate) fn live(&self) -> Vec<(Entity, u32, u32)> {
        let row =
            |c: &super::kit::ActiveChannel| Some((c.source()?, c.kit, c.spell_loop?.spell_id));
        self.out.channels.iter().filter_map(row).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::creature_anim::EffectListClear;
    use crate::sound::kit::loops;

    /// The shipped impact-area kits that name a looping sound, which must not loop.
    #[test]
    fn shipped_impact_area_kits_include_looping_sounds() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).unwrap();
        let visuals = benilla_formats::load_spell_visual_catalog(&mut chain).unwrap();
        let kits = SoundKits::new(benilla_formats::load_sound_kit_catalog(&mut chain).unwrap());
        let count = visuals
            .visuals()
            .filter_map(|(_, stages)| visuals.kit(stages.impact_area_kit)?.sound)
            .filter(|&sound| kit_looping(&kits, sound))
            .count();
        assert_eq!(count, 4);
    }

    /// An impact at a point no model carries clears the loop bit (`0x7453f8`); a flight's targeting
    /// kit keeps it, as its effect's sound (`0x745454`).
    #[test]
    fn point_impact_plays_a_looping_row_once() {
        let impact = point_play(None, true);
        assert!(!loops(impact.force_loop, impact.once, 0x200));
        assert!(impact.source.is_none() && impact.spell_loop.is_none());
        let held = Some((id(1), 133, 5, LoopHold::Targeting(42)));
        let looping = point_play(held, true);
        assert!(loops(looping.force_loop, looping.once, 0x200));
        assert_eq!(looping.follow, Follow::Stay);
        assert_eq!(looping.source, Some(id(1)));
        assert_eq!(
            looping.spell_loop,
            Some(SpellLoop {
                spell_id: 133,
                kit_id: 5,
                hold: LoopHold::Targeting(42)
            })
        );
        let plain = point_play(held, false);
        assert!(plain.once && plain.source.is_none() && plain.spell_loop.is_none());
    }

    const HUM: u32 = 3012;

    fn id(n: u32) -> Entity {
        Entity::from_raw_u32(n).expect("a test entity id")
    }

    fn play(entity: Entity, spell_id: u32, hold: LoopHold) -> SpellKitSound {
        SpellKitSound::Play {
            entity,
            kit_sound: HUM,
            spell_id,
            kit_id: 5,
            hold: Some(hold),
        }
    }

    /// Two effects looping one kit on a unit hold a sound each, and each end stops its own
    /// (`0x6f885d`); another unit's stays.
    #[test]
    fn an_effects_end_stops_its_own_loop_alone() {
        let (unit, other) = (id(1), id(2));
        let mut rig = LoopRig::new();
        rig.take([
            play(unit, 1, LoopHold::Precast),
            play(unit, 2, LoopHold::State),
            play(unit, 3, LoopHold::State),
            play(other, 2, LoopHold::State),
        ]);
        let precast = |spell_id| SpellKitSound::EndPrecast {
            entity: unit,
            spell_id,
        };
        // Another spell's GO, and a GO of a channelled spell, end no loop.
        rig.take([precast(Some(9)), precast(Some(2))]);
        assert_eq!(rig.live().len(), 4);
        rig.take([SpellKitSound::EndSpell {
            entity: unit,
            spell_id: 2,
        }]);
        assert_eq!(
            rig.live(),
            [(unit, HUM, 1), (unit, HUM, 3), (other, HUM, 2)]
        );
        // A replacing cast ends the last one's precast whatever its spell, and nothing else.
        rig.take([precast(None)]);
        assert_eq!(rig.live(), [(unit, HUM, 3), (other, HUM, 2)]);
    }

    /// A flight's end stops its targeting kit's loop by the fade stamp (`0x6ff410`); a kit clear
    /// with no stamp is a cast's and stops none here.
    #[test]
    fn a_flights_end_stops_its_targeting_loop() {
        let unit = id(1);
        let mut rig = LoopRig::new();
        rig.take([
            play(unit, 1, LoopHold::Targeting(70)),
            play(unit, 1, LoopHold::Targeting(80)),
        ]);
        let clear = |fade| KitEffectClear {
            entity: unit,
            kit_id: 5,
            spell_id: Some(1),
            fade,
        };
        end_flight_loops(&mut rig.out, &clear(None));
        assert_eq!(rig.live().len(), 2);
        end_flight_loops(&mut rig.out, &clear(Some(70)));
        assert_eq!(rig.live().len(), 1);
    }

    /// A death stops each looping effect's sound but a death-persistent spell's; a release stops
    /// them all; another unit's loops stay (`0x6f8843`).
    #[test]
    fn a_list_clear_stops_the_units_looping_effects() {
        const SOULSTONE: u32 = 20707;
        let spells = EffectListClear::death_persistent_for_tests(SOULSTONE);
        let (unit, other) = (id(1), id(2));
        let mut rig = LoopRig::new();
        rig.take([
            play(unit, 133, LoopHold::Precast),
            play(unit, SOULSTONE, LoopHold::State),
            play(other, 133, LoopHold::Precast),
        ]);
        let clear = |mode| UnitEffectClear { entity: unit, mode };
        end_unit_loops(&mut rig.out, &clear(EffectListClear::Death), Some(&spells));
        assert_eq!(rig.live(), [(unit, HUM, SOULSTONE), (other, HUM, 133)]);
        end_unit_loops(
            &mut rig.out,
            &clear(EffectListClear::Release),
            Some(&spells),
        );
        assert_eq!(rig.live(), [(other, HUM, 133)]);
    }

    /// A state kit on an advanced loop: the effect's play lists it, the pump sounds it at the unit,
    /// and the effect's end stops it and takes it off the list (`0x6f885d`, `0x4c6402`).
    #[test]
    fn an_effects_advanced_loop_ends_with_the_effect() {
        use crate::sound::test_rig::{kit, Rig};
        use bevy::ecs::system::RunSystemOnce;
        let hum = benilla_formats::SoundKit {
            advanced_id: 1,
            flags: benilla_formats::sound_kit_flags::LOOPING,
            ..kit(HUM, 50.0)
        };
        let row = benilla_formats::SoundAdvancedRow {
            id: 1,
            duck: [1.0; 3],
            ..Default::default()
        };
        let mut rig = Rig::with([hum], [row]);
        rig.world.init_resource::<Messages<SpellKitSound>>();
        rig.world.init_resource::<Messages<UnitEffectClear>>();
        rig.world.init_resource::<Messages<KitEffectClear>>();
        let unit = rig.world.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
        let route = |rig: &mut Rig, msg: SpellKitSound| {
            rig.world.write_message(msg);
            rig.world
                .run_system_once(route_spell_kit_sounds)
                .expect("the router");
            rig.world.resource_mut::<Messages<SpellKitSound>>().clear();
            rig.frames(40, 0.1);
        };
        route(&mut rig, play(unit, 1, LoopHold::State));
        assert_eq!(rig.out().channels.len(), 1, "it loops past its one second");
        assert_eq!(rig.out().advanced.sounds().len(), 1);
        let end = |spell_id| SpellKitSound::EndSpell {
            entity: unit,
            spell_id,
        };
        route(&mut rig, end(2));
        assert_eq!(rig.out().channels.len(), 1, "another effect's end");
        route(&mut rig, end(1));
        assert!(rig.out().channels.is_empty());
        assert!(rig.out().advanced.sounds().is_empty());
    }

    /// The router over kit `HUM`, whose advanced row has `usage` and whose flags name no loop.
    fn advanced_rig(usage: i32) -> crate::sound::test_rig::Rig {
        advanced_rig_of(usage, 0)
    }

    /// The same with the kit's `flags`.
    fn advanced_rig_of(usage: i32, flags: u32) -> crate::sound::test_rig::Rig {
        use crate::sound::test_rig::{kit, Rig};
        let hum = benilla_formats::SoundKit {
            advanced_id: 1,
            flags,
            ..kit(HUM, 50.0)
        };
        let row = benilla_formats::SoundAdvancedRow {
            id: 1,
            usage,
            duck: [1.0; 3],
            interval: [100, 100],
            ..Default::default()
        };
        let mut rig = Rig::with([hum], [row]);
        rig.world.init_resource::<Messages<SpellKitSound>>();
        rig.world.init_resource::<Messages<UnitEffectClear>>();
        rig.world.init_resource::<Messages<KitEffectClear>>();
        rig
    }

    /// Route `msgs` and run `secs` on; whether the sound is listed and how many channels it has.
    fn route(
        rig: &mut crate::sound::test_rig::Rig,
        msgs: impl IntoIterator<Item = SpellKitSound>,
        secs: f32,
    ) -> (usize, usize) {
        rig.world.write_message_batch(msgs);
        rig.world
            .run_system_cached(route_spell_kit_sounds)
            .expect("the router");
        rig.frames((secs / 0.1).round() as usize, 0.1);
        (rig.out().advanced.sounds().len(), rig.out().channels.len())
    }

    /// A state kit's advanced sound loops by its row alone and follows its unit (`0x4c6e4e`).
    #[test]
    fn an_effects_advanced_loop_needs_no_loop_flag() {
        let mut rig = advanced_rig(advanced::USAGE_LOOP);
        let unit = rig.world.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
        let state = play(unit, 1, LoopHold::State);
        assert_eq!(route(&mut rig, [state], 4.0), (1, 1));
        rig.world.get_mut::<Transform>(unit).unwrap().translation.x = 9.0;
        rig.frame(0.1);
        assert_eq!(rig.out().advanced.sounds()[0].pos.x, 9.0);
        let end = SpellKitSound::EndSpell {
            entity: unit,
            spell_id: 1,
        };
        assert_eq!(route(&mut rig, [end], 0.0), (0, 0));
    }

    /// The end of an effect whose sound does not loop lets it ring out (`0x6f8868`).
    #[test]
    fn a_repeating_sound_rings_out_at_its_effects_end() {
        let mut rig = advanced_rig(advanced::USAGE_REPEAT);
        let unit = rig.world.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
        let state = play(unit, 1, LoopHold::State);
        assert_eq!(route(&mut rig, [state], 0.4), (1, 1));
        let end = SpellKitSound::EndSpell {
            entity: unit,
            spell_id: 1,
        };
        assert_eq!(route(&mut rig, [end], 0.3), (0, 1));
        rig.world.get_mut::<Transform>(unit).unwrap().translation.x = 9.0;
        rig.frame(0.1);
        assert_eq!(rig.out().channels[0].pos(), Some(Vec3::new(9.0, 0.0, 0.0)));
        assert_eq!(route(&mut rig, [], 2.0), (0, 0));
    }

    /// The visual kit 5 of the tests: a model on `effects`, or none.
    fn visuals(effect: Option<u32>) -> SpellVisuals {
        let mut kit = benilla_formats::VisualKit {
            id: 5,
            ..Default::default()
        };
        kit.effect_slots[0] = effect;
        let paths = std::collections::HashMap::from([(10, "Spells\\Slot.mdx".to_string())]);
        SpellVisuals(benilla_formats::SpellVisualCatalog::from_tables_with_paths(
            Default::default(),
            std::collections::HashMap::from([(5, kit)]),
            paths,
        ))
    }

    /// A looping effect with no model loops its sound whatever the row says when the kit does
    /// (`0x6f7ec4`, `0x6f7f47`); one with a model keeps the row's usage, as a play once does.
    #[test]
    fn a_model_less_effect_loops_its_looping_kit() {
        let at = Vec3::new(5.0, 0.0, 0.0);
        let targeting = |unit| SpellKitSound::PlayAt {
            pos: at,
            kit_sound: HUM,
            hold: Some((unit, 1, 5, LoopHold::Targeting(0))),
        };
        let held = |unit| play(unit, 1, LoopHold::State);
        let once = |unit| SpellKitSound::Play {
            entity: unit,
            kit_sound: HUM,
            spell_id: 1,
            kit_id: 5,
            hold: None,
        };
        let plays: [(&dyn Fn(Entity) -> SpellKitSound, usize); 3] =
            [(&held, 1), (&targeting, 1), (&once, 0)];
        for (msg, loops) in plays {
            for (effect, left) in [(None, loops), (Some(10), 0)] {
                let mut rig = advanced_rig_of(
                    advanced::USAGE_ONCE,
                    benilla_formats::sound_kit_flags::LOOPING,
                );
                rig.world.insert_resource(visuals(effect));
                let unit = rig.world.spawn(Transform::from_translation(at)).id();
                let msg = msg(unit);
                assert_eq!(
                    route(&mut rig, [msg], 3.0),
                    (left, left),
                    "{msg:?} {effect:?}"
                );
                let end = SpellKitSound::EndSpell {
                    entity: unit,
                    spell_id: 1,
                };
                assert_eq!(route(&mut rig, [end], 0.0), (0, 0), "{msg:?}");
            }
        }
    }

    /// A model-less area kit's advanced sound is its unit's, at its point: no spell's clear ends it,
    /// the unit's list clear does (`0x6f7e60`, `0x743b7a`).
    #[test]
    fn a_model_less_area_kits_sound_is_on_its_units_list() {
        for (usage, ringing) in [(advanced::USAGE_LOOP, 0), (advanced::USAGE_REPEAT, 1)] {
            let mut rig = advanced_rig(usage);
            let unit = rig.world.spawn(Transform::from_xyz(20.0, 0.0, 0.0)).id();
            let pos = Vec3::new(5.0, 0.0, 0.0);
            let ring = SpellKitSound::PlayAt {
                pos,
                kit_sound: HUM,
                hold: Some((unit, 1, 5, LoopHold::OneShot(None))),
            };
            let end = SpellKitSound::EndSpell {
                entity: unit,
                spell_id: 1,
            };
            route(&mut rig, [ring], 0.2);
            assert_eq!(route(&mut rig, [end], 0.2), (1, 1), "{usage}");
            assert_eq!(rig.out().channels[0].pos(), Some(pos));
            let mode = EffectListClear::Release;
            rig.world
                .write_message(UnitEffectClear { entity: unit, mode });
            assert_eq!(route(&mut rig, [], 0.1), (0, ringing), "{usage}");
        }
    }

    /// An area kit's advanced loop stops with the model that carries it (`0x6f8843`, `0x6f885d`).
    #[test]
    fn an_area_kits_advanced_loop_ends_with_its_model() {
        let mut rig = advanced_rig(advanced::USAGE_LOOP);
        let at = Vec3::new(5.0, 0.0, 0.0);
        let ring = SpellKitSound::PlayAt {
            pos: at,
            kit_sound: HUM,
            hold: None,
        };
        let voice = BurstVoice { kit_sound: HUM, at };
        let model = rig.world.spawn(voice).id();
        assert_eq!(route(&mut rig, [ring], 3.0), (1, 1));
        rig.world.despawn(model);
        assert_eq!(route(&mut rig, [], 0.0), (0, 0));
        assert_eq!(route(&mut rig, [ring], 3.0), (0, 0));
    }

    /// A cast kit's advanced loop ends with the first model made, not the spell's clear (`0x743b7a`).
    #[test]
    fn a_cast_kits_advanced_loop_ends_with_its_model() {
        const HAND: (u32, u16) = (70, 0x15);
        const HEAD: (u32, u16) = (71, 0x14);
        let mut rig = advanced_rig(advanced::USAGE_LOOP);
        let effects = |models: &[_]| FxAttached::played_once_for_tests(1, 5, models);
        let place = Transform::from_xyz(5.0, 0.0, 0.0);
        let unit = rig.world.spawn((place, effects(&[HAND, HEAD]))).id();
        let cast = SpellKitSound::Play {
            entity: unit,
            kit_sound: HUM,
            spell_id: 1,
            kit_id: 5,
            hold: None,
        };
        let clear = SpellKitSound::EndSpell {
            entity: unit,
            spell_id: 1,
        };
        assert_eq!(route(&mut rig, [cast], 3.0), (1, 1));
        assert_eq!(route(&mut rig, [clear], 1.0), (1, 1));
        assert_eq!(route(&mut rig, [cast], 1.0), (1, 1));
        rig.world.entity_mut(unit).insert(effects(&[HAND]));
        assert_eq!(route(&mut rig, [], 0.0), (0, 0));
        rig.world.entity_mut(unit).remove::<FxAttached>();
        assert_eq!(route(&mut rig, [cast], 3.0), (1, 1), "no model carries it");
        let gone = SpellKitSound::EndKit {
            entity: unit,
            kit_id: 5,
        };
        assert_eq!(route(&mut rig, [gone], 0.0), (0, 0));
    }
}
