//! Spell-visual kit sounds: [`SpellKitSound`] (the kit's `SoundEntries.dbc` id, `SpellVisualKit`
//! column 15) played at the casting unit, split as the reference's looping test splits it. A plain
//! kit is a positioned one-shot; a looping kit (Fireball's buildup 702, Arcane Missiles' hum 3136)
//! is a channel tracked to the caster and owned by the spell effect that plays it, as the effect
//! holds its sound (`effect+0x34`), and stops when that effect ends (`0x6f87c0`).

use bevy::prelude::*;

use crate::creature_anim::spell_visual::{kit_sound_by_model, kit_sound_can_be_own};
use crate::creature_anim::{
    KitEffectClear, LoopHold, SpellKitSound, SpellVisuals, UnitEffectClear,
};
use crate::far_sight::Viewer;
use crate::net::ActiveMover;
use benilla_assets::WorldAssets;
use benilla_world::schedule::WorldStage;

use super::kit::{
    kit_looping, play_kit_ext, stop_spell_loops, ChannelFade, Follow, KitRef, PlayExtras,
    SoundCategory, SoundKits, SpellLoop, AREA_FADE_IN_SECS, AREA_FADE_OUT_SECS,
};
use super::{AudioListener, SoundConfig, SoundOutput};

#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
fn route_spell_kit_sounds(
    mut events: MessageReader<SpellKitSound>,
    mut list_clears: MessageReader<UnitEffectClear>,
    mut kit_clears: MessageReader<KitEffectClear>,
    spells: Option<Res<crate::ui_action::Spells>>,
    visuals: Option<Res<SpellVisuals>>,
    transforms: Query<&Transform, Without<Camera3d>>,
    movers: Query<Entity, With<ActiveMover>>,
    viewer: Viewer,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    if !events.is_empty() {
        if let (Some(mut kits), Some(assets)) = (kits, assets) {
            route_kit_events(
                &mut events,
                &transforms,
                viewer.our_unit(movers.iter().next()),
                |spell_id, kit_id| {
                    visuals.as_deref().is_some_and(|v| {
                        kit_sound_can_be_own(spells.as_deref(), &v.0, spell_id, kit_id)
                    })
                },
                |kit_id| {
                    visuals
                        .as_deref()
                        .is_some_and(|v| kit_sound_by_model(&v.0, kit_id))
                },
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
        SpellKitSound::EndSpell { entity, spell_id } => {
            stop_spell_loops(out, entity, |l| l.spell_id == spell_id);
        }
        SpellKitSound::EndKit { entity, kit_id } => {
            stop_spell_loops(out, entity, |l| l.kit_id == kit_id);
        }
        SpellKitSound::Play { .. } | SpellKitSound::PlayAt { .. } => {}
    }
}

/// How a kit's sound at a point plays: a held looping one as its effect's own, any other once.
fn point_play(hold: Option<(Entity, u32, u32, LoopHold)>, looping: bool) -> PlayExtras {
    let owner = hold.filter(|_| looping);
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

/// Whether a kit's sound loops while `hold` lasts: by the kit's flag, a DynamicObject's always.
fn loops_while_held(hold: LoopHold, kit_loops: bool) -> bool {
    hold == LoopHold::Area || kit_loops
}

/// What `hold` adds to a kit's play at a unit: a DynamicObject's loops whatever the kit's flag, fades
/// in and stays where it starts (`0x70505f`-`0x7050c3`).
fn held_play(hold: Option<LoopHold>) -> PlayExtras {
    if hold != Some(LoopHold::Area) {
        return PlayExtras::default();
    }
    PlayExtras {
        force_loop: true,
        follow: Follow::Stay,
        fade: Some(ChannelFade::from_silence(
            AREA_FADE_IN_SECS,
            AREA_FADE_OUT_SECS,
        )),
        ..default()
    }
}

/// Whether a cinematic keeps a kit's sound from starting: one an effect model plays, as the model
/// loads (`0x6f9bee`), and no DynamicObject's, which is its own.
fn cinematic_mutes(config: &SoundConfig, by_model: bool, hold: Option<LoopHold>) -> bool {
    config.music_suppressed && by_model && hold != Some(LoopHold::Area)
}

/// Ring and stop this frame's kit sounds.
#[allow(clippy::too_many_arguments)] // the router's full sound state
fn route_kit_events(
    events: &mut MessageReader<SpellKitSound>,
    transforms: &Query<&Transform, Without<Camera3d>>,
    // The unit whose kit sounds are our own ([`Viewer::our_unit`]).
    our_unit: Option<Entity>,
    // Whether a spell's kit lets its one-shot sound be our own unit's ([`kit_sound_can_be_own`]).
    can_be_own: impl Fn(u32, u32) -> bool,
    // Whether one of a kit's models plays its sound ([`kit_sound_by_model`]).
    by_model: impl Fn(u32) -> bool,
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
                if cinematic_mutes(config, by_model(kit_id), hold) {
                    continue;
                }
                let spell_loop = hold
                    .filter(|&hold| loops_while_held(hold, kit_looping(kits, kit_sound)))
                    .map(|hold| SpellLoop {
                        spell_id,
                        kit_id,
                        hold,
                    });
                if played_now.contains(&(entity, kit_sound, spell_loop)) {
                    continue;
                }
                played_now.push((entity, kit_sound, spell_loop));
                let pos = transforms.get(entity).map(|t| t.translation).ok();
                let looping = spell_loop.is_some();
                // A loop plays at the unit, our own too (`0x6f9bfb`).
                let own = our_unit == Some(entity) && !looping && can_be_own(spell_id, kit_id);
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
                        own,
                        spell_loop,
                        ..held_play(hold)
                    },
                ) {
                    warn!("spell kit sound {kit_sound}: {e:#}");
                }
            }
            SpellKitSound::PlayAt {
                pos,
                kit_sound,
                by_model,
                hold,
            } => {
                if cinematic_mutes(config, by_model, None) {
                    continue;
                }
                let extras = point_play(hold, kit_looping(kits, kit_sound));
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
    pub(super) out: SoundOutput,
}

#[cfg(test)]
impl LoopRig {
    pub(crate) fn new() -> Self {
        Self {
            device: kira::AudioManager::new(Default::default()).expect("mock device"),
            out: SoundOutput {
                mixer: None,
                channels: Vec::new(),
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
                let fade = ChannelFade::from_silence(1.0, 1.0);
                let mut c = super::kit::silent_loop(&mut self.device, kit_sound, entity, 0, fade);
                (c.effect, c.fade) = (None, held_play(Some(hold)).fade);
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

    /// A sounding channel holding `unit`'s `latch`.
    pub(super) fn hold(&mut self, unit: Entity, latch: super::kit::Latch) {
        let fade = super::kit::ChannelFade::from_silence(1.0, 1.0);
        let mut c = super::kit::silent_loop(&mut self.device, 1, unit, 0, fade);
        (c.effect, c.fade, c.latch) = (None, None, latch);
        self.out.channels.push(c);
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

    /// An impact at a point clears the loop bit (`0x7453f8`); a flight's targeting kit keeps it, as its
    /// effect's sound (`0x745454`).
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

    /// A DynamicObject's sound loops whatever its kit's flag, which Blizzard's and Rain of Fire's
    /// lack, fades over 2 s in and 3 s out and stays in place (`0x70505f`-`0x7050c3`). Any other
    /// effect's loops by the flag, whole and with its unit.
    #[test]
    fn an_areas_sound_loops_fades_and_stays_in_place() {
        const BLIZZARD: u32 = 7;
        const RAIN_OF_FIRE: u32 = 3181;
        let area = held_play(Some(LoopHold::Area));
        assert!(area.force_loop);
        assert_eq!(area.follow, Follow::Stay);
        assert_eq!(area.fade, Some(ChannelFade::from_silence(2.0, 3.0)));
        for hold in [
            None,
            Some(LoopHold::State),
            Some(LoopHold::Precast),
            Some(LoopHold::Targeting(0)),
        ] {
            let other = held_play(hold);
            assert!(!other.force_loop, "{hold:?}");
            assert_eq!(other.follow, Follow::default(), "{hold:?}");
            assert_eq!(other.fade, None, "{hold:?}");
        }
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).unwrap();
        let kits = SoundKits::new(benilla_formats::load_sound_kit_catalog(&mut chain).unwrap());
        for kit in [BLIZZARD, RAIN_OF_FIRE] {
            let flagged = kit_looping(&kits, kit);
            assert!(!flagged, "{kit}");
            assert!(loops_while_held(LoopHold::Area, flagged));
            assert!(!loops_while_held(LoopHold::State, flagged));
        }
        assert!(loops_while_held(LoopHold::State, kit_looping(&kits, HUM)));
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

    /// `CharacterSplashSoundMedium` and `CharacterSplashSoundSmall`, two one-shots.
    const SPLASH: u32 = 1096;
    const SMALL_SPLASH: u32 = 1090;
    /// Spells and their visuals: one with no flags, one with flag 0x10.
    const FREE: u32 = 1;
    const IN_PLACE: u32 = 2;
    /// Kits with an effect model and without.
    const MODEL: u32 = 5;
    const BARE: u32 = 6;

    /// What [`route_spell_kit_sounds`] asks for over the install's files, with [`FREE`], [`IN_PLACE`],
    /// [`MODEL`] and [`BARE`].
    fn kit_world(data: &std::path::Path) -> World {
        use benilla_formats::{SpellDisplay, SpellVisualCatalog, VisualKit, VisualStages};
        let mut world = World::new();
        let chain = benilla_formats::open_chain(data).expect("open chain");
        super::super::deviceless_rig(&mut world, chain);
        let visual = |flags| VisualStages {
            flags,
            ..Default::default()
        };
        let row = |id, effect| {
            let mut kit = VisualKit {
                id,
                ..Default::default()
            };
            kit.effect_slots[0] = effect;
            (id, kit)
        };
        world.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables_with_paths(
            [(FREE, visual(0)), (IN_PLACE, visual(0x10))].into(),
            [row(MODEL, Some(9)), row(BARE, None)].into(),
            [(9, "effect.m2".to_string())].into(),
        )));
        let display = |visual| SpellDisplay {
            visual,
            ..Default::default()
        };
        world.insert_resource(crate::ui_action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [FREE, IN_PLACE].map(|id| (id, display(id))).into(),
            ),
            ..crate::ui_action::Spells::empty_for_tests()
        });
        world.init_resource::<Messages<SpellKitSound>>();
        world.init_resource::<Messages<UnitEffectClear>>();
        world.init_resource::<Messages<KitEffectClear>>();
        world
    }

    /// A kit's sound on `entity`, as a cast plays it.
    fn kit_sound_on(entity: Entity, kit_sound: u32, spell_id: u32, kit_id: u32) -> SpellKitSound {
        SpellKitSound::Play {
            entity,
            kit_sound,
            spell_id,
            kit_id,
            hold: Some(LoopHold::Precast),
        }
    }

    /// A one-shot kit sound of the active mover is our own unit's when one of the kit's models plays it
    /// and the visual has no flag 0x10 (`0x6f9bad`-`0x6f9bc5`). A loop (`0x6f9bfb`), a kit with no
    /// model (`0x6f7e75`) and a kit at a point have a position.
    #[test]
    fn the_active_movers_kit_sound_has_no_position() {
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!();
        for (kind, case, own, _) in super::super::OWN_CASES {
            for (kit_sound, spell_id, kit_id, heard) in [
                (SPLASH, FREE, MODEL, own),
                (SPLASH, IN_PLACE, MODEL, false),
                (SPLASH, FREE, BARE, false),
                (HUM, FREE, MODEL, false),
                (SPLASH, 0, 0, false),
            ] {
                let mut world = kit_world(&data);
                let unit = world.spawn(Transform::default()).id();
                super::super::stand_off(&mut world, unit, case);
                // Kit 0 stands for a play at a point.
                world.write_message(if kit_id == 0 {
                    SpellKitSound::PlayAt {
                        pos: Vec3::ZERO,
                        kit_sound,
                        by_model: true,
                        hold: None,
                    }
                } else {
                    kit_sound_on(unit, kit_sound, spell_id, kit_id)
                });
                world.run_system_once(route_spell_kit_sounds).unwrap();
                let got = world.resource::<SoundKits>().opened(kit_sound);
                assert_eq!(
                    got, heard,
                    "{kind:?} {case:?}: {kit_sound} {spell_id} {kit_id}"
                );
            }
        }
    }

    /// While the cinematic flag is set, a kit's sound that an effect model plays never starts, on a
    /// unit or at a point (`0x6f9bee`); a kit with no model (`0x73b463`) and a DynamicObject
    /// (`0x70505f`) play theirs.
    #[test]
    fn a_cinematic_mutes_the_sounds_that_effect_models_play() {
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!();
        let on_unit = |unit, kit_id, hold| SpellKitSound::Play {
            entity: unit,
            kit_sound: SPLASH,
            spell_id: FREE,
            kit_id,
            hold,
        };
        let at_point = |by_model| SpellKitSound::PlayAt {
            pos: Vec3::ZERO,
            kit_sound: SPLASH,
            by_model,
            hold: None,
        };
        for cinematic in [false, true] {
            for (case, heard) in [!cinematic, true, true, !cinematic, true]
                .into_iter()
                .enumerate()
            {
                let mut world = kit_world(&data);
                let unit = world.spawn(Transform::default()).id();
                let sound = match case {
                    0 => on_unit(unit, MODEL, None),
                    1 => on_unit(unit, BARE, None),
                    2 => on_unit(unit, MODEL, Some(LoopHold::Area)),
                    3 => at_point(true),
                    _ => at_point(false),
                };
                world.resource_mut::<SoundConfig>().music_suppressed = cinematic;
                world.write_message(sound);
                world.run_system_once(route_spell_kit_sounds).unwrap();
                let got = world.resource::<SoundKits>().opened(SPLASH);
                assert_eq!(got, heard, "cinematic {cinematic}: {sound:?}");
            }
        }
    }

    /// Whose kit sounds have no position (`0x7450b0`): `moved` names the mover among our character
    /// and another unit, `field` the unit our `PLAYER_FARSIGHT` names, `engaged` far sight's bit. Both
    /// units play a kit; the answer is whether our character's was flat, then the other's.
    fn flat_kit_sounds(moved: Option<u64>, field: u64, engaged: bool) -> Option<(bool, bool)> {
        use crate::auto_combat::{CombatModeFlags, MODE_FAR_SIGHT};
        use crate::net::{GuidIndex, ObjectStore, SelfGuid};
        use benilla_protocol::field::{FIELD_OBJECT_TYPE, FIELD_PLAYER_FARSIGHT};
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!(None);
        let mut world = kit_world(&data);
        let store =
            |pairs: &[(u16, u32)]| ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs));
        let player = store(&[
            (FIELD_OBJECT_TYPE, 0x19),
            (FIELD_PLAYER_FARSIGHT, field as u32),
            (FIELD_PLAYER_FARSIGHT + 1, 0),
        ]);
        let me = world.spawn((Transform::default(), player)).id();
        let unit = store(&[(FIELD_OBJECT_TYPE, 0x9)]);
        let other = world.spawn((Transform::default(), unit)).id();
        super::super::stand_off(&mut world, me, [true, moved == Some(ME), true]);
        super::super::stand_off(&mut world, other, [false, moved == Some(OTHER), true]);
        world.insert_resource(SelfGuid(Some(ME)));
        world.insert_resource(GuidIndex([(ME, me), (OTHER, other)].into_iter().collect()));
        world.insert_resource(CombatModeFlags(u32::from(engaged) * MODE_FAR_SIGHT));
        world.write_message(kit_sound_on(me, SPLASH, FREE, MODEL));
        world.write_message(kit_sound_on(other, SMALL_SPLASH, FREE, MODEL));
        world.run_system_once(route_spell_kit_sounds).unwrap();
        let kits = world.resource::<SoundKits>();
        Some((kits.opened(SPLASH), kits.opened(SMALL_SPLASH)))
    }

    const ME: u64 = 0x10;
    const OTHER: u64 = 0x20;

    /// With no active mover, as under fear, a kit's sound on our character still has no position
    /// (`0x7450d8`), and another unit's has one.
    #[test]
    fn with_control_lost_our_characters_kit_sound_has_no_position() {
        for (moved, flat) in [
            (None, (true, false)),
            (Some(ME), (true, false)),
            (Some(OTHER), (false, true)),
        ] {
            let Some(got) = flat_kit_sounds(moved, 0, false) else {
                return;
            };
            assert_eq!(got, flat, "the mover {moved:?}");
        }
    }

    /// While our character looks through far sight at another unit, that unit's kit sound has no
    /// position and our character's has one, whether we still move ourselves, as in Mind Vision, or
    /// not. With the bit clear, or the unit not held, ours has none (`0x745106`, `0x745132`).
    #[test]
    fn in_far_sight_the_viewed_units_kit_sound_has_no_position() {
        const GONE: u64 = 0x30;
        for (moved, field, engaged, flat) in [
            (Some(ME), OTHER, true, (false, true)),
            (None, OTHER, true, (false, true)),
            (Some(OTHER), OTHER, true, (false, true)),
            (Some(ME), OTHER, false, (true, false)),
            (Some(ME), GONE, true, (true, false)),
        ] {
            let Some(got) = flat_kit_sounds(moved, field, engaged) else {
                return;
            };
            assert_eq!(got, flat, "{moved:?} {field:#x} {engaged}");
        }
    }
}
