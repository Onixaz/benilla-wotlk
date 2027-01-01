//! Spell-visual kit sounds: [`SpellKitSound`] (`SpellVisualKit` column 15) played at the casting
//! unit. A plain kit is a one-shot there; a looping one, or one whose advanced row is no one-shot, is
//! its spell effect's (`effect+0x34`) and stops with it (`0x6f87c0`): with the effect's model, its
//! `Decay` played out (`0x743250`), or, with no model, with the unit's effect list.

use bevy::prelude::*;

use crate::player::far_sight::Viewer;
use crate::units::creature_anim::spell_visual::{kit_sound_by_model, kit_sound_can_be_own};
use crate::units::creature_anim::{
    kit_makes_no_model, KitEffectClear, LoopHold, SpellKitSound, SpellVisuals, UnitEffectClear,
};
use crate::units::entities::dest_fx::{BurstVoice, GroundFx};
use crate::units::entities::spell_fx::FxAttached;
use benilla_assets::WorldAssets;
use benilla_session::net::ActiveMover;
use benilla_world::schedule::WorldStage;

use super::kit::{
    any_sound, end_effect_sounds, kit_lasts, kit_looping, let_go, play_kit_ext, stop_spell_loops,
    ChannelFade, EffectModel, Follow, KitRef, PlayExtras, Priority, SoundCategory, SoundKits,
    SpellLoop, AREA_FADE_IN_SECS, AREA_FADE_OUT_SECS,
};
use super::{advanced, AudioListener, SoundConfig, SoundOutput};

/// The fade a spell's clear stops a precast effect's sound with (`0x9e2ebc`).
const PRECAST_CLEAR_FADE_SECS: f32 = 0.3;

/// The models at a point that carry their kit's sound.
type PointVoices<'w, 's> = Query<'w, 's, (Entity, &'static BurstVoice, Option<&'static GroundFx>)>;

#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
fn route_spell_kit_sounds(
    mut events: MessageReader<SpellKitSound>,
    mut list_clears: MessageReader<UnitEffectClear>,
    mut kit_clears: MessageReader<KitEffectClear>,
    spells: Option<Res<crate::windows::action::Spells>>,
    visuals: Option<Res<SpellVisuals>>,
    transforms: Query<&Transform, Without<Camera3d>>,
    movers: Query<Entity, With<ActiveMover>>,
    viewer: Viewer,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
    effects: Query<&FxAttached>,
    points: PointVoices,
) {
    let gone = |unit: Entity, l: SpellLoop| match l.model {
        Some(EffectModel::Unit(id)) => !effects.get(unit).is_ok_and(|e| e.has(id)),
        Some(EffectModel::Point(model)) => !points.contains(model),
        None => false,
    };
    // Ahead of the plays, so a new sound is not beside that of the model it replaced (`0x6f8ac3`).
    end_effect_sounds(&mut out, |unit, l| {
        l.hold != LoopHold::Precast && gone(unit, l)
    });
    if !events.is_empty() {
        if let (Some(mut kits), Some(assets)) = (kits, assets) {
            route_kit_events(
                &mut events,
                visuals.as_deref(),
                &transforms,
                &effects,
                &points,
                viewer.our_unit(movers.iter().next()),
                movers.iter().next(),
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
    end_effect_sounds(&mut out, gone);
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
/// (`0x6f8843`). A DynamicObject's own sound is no effect's and ends with its disable (`0x704980`).
fn end_unit_loops(
    out: &mut SoundOutput,
    c: &UnitEffectClear,
    spells: Option<&crate::windows::action::Spells>,
) {
    stop_spell_loops(out, c.entity, |l| {
        l.hold != LoopHold::Area && c.mode.ends(spells, l.spell_id)
    });
}

/// Stop the sounds of the effects an end message names (`0x6f885d`), but of a model that `decays` still.
fn end_loops(
    out: &mut SoundOutput,
    end: SpellKitSound,
    decays: impl Fn(Entity, SpellLoop) -> bool,
) {
    match end {
        SpellKitSound::EndPrecast { entity, spell_id } => stop_spell_loops(out, entity, |l| {
            l.hold == LoopHold::Precast && l.spell_id == spell_id
        }),
        SpellKitSound::EndSpell { entity, spell_id } => {
            // `0x743b7a` spares a kit played once, `0x743276` a model with a `Decay`.
            let ends = |l: SpellLoop| {
                l.spell_id == spell_id && l.hold != LoopHold::OneShot && !decays(entity, l)
            };
            // `0x7432c9`: a precast's sound stops whether or not it loops.
            let precast = |l: SpellLoop| l.hold == LoopHold::Precast && ends(l);
            let_go(out, Some(PRECAST_CLEAR_FADE_SECS), |t| {
                t.source == Some(entity) && t.spell_loop.is_some_and(precast)
            });
            stop_spell_loops(out, entity, ends);
        }
        SpellKitSound::EndKit { entity, kit_id } => {
            stop_spell_loops(out, entity, |l| l.kit_id == kit_id);
        }
        SpellKitSound::Play { .. } | SpellKitSound::PlayAt { .. } => {}
    }
}

/// Whether an effect's `sound` loops whatever its row: the kit loops and visual kit `kit_id` makes no model (`0x6f7ec4`, `0x6f7f47`).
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

/// How a kit's sound at a point plays: a held one that `lasts` as its effect's own, `model`'s if it makes one, any other once.
fn point_play(
    hold: Option<(Entity, u32, u32, LoopHold)>,
    model: Option<Entity>,
    lasts: bool,
) -> PlayExtras {
    let owner = hold.filter(|_| lasts);
    PlayExtras {
        source: owner.map(|(entity, ..)| entity),
        spell_loop: owner.map(|(_, spell_id, kit_id, hold)| SpellLoop {
            spell_id,
            kit_id,
            hold,
            model: model.map(EffectModel::Point),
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
    visuals: Option<&SpellVisuals>,
    transforms: &Query<&Transform, Without<Camera3d>>,
    effects: &Query<&FxAttached>,
    points: &PointVoices,
    // The unit whose kit sounds are our own ([`Viewer::our_unit`]).
    our_unit: Option<Entity>,
    mover: Option<Entity>,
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
                let area = hold == Some(LoopHold::Area);
                let force_loop =
                    area || hold.is_some() && forced_loop(kits, visuals, kit_sound, kit_id, false);
                // A play that drops the loop flag (`0x7453f2`) keeps its row's usage (`0x4c6e4e`).
                let lasts = match hold {
                    Some(LoopHold::Area) => true,
                    Some(_) => kit_lasts(kits, kit_sound),
                    None => kits.usage(kit_sound) != advanced::USAGE_ONCE,
                };
                // A clear stops a precast's one-shot too (`0x7432c9`), no other's (`0x6f8868`).
                let owned = lasts || hold == Some(LoopHold::Precast);
                let spell_loop = owned.then(|| {
                    let on = effects.get(entity).ok();
                    let model = on.and_then(|e| e.voice_of(spell_id, kit_id, hold.is_some()));
                    SpellLoop {
                        spell_id,
                        kit_id,
                        hold: hold.unwrap_or(LoopHold::OneShot),
                        model: model.map(EffectModel::Unit),
                    }
                });
                if played_now.contains(&(entity, kit_sound, spell_loop)) {
                    continue;
                }
                played_now.push((entity, kit_sound, spell_loop));
                if let Some(model) = spell_loop.and_then(|l| l.model) {
                    // A model has one sound: the last play's effect ended (`0x6f87c0`).
                    stop_spell_loops(out, entity, |l| l.model == Some(model));
                }
                let pos = transforms.get(entity).map(|t| t.translation).ok();
                // A looping effect's sound plays at the unit, our own too (`0x6f9bfb`).
                let loops =
                    hold.is_some_and(|hold| loops_while_held(hold, kit_looping(kits, kit_sound)));
                let own = our_unit == Some(entity) && !loops && can_be_own(spell_id, kit_id);
                let moved = mover == Some(entity);
                let priority = Priority::of_own(match hold {
                    Some(LoopHold::Area) => false, // `0x70508a`-`0x7050c3` set none
                    // Whatever places a model's: a loop's and a placed one's too (`0x6f9be4`).
                    _ if by_model(kit_id) => moved || our_unit == Some(entity),
                    _ => moved && !loops, // `0x6f7ebe`, `0x6f7f3a`
                });
                // The line a headless probe greps to prove a spell's sound fired.
                debug!("spell kit sound {kit_sound} on {entity:?} (lasts {lasts})");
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
                        source: spell_loop.map(|_| entity),
                        once: !lasts,
                        force_loop,
                        own,
                        priority,
                        spell_loop,
                        waits: true,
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
                caster,
                hold,
            } => {
                if cinematic_mutes(config, by_model, None) {
                    continue;
                }
                // The model that carries the kit's sound, with none yet.
                let sounds = |v: &BurstVoice| v.kit_sound == kit_sound && v.at == pos;
                let taken = |e| {
                    let of = |l: SpellLoop| l.model == Some(EffectModel::Point(e));
                    any_sound(out, |t| t.spell_loop.is_some_and(of))
                };
                let voices = points.iter().filter(|(_, v, _)| sounds(v));
                let model = voices.map(|(e, ..)| e).find(|&e| !taken(e));
                let advanced = kits.usage(kit_sound) != advanced::USAGE_ONCE;
                let mut extras = match hold {
                    Some((.., LoopHold::Targeting(_))) => {
                        point_play(hold, model, kit_lasts(kits, kit_sound))
                    }
                    // An impact or area play drops the loop flag (`0x7453f8`), not the row's usage.
                    Some(_) => point_play(hold, None, advanced),
                    None => {
                        let once = model.map(|m| (m, 0, 0, LoopHold::OneShot));
                        if advanced && once.is_none() {
                            continue; // Nothing would end it: its model is gone already.
                        }
                        point_play(once, model, advanced)
                    }
                };
                extras.waits = true;
                if let Some((_, _, kit_id, LoopHold::Targeting(_))) = hold {
                    extras.force_loop = forced_loop(kits, visuals, kit_sound, kit_id, true);
                }
                let moved = mover.is_some() && caster == mover;
                let loops = matches!(hold, Some((.., LoopHold::Targeting(_))))
                    && kit_looping(kits, kit_sound);
                // As for a kit at a unit (`0x6f9bce`, `0x6f7f3a`).
                extras.priority = Priority::of_own(moved && (by_model || !loops));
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
                end_loops(out, *ev, |unit, l| match l.model {
                    Some(EffectModel::Unit(id)) => effects.get(unit).is_ok_and(|e| e.decays(id)),
                    Some(EffectModel::Point(model)) => {
                        let point = points.get(model).ok().and_then(|(_, _, fx)| fx);
                        point.is_some_and(GroundFx::decaying)
                    }
                    None => false,
                });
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
            .in_set(WorldStage::Present)
            // A unit's going ends its effects' sounds their own way, not by the reaper's cut.
            .before(super::greeting::stop_on_despawn),
    );
}

/// Run the router once, as its frame does.
#[cfg(test)]
pub(super) fn route_for_tests(world: &mut World) {
    let ran = world.run_system_cached(route_spell_kit_sounds);
    ran.expect("the router");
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
                let fade = ChannelFade::from_silence(1.0, 1.0);
                let mut c = super::kit::silent_loop(&mut self.device, kit_sound, entity, 0, fade);
                (c.effect, c.fade) = (None, held_play(Some(hold)).fade);
                c.spell_loop = Some(SpellLoop {
                    spell_id,
                    kit_id,
                    hold,
                    model: None,
                });
                self.out.channels.push(c);
            }
            end_loops(&mut self.out, msg, |_, _| false);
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
    use crate::sound::kit::loops;
    use crate::units::creature_anim::EffectListClear;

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

    /// An impact at a point clears the loop bit (`0x7453f8`); a flight's targeting kit keeps it (`0x745454`).
    #[test]
    fn point_impact_plays_a_looping_row_once() {
        let impact = point_play(None, None, true);
        assert!(!loops(impact.force_loop, impact.once, 0x200));
        assert!(impact.source.is_none() && impact.spell_loop.is_none());
        let held = Some((id(1), 133, 5, LoopHold::Targeting(42)));
        let looping = point_play(held, None, true);
        assert!(loops(looping.force_loop, looping.once, 0x200));
        assert_eq!(looping.follow, Follow::Stay);
        assert_eq!(looping.source, Some(id(1)));
        assert_eq!(
            looping.spell_loop,
            Some(SpellLoop {
                spell_id: 133,
                kit_id: 5,
                hold: LoopHold::Targeting(42),
                model: None,
            })
        );
        let plain = point_play(held, None, false);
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
        rig.take([precast(9), precast(2)]);
        assert_eq!(rig.live().len(), 4);
        rig.take([SpellKitSound::EndSpell {
            entity: unit,
            spell_id: 2,
        }]);
        assert_eq!(
            rig.live(),
            [(unit, HUM, 1), (unit, HUM, 3), (other, HUM, 2)]
        );
        // A replacing cast ends the last one's precast, and nothing else.
        rig.take([precast(1)]);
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

    /// A state kit's advanced loop sounds at the unit, and the effect's end stops it and takes it off the list (`0x6f885d`, `0x4c6402`).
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
        router_rig(1, usage, flags)
    }

    /// The router over kit `HUM` on the advanced row `advanced_id`, 0 for a plain kit.
    fn router_rig(advanced_id: u32, usage: i32, flags: u32) -> crate::sound::test_rig::Rig {
        use crate::sound::test_rig::{kit, Rig};
        let hum = benilla_formats::SoundKit {
            advanced_id,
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

    /// An effect's sound asked for under the loading screen starts at the drop: a loop once if its effect lives, a one-shot through.
    #[test]
    fn an_effects_sound_asked_for_under_the_loading_screen_starts_as_it_drops() {
        use benilla_formats::sound_kit_flags::LOOPING;
        for (advanced, usage, flags) in [
            (0, advanced::USAGE_LOOP, LOOPING),
            (1, advanced::USAGE_LOOP, 0),
            (0, advanced::USAGE_ONCE, 0),
            (1, advanced::USAGE_ONCE, 0),
        ] {
            let what = format!("advanced {advanced}, usage {usage}");
            let looped = usage == advanced::USAGE_LOOP;
            let rig_at = |at: Vec3| {
                let mut rig = router_rig(advanced, usage, flags);
                // The listener is far off until the screen drops.
                rig.listen_at(Vec3::new(900.0, 0.0, 0.0));
                rig.world.resource_mut::<SoundConfig>().world_hold = true;
                let unit = rig.world.spawn(Transform::from_translation(at)).id();
                (rig, unit)
            };
            let drop_screen = |rig: &mut crate::sound::test_rig::Rig| {
                rig.listen_at(Vec3::ZERO);
                rig.world.resource_mut::<SoundConfig>().world_hold = false;
            };
            let heard = |rig: &mut crate::sound::test_rig::Rig| {
                let sounding = |c: &&super::super::kit::ActiveChannel| c.mixed().2 > 0.0;
                rig.out().channels.iter().filter(sounding).count()
            };
            let play = |unit| SpellKitSound::Play {
                entity: unit,
                kit_sound: HUM,
                spell_id: 1,
                kit_id: 5,
                hold: looped.then_some(LoopHold::State),
            };
            let end = |unit| SpellKitSound::EndSpell {
                entity: unit,
                spell_id: 1,
            };
            let near = Vec3::new(5.0, 0.0, 0.0);

            let (mut rig, unit) = rig_at(near);
            route(&mut rig, [play(unit)], 3.0);
            assert_eq!(heard(&mut rig), 0, "{what}: under the screen");
            drop_screen(&mut rig);
            route(&mut rig, [], 0.5);
            assert_eq!(heard(&mut rig), 1, "{what}: it dropped");
            route(&mut rig, [], 3.0);
            assert_eq!(heard(&mut rig), usize::from(looped), "{what}: 3 s on");
            if !looped {
                continue;
            }
            route(&mut rig, [end(unit)], 3.0);
            assert_eq!(rig.out().channels.len(), 0, "{what}: its effect ended");

            let (mut rig, unit) = rig_at(near);
            route(&mut rig, [play(unit)], 0.5);
            route(&mut rig, [end(unit)], 0.5);
            assert_eq!(rig.out().channels.len(), 0, "{what}: ended under it");
            drop_screen(&mut rig);
            assert_eq!(route(&mut rig, [], 1.0), (0, 0), "{what}: ended under it");

            let (mut rig, unit) = rig_at(near);
            route(&mut rig, [play(unit)], 0.5);
            route(&mut rig, [end(unit), play(unit)], 0.5);
            drop_screen(&mut rig);
            route(&mut rig, [], 1.0);
            assert_eq!(rig.out().channels.len(), 1, "{what}: made again under it");
            route(&mut rig, [end(unit), play(unit)], 1.0);
            assert_eq!(rig.out().channels.len(), 1, "{what}: made again after it");
        }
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

    /// A model-less effect loops its looping kit whatever the row (`0x6f7ec4`, `0x6f7f47`); one with a model keeps the row's usage.
    #[test]
    fn a_model_less_effect_loops_its_looping_kit() {
        let at = Vec3::new(5.0, 0.0, 0.0);
        let targeting = |unit| SpellKitSound::PlayAt {
            pos: at,
            kit_sound: HUM,
            by_model: false,
            caster: Some(unit),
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

    /// Which of the mover's kit sounds rank as our own: a model's always (`0x6f9bce`), with no model
    /// not one the effect loops (`0x6f7ebe`), and no DynamicObject's (`0x7050c3`).
    #[test]
    fn the_movers_kit_sounds_rank_as_our_own() {
        let at_unit = |unit, hold| SpellKitSound::Play {
            entity: unit,
            kit_sound: HUM,
            spell_id: 1,
            kit_id: 5,
            hold,
        };
        let at_point = |unit, by_model, hold: Option<LoopHold>| SpellKitSound::PlayAt {
            pos: Vec3::ZERO,
            kit_sound: HUM,
            by_model,
            caster: Some(unit),
            hold: hold.map(|hold| (unit, 1, 5, hold)),
        };
        let targeting = Some(LoopHold::Targeting(0));
        for (model, case, own) in [
            (true, 0, true),
            (true, 1, true),
            (true, 2, false),
            (true, 3, true),
            (true, 4, true),
            (false, 0, true),
            (false, 1, false),
            (false, 2, false),
            (false, 4, false),
        ] {
            for moved in [true, false] {
                let looping = benilla_formats::sound_kit_flags::LOOPING;
                let mut rig = router_rig(0, advanced::USAGE_ONCE, looping);
                rig.world.insert_resource(visuals(model.then_some(10)));
                let unit = rig.world.spawn(Transform::default()).id();
                if moved {
                    rig.world.entity_mut(unit).insert(ActiveMover);
                }
                let msg = match case {
                    0 => at_unit(unit, None),
                    1 => at_unit(unit, Some(LoopHold::State)),
                    2 => at_unit(unit, Some(LoopHold::Area)),
                    3 => at_point(unit, model, None),
                    _ => at_point(unit, model, targeting),
                };
                rig.world.write_message(msg);
                let ran = rig.world.run_system_cached(route_spell_kit_sounds);
                ran.expect("the router");
                let got: Vec<_> = rig
                    .out()
                    .channels
                    .iter()
                    .map(|c| c.tag().priority)
                    .collect();
                let want = Priority::of_own(own && moved);
                assert_eq!(got, [want], "{msg:?}, model {model}, moved {moved}");
            }
        }
    }

    /// A model-less area kit's advanced sound is its unit's (`0x6f7e60`): the unit's list clear ends it (`0x743b7a`), no spell's does.
    #[test]
    fn a_model_less_area_kits_sound_is_on_its_units_list() {
        for (usage, ringing) in [(advanced::USAGE_LOOP, 0), (advanced::USAGE_REPEAT, 1)] {
            let mut rig = advanced_rig(usage);
            let unit = rig.world.spawn(Transform::from_xyz(20.0, 0.0, 0.0)).id();
            let pos = Vec3::new(5.0, 0.0, 0.0);
            let ring = SpellKitSound::PlayAt {
                pos,
                kit_sound: HUM,
                by_model: false,
                caster: Some(unit),
                hold: Some((unit, 1, 5, LoopHold::OneShot)),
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
            by_model: true,
            caster: None,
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

    /// The unit's model of spell 1's kit 5 as a looping kit's, numbered `id`.
    fn held(id: u64) -> FxAttached {
        FxAttached::played_once_for_tests(1, 5, &[(70, 0x15)]).held_for_tests(id)
    }

    fn end_spell(entity: Entity) -> SpellKitSound {
        SpellKitSound::EndSpell {
            entity,
            spell_id: 1,
        }
    }

    /// A spell's clear leaves the sound on while the model's `Decay` plays (`0x743276`); the kit's and the list's clears do not wait.
    #[test]
    fn a_clear_leaves_a_sound_to_its_models_decay() {
        let place = Transform::from_xyz(5.0, 0.0, 0.0);
        for hold in [LoopHold::State, LoopHold::Precast, LoopHold::Targeting(3)] {
            let decaying = || {
                let mut rig = advanced_rig(advanced::USAGE_LOOP);
                let unit = rig.world.spawn((place, held(1))).id();
                assert_eq!(route(&mut rig, [play(unit, 1, hold)], 3.0), (1, 1));
                let decays = held(1).decaying_for_tests();
                rig.world.entity_mut(unit).insert(decays);
                assert_eq!(route(&mut rig, [end_spell(unit)], 2.0), (1, 1), "{hold:?}");
                (rig, unit)
            };
            let (mut rig, unit) = decaying();
            rig.world.entity_mut(unit).remove::<FxAttached>();
            assert_eq!(route(&mut rig, [], 0.0), (0, 0), "{hold:?}");
            let (mut rig, unit) = decaying();
            let kit = SpellKitSound::EndKit {
                entity: unit,
                kit_id: 5,
            };
            assert_eq!(route(&mut rig, [kit], 0.0), (0, 0), "{hold:?}");
            let (mut rig, unit) = decaying();
            let mode = EffectListClear::Death;
            rig.world
                .write_message(UnitEffectClear { entity: unit, mode });
            assert_eq!(route(&mut rig, [], 0.0), (0, 0), "{hold:?}");
        }
    }

    /// With no `Decay` a clear stops a precast's sound over 0.3 s (`0x7432c9`); a cast's end stops its loop alone.
    #[test]
    fn a_clear_fades_a_precasts_sound_that_has_no_decay() {
        let looping = benilla_formats::sound_kit_flags::LOOPING;
        for (flags, model) in [(looping, true), (looping, false), (0, true), (0, false)] {
            let precast = || {
                let sound = benilla_formats::SoundKit {
                    flags,
                    ..crate::sound::test_rig::kit(HUM, 50.0)
                };
                let mut rig = crate::sound::test_rig::Rig::with([sound], []);
                rig.world.init_resource::<Messages<SpellKitSound>>();
                rig.world.init_resource::<Messages<UnitEffectClear>>();
                rig.world.init_resource::<Messages<KitEffectClear>>();
                let unit = rig.world.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
                if model {
                    rig.world.entity_mut(unit).insert(held(1));
                }
                let play = play(unit, 1, LoopHold::Precast);
                assert_eq!(route(&mut rig, [play], 0.1), (0, 1));
                rig.world.entity_mut(unit).remove::<FxAttached>();
                (rig, unit)
            };
            let case = format!("flags {flags:#x}, a model {model}");
            let (mut rig, unit) = precast();
            assert_eq!(route(&mut rig, [end_spell(unit)], 0.0), (0, 1), "{case}");
            rig.frame(0.15);
            let level = rig.out().channels[0].fade.expect("it fades").level();
            assert!((level - 0.5).abs() < 1e-3, "{case}: {level}");
            assert_eq!(route(&mut rig, [], 0.2), (0, 0), "{case}");
            let (mut rig, unit) = precast();
            let end = SpellKitSound::EndPrecast {
                entity: unit,
                spell_id: 1,
            };
            let left = usize::from(flags == 0);
            assert_eq!(route(&mut rig, [end], 0.4), (0, left), "{case}");
        }
    }

    /// A DynamicObject's kit loops in place whatever its row's usage (`0x7050b9`), and fades over 3 s once it is gone (`0x704980`).
    #[test]
    fn an_areas_advanced_sound_loops_in_place_until_its_object_is_gone() {
        use super::super::greeting::stop_on_despawn;
        for usage in [
            advanced::USAGE_LOOP,
            advanced::USAGE_REPEAT,
            advanced::USAGE_ONCE,
        ] {
            let mut rig = advanced_rig(usage);
            let place = Transform::from_xyz(5.0, 0.0, 0.0);
            let net = benilla_session::net::NetEntity {
                kind: benilla_protocol::EntityKind::DynamicObject,
                display_id: None,
                scale: 1.0,
            };
            let object = rig
                .world
                .spawn((place, net, benilla_session::net::Guid(9)))
                .id();
            let gone = |rig: &mut crate::sound::test_rig::Rig| {
                let ran = rig.world.run_system_cached(stop_on_despawn);
                ran.expect("the object's end");
            };
            gone(&mut rig);
            let area = play(object, 1, LoopHold::Area);
            assert_eq!(route(&mut rig, [area], 4.0), (1, 1), "{usage}: it loops");
            rig.world
                .get_mut::<Transform>(object)
                .unwrap()
                .translation
                .x = 9.0;
            assert_eq!(route(&mut rig, [], 1.0), (1, 1));
            let at = rig.out().channels[0].pos();
            assert_eq!(at, Some(place.translation), "{usage}: it stays");
            rig.world.despawn(object);
            gone(&mut rig);
            assert_eq!(route(&mut rig, [], 1.5), (0, 1), "{usage}: off the list");
            let level = rig.out().channels[0].fade.expect("it fades").level();
            assert!((level - 0.5).abs() < 0.05, "{usage}: {level}");
            assert_eq!(route(&mut rig, [], 1.7), (0, 0), "{usage}: silent");
        }
    }

    /// Our own unit's one-shot on an advanced row has no place (`0x6f9bc5`), and its 0.65 does not reach the list (`0x4cb580`).
    #[test]
    fn our_own_advanced_kit_sound_has_no_position() {
        let mut rig = advanced_rig(advanced::USAGE_ONCE);
        rig.world
            .insert_resource(crate::windows::action::Spells::empty_for_tests());
        rig.world.insert_resource(visuals(Some(10)));
        let unit = rig.world.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
        let once = SpellKitSound::Play {
            entity: unit,
            kit_sound: HUM,
            spell_id: 1,
            kit_id: 5,
            hold: None,
        };
        let heard = |rig: &mut crate::sound::test_rig::Rig| {
            assert_eq!(route(rig, [once], 0.2), (1, 1));
            let sound = &rig.out().channels[0];
            let heard = (sound.pos(), sound.shot_volume());
            assert_eq!(route(rig, [], 2.0), (0, 0));
            heard
        };
        let placed = (Some(Vec3::new(5.0, 0.0, 0.0)), 1.0);
        assert_eq!(heard(&mut rig), placed, "another unit's");
        rig.world.entity_mut(unit).insert(ActiveMover);
        rig.world
            .resource_mut::<SoundConfig>()
            .listener_at_character = true;
        assert_eq!(heard(&mut rig), (None, 1.0));
    }

    /// A cinematic keeps the advanced sound of a kit's model off the list (`0x6f9bee`), and lets one with no model on it.
    #[test]
    fn a_cinematic_lists_no_models_advanced_sound() {
        for (visuals, listed) in [(visuals(Some(10)), 0), (visuals(None), 1)] {
            let mut rig = advanced_rig(advanced::USAGE_LOOP);
            rig.world
                .insert_resource(crate::windows::action::Spells::empty_for_tests());
            rig.world.insert_resource(visuals);
            rig.world.resource_mut::<SoundConfig>().music_suppressed = true;
            let unit = rig.world.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
            let state = play(unit, 1, LoopHold::State);
            assert_eq!(route(&mut rig, [state], 1.0).0, listed);
        }
    }

    /// A play that replaces the model ends the last play's sound and opens its own beside no copy (`0x6f8ac3`).
    #[test]
    fn a_replaced_models_sound_ends() {
        let mut rig = advanced_rig(advanced::USAGE_LOOP);
        let place = Transform::from_xyz(5.0, 0.0, 0.0);
        let unit = rig.world.spawn((place, held(1))).id();
        let state = play(unit, 1, LoopHold::State);
        assert_eq!(route(&mut rig, [state], 3.0), (1, 1));
        rig.world.entity_mut(unit).insert(held(2));
        assert_eq!(route(&mut rig, [state], 3.0), (1, 1));
        let model = |rig: &mut crate::sound::test_rig::Rig| {
            let sound = &rig.out().advanced.sounds()[0];
            sound.tag.spell_loop.and_then(|l| l.model)
        };
        assert_eq!(model(&mut rig), Some(EffectModel::Unit(2)));
    }

    const SLOT: &str = "slot.m2";

    /// A router's rig whose units' models the resolver makes, over plain or advanced looping `HUM`.
    fn resolved_rig(advanced_id: u32) -> crate::sound::test_rig::Rig {
        let sound = benilla_formats::SoundKit {
            advanced_id,
            flags: benilla_formats::sound_kit_flags::LOOPING,
            ..crate::sound::test_rig::kit(HUM, 50.0)
        };
        let row = benilla_formats::SoundAdvancedRow {
            id: 1,
            duck: [1.0; 3],
            ..Default::default()
        };
        let mut rig = crate::sound::test_rig::Rig::with([sound], [row]);
        rig.world.init_resource::<Messages<SpellKitSound>>();
        rig.world.init_resource::<Messages<UnitEffectClear>>();
        rig.world.init_resource::<Messages<KitEffectClear>>();
        crate::units::entities::spell_fx::resolver_for_tests(&mut rig.world, SLOT);
        rig
    }

    /// Arm the state kit `kit_id` of `spell_id` on `unit`, model and sound.
    fn arm(rig: &mut crate::sound::test_rig::Rig, unit: Entity, spell_id: u32, kit_id: u32) {
        use crate::units::creature_anim::spell_visual::{FxClass, FxSlot, FxStage, SpellKitFx};
        rig.world.write_message(SpellKitFx::Begin {
            entity: unit,
            spell_id,
            persistent: true,
            class: FxClass::AuraState,
            stage: FxStage::State,
            effects: vec![FxSlot {
                tag: 0x15,
                effect: 70,
                path: SLOT.into(),
                scale: 1.0,
                attach: None,
                own_alpha: false,
                kit_id,
                kit_anim: None,
            }],
        });
        rig.world.write_message(SpellKitSound::Play {
            entity: unit,
            kit_sound: HUM,
            spell_id,
            kit_id,
            hold: Some(LoopHold::State),
        });
    }

    /// Clear `spell_id` on `unit` as an aura's removal does (`0x743b40`).
    fn clear(rig: &mut crate::sound::test_rig::Rig, unit: Entity, spell_id: u32) {
        use crate::units::creature_anim::{FxClass, SpellKitFx};
        rig.world.write_message(SpellKitFx::Reap {
            entity: unit,
            spell_id,
            class: FxClass::AuraState,
        });
        rig.world.write_message(SpellKitSound::EndSpell {
            entity: unit,
            spell_id,
        });
    }

    /// Resolve the models, route the sounds and run `secs`: the unit's models and the channels.
    fn step(rig: &mut crate::sound::test_rig::Rig, unit: Entity, secs: f32) -> (usize, usize) {
        let models = crate::units::entities::spell_fx::resolve_for_tests(&mut rig.world, unit);
        (models, route(rig, [], secs).1)
    }

    /// An aura back within its last model's `Decay` ends that sound and hums on (`0x6f8ac3`).
    #[test]
    fn an_aura_back_within_its_decay_hums_on() {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Clear {
            Never,
            SameFrame,
            Before,
        }
        for advanced_id in [0, 1] {
            for way in [Clear::Never, Clear::SameFrame, Clear::Before] {
                let case = format!("advanced {advanced_id}, {way:?}");
                let mut rig = resolved_rig(advanced_id);
                let unit = rig.world.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
                arm(&mut rig, unit, 1, 5);
                assert_eq!(step(&mut rig, unit, 3.5), (1, 1), "{case}");
                if way != Clear::Never {
                    clear(&mut rig, unit, 1);
                }
                if way == Clear::Before {
                    assert_eq!(step(&mut rig, unit, 0.5), (1, 1), "{case}: its Decay");
                }
                arm(&mut rig, unit, 1, 5);
                assert_eq!(step(&mut rig, unit, 4.0), (1, 1), "{case}");
                let channel = &rig.out().channels[0];
                let carrier = channel.spell_loop.and_then(|l| l.model);
                let Some(EffectModel::Unit(model)) = carrier else {
                    panic!("{case}: no model carries it");
                };
                let effects = rig.world.get::<FxAttached>(unit).unwrap();
                assert!(effects.has(model) && !effects.decays(model), "{case}");
                assert_eq!(rig.out().advanced.sounds().len() as u32, advanced_id);
            }
        }
    }

    /// Two spells with one model at one attachment keep a model and a sound each (`0x6f8ab9`).
    #[test]
    fn two_spells_with_one_model_sound_apart() {
        for kit_id in [5, 6] {
            let mut rig = resolved_rig(0);
            let unit = rig.world.spawn(Transform::from_xyz(5.0, 0.0, 0.0)).id();
            arm(&mut rig, unit, 1, 5);
            assert_eq!(step(&mut rig, unit, 1.0), (1, 1));
            arm(&mut rig, unit, 2, kit_id);
            assert_eq!(step(&mut rig, unit, 1.0), (2, 2), "kit {kit_id}");
            // A third spell's clear leaves both.
            clear(&mut rig, unit, 9);
            assert_eq!(step(&mut rig, unit, 1.0), (2, 2), "kit {kit_id}");
        }
    }

    /// A targeting kit at a point sounds until its model's `Decay` ends, not its spell's clear (`0x743230`).
    #[test]
    fn a_point_targeting_kits_sound_lives_with_its_model() {
        let at = Vec3::new(5.0, 0.0, 0.0);
        for decays in [true, false] {
            let mut rig = advanced_rig(advanced::USAGE_LOOP);
            let unit = rig.world.spawn(Transform::default()).id();
            let model = rig.world.spawn(BurstVoice { kit_sound: HUM, at }).id();
            let ring = SpellKitSound::PlayAt {
                pos: at,
                kit_sound: HUM,
                by_model: true,
                caster: Some(unit),
                hold: Some((unit, 1, 5, LoopHold::Targeting(0))),
            };
            assert_eq!(route(&mut rig, [ring], 3.0), (1, 1));
            if decays {
                let decaying = GroundFx::decaying_for_tests();
                rig.world.entity_mut(model).insert(decaying);
                assert_eq!(route(&mut rig, [end_spell(unit)], 1.0), (1, 1));
            }
            rig.world.despawn(model);
            assert_eq!(route(&mut rig, [], 0.0), (0, 0), "{decays}");
        }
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
        world.insert_resource(crate::windows::action::Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(
                [FREE, IN_PLACE].map(|id| (id, display(id))).into(),
            ),
            ..crate::windows::action::Spells::empty_for_tests()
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
                        caster: None,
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
            caster: None,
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
        use crate::spell::auto_combat::{CombatModeFlags, MODE_FAR_SIGHT};
        use benilla_protocol::field::{FIELD_OBJECT_TYPE, FIELD_PLAYER_FARSIGHT};
        use benilla_session::net::{GuidIndex, ObjectStore, SelfGuid};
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
