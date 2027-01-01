//! Cast edges through the cast router into the driver, and the ways up, on what the body plays.

use std::collections::HashMap;

use benilla_formats::{
    SpellCastTime, SpellCastTimeCatalog, SpellCatalog, SpellDisplay, SpellVisualCatalog, VisualKit,
    VisualStages,
};

use super::*;
use crate::units::creature_anim::spell_visual::{self, SpellVisuals};
use crate::units::creature_anim::{AnimKitEffect, AnimKitEffectAdd, CastEvent, CastEventKind};
use crate::windows::action::Spells;

/// A timed cast of a held anim and a cast anim, and the same as an instant.
const TIMED: u32 = 101;
const INSTANT: u32 = 102;
/// A timed cast and an instant whose precast kits name a start anim too.
const TIMED_START: u32 = 103;
const INSTANT_START: u32 = 104;
/// A timed cast whose precast kit names a wound, and its instant.
const TIMED_WOUND: u32 = 105;
const INSTANT_WOUND: u32 = 106;
/// An instant with no precast kit.
const BARE: u32 = 107;
/// A channel with no cast kit.
const CHANNEL: u32 = 108;
/// A timed cast whose precast kit names a start anim of 0.
const ZERO_START: u32 = 109;

const TIMED_INDEX: u32 = 5;
const INSTANT_INDEX: u32 = 1;

/// An anim whose row alone says it is a wound's.
const WOUND_BY_BEHAVIOR: u16 = 300;

/// The start: a cast is set on the unit and its visuals play.
const START: CastEventKind = CastEventKind::Start { visuals: true };
/// The go that ends the unit's cast.
const GO: CastEventKind = CastEventKind::Go { ends_cast: true };

/// The rig with the cast router ahead of the driver, over the spells above.
fn caster(more: &[(u16, f32, bool)]) -> Rig {
    let mut rig = Rig::with_clips(more);
    let app = &mut rig.app;
    app.add_message::<CastEvent>()
        .add_message::<crate::units::creature_anim::SpellGoTargets>()
        .add_message::<AnimKitEffectAdd>()
        .add_message::<spell_visual::KitPush>()
        .add_message::<spell_visual::SpellKitSound>()
        .add_message::<spell_visual::SpellKitShake>()
        .add_message::<spell_visual::SpellKitFx>()
        .add_message::<spell_visual::StateDoneKit>()
        .add_message::<spell_visual::MissileSpawn>()
        .add_message::<spell_visual::MissileRelease>()
        .add_message::<spell_visual::DelayedAreaKit>()
        .add_message::<spell_visual::ChainProcPlay>()
        .add_message::<spell_visual::ChannelSpellLeft>()
        .add_message::<spell_visual::SpellEffectClear>()
        .add_message::<spell_visual::KitEffectClear>()
        .add_message::<spell_visual::UnitEffectClear>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>()
        .add_message::<crate::units::entities::dest_fx::GroundBurst>()
        .add_message::<crate::units::entities::DisplaySwapped>();
    let kit = |id: u32, start_anim: Option<u16>, anim_id: Option<u16>| {
        let rearms_base = start_anim != Some(0) || anim_id != Some(0);
        let kit = VisualKit {
            id,
            start_anim,
            anim_id,
            rearms_base,
            ..Default::default()
        };
        (id, kit)
    };
    let stages = |precast, cast, channel| VisualStages {
        precast,
        cast,
        channel,
        ..Default::default()
    };
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([
            (1, stages(10, 11, 0)),
            (2, stages(20, 11, 0)),
            (3, stages(30, 11, 0)),
            (4, stages(0, 11, 0)),
            (5, stages(0, 0, 10)),
            (6, stages(40, 11, 0)),
        ]),
        HashMap::from([
            kit(10, None, Some(HOLD)),
            kit(11, None, Some(CAST)),
            kit(20, Some(CHEER), Some(HOLD)),
            kit(30, None, Some(8)),
            kit(40, Some(0), Some(HOLD)),
            kit(50, None, Some(WAVE)),
            kit(51, None, Some(9)),
            kit(52, None, Some(10)),
            kit(53, None, Some(WOUND_BY_BEHAVIOR)),
            kit(54, None, None),
        ]),
    )));
    let spell = |id: u32, visual: u32, casting_time_index: u32| {
        let display = SpellDisplay {
            visual,
            casting_time_index,
            ..Default::default()
        };
        (id, display)
    };
    let row = |base_ms| SpellCastTime {
        base_ms,
        per_level_ms: 0,
        minimum_ms: base_ms,
    };
    app.insert_resource(Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([
            spell(TIMED, 1, TIMED_INDEX),
            spell(INSTANT, 1, INSTANT_INDEX),
            spell(TIMED_START, 2, TIMED_INDEX),
            spell(INSTANT_START, 2, INSTANT_INDEX),
            spell(TIMED_WOUND, 3, TIMED_INDEX),
            spell(INSTANT_WOUND, 3, INSTANT_INDEX),
            spell(BARE, 4, INSTANT_INDEX),
            spell(CHANNEL, 5, INSTANT_INDEX),
            spell(ZERO_START, 6, TIMED_INDEX),
        ])),
        cast_times: SpellCastTimeCatalog::from_rows([
            (INSTANT_INDEX, row(0)),
            (TIMED_INDEX, row(1500)),
        ]),
        ..Spells::empty_for_tests()
    });
    app.add_systems(
        Update,
        (
            spell_visual::route_cast_visuals,
            spell_visual::apply_anim_kit_effects,
        )
            .chain()
            .before(super::super::raise_move_events),
    );
    app.update();
    rig
}

impl Rig {
    /// A cast edge of `spell_id`, read in the next frame behind every one queued so far.
    fn queue_edge(&mut self, spell_id: u32, kind: CastEventKind) {
        self.seq += 1;
        self.app.world_mut().write_message(CastEvent {
            entity: self.unit,
            spell_id,
            kind,
            cast_count: 0,
            seq: self.seq,
        });
    }

    fn edge(&mut self, spell_id: u32, kind: CastEventKind) {
        self.queue_edge(spell_id, kind);
        self.app.update();
    }

    /// A kit pushed onto the unit as an impact (`0x8006c0`), in the next frame.
    fn queue_kit(&mut self, kit_id: u32) {
        self.seq += 1;
        self.app.world_mut().write_message(spell_visual::KitPush {
            entity: self.unit,
            kit_id,
            seq: self.seq,
            stage: 1,
        });
    }

    /// The anim of the flinch over the body, whole or on the torso's bone.
    fn flinch(&self) -> Option<u16> {
        let player = self.app.world().get::<AnimPlayer>(self.unit)?;
        let anims = self.app.world().get::<ModelAnimations>(self.unit)?;
        player
            .armed_bones()
            .iter()
            .find_map(|(_, s)| (s.amplitude < 1.0).then_some(s.outgoing.clip).flatten())
            .and_then(|idx| anims.clip(idx))
            .map(|c| c.anim_id)
    }

    fn kit_effects(&self) -> Vec<AnimKitEffect> {
        self.app
            .world()
            .get::<AnimKitEffects>(self.unit)
            .map_or_else(Vec::new, |e| e.0.clone())
    }

    /// The unit channels `spell_id`, 0 for none.
    fn channels(&mut self, spell_id: u32) {
        let (world, unit) = (self.app.world_mut(), self.unit);
        // The fixture's store has no create block, and only a created one notifies.
        if let Some(mut store) = world.get_mut::<benilla_session::net::ObjectStore>(unit) {
            if store.0.created_as().is_none() {
                let kind = benilla_protocol::messages::ObjectType::Unit;
                store.0 = std::mem::take(&mut store.0).into_created(kind);
            }
        }
        let field = benilla_protocol::field::FIELD_UNIT_CHANNEL_SPELL;
        let update = ObjectFields::from_pairs(&[(field, spell_id)]);
        benilla_session::net::apply_fields_for_test(world, unit, update);
        self.app.update();
    }
}

/// An instant's start plays no precast anim (`0x73b356`-`0x73b358`), over an idle or over a one-shot,
/// and its go plays the cast kit's (`0x73b389`).
#[test]
fn an_instants_start_leaves_the_body_as_it_is_until_the_go() {
    let mut rig = caster(&[]);
    rig.edge(INSTANT, START);
    for _ in 0..5 {
        assert_eq!((rig.base(), rig.torso()), (Some(STAND), None));
        advance(&mut rig.app, 100);
    }
    rig.edge(INSTANT, GO);
    assert_eq!(rig.base(), Some(CAST));

    let mut rig = caster(&[]);
    rig.play(WAVE);
    rig.run(200);
    rig.edge(INSTANT, START);
    assert_eq!(rig.base(), Some(WAVE));
}

/// A timed start plays its precast anim in its own frame, whatever one-shot runs (`0x73b389`), and the
/// anim holds until the cast ends.
#[test]
fn a_timed_start_cuts_any_live_one_shot_and_holds_to_the_casts_end() {
    for live in [WAVE, MELEE, RELEASE, SPECIAL] {
        let mut rig = caster(&[]);
        rig.play(live);
        rig.run(200);
        assert_eq!(rig.base(), Some(live));
        rig.edge(TIMED, START);
        assert_eq!(rig.base(), Some(HOLD), "over {live}");
        rig.run(1500);
        assert_eq!(rig.base(), Some(HOLD));
        rig.edge(TIMED, GO);
        assert_eq!(rig.base(), Some(CAST));
        rig.run(1200);
        assert_eq!(rig.base(), Some(STAND));
    }
}

/// A timed start while the last go's cast kit anim plays leaves it at its time (`0x73b254`-`0x73b263`,
/// `0x73b35d`) and lists the precast kit's own on the unit (`0x73b3a3`-`0x73b3fa`); the anim's end
/// picks the hold (`0x7243f2`).
#[test]
fn a_timed_start_under_its_own_cast_anim_lists_its_kit_and_waits() {
    let mut rig = caster(&[]);
    rig.edge(TIMED, GO);
    rig.run(300);
    let at = base_time(&rig);
    assert_eq!(rig.base(), Some(CAST));
    rig.edge(TIMED, START);
    assert_eq!(rig.base(), Some(CAST));
    assert!(base_time(&rig) >= at, "not from its start");
    let listed: Vec<_> = rig
        .kit_effects()
        .iter()
        .map(|e| (e.spell_id, e.kit_id))
        .collect();
    assert_eq!(listed, [(TIMED, 10)]);
    rig.run(900);
    assert_eq!(rig.base(), Some(HOLD));

    // With another anim on the body the kit's plays, and none is listed.
    let mut rig = caster(&[]);
    rig.play(RELEASE);
    rig.edge(TIMED, START);
    assert_eq!(rig.base(), Some(HOLD));
    assert!(rig.kit_effects().is_empty());
}

/// A start anim plays in the start's frame, an instant's and over the spell's own cast anim too
/// (`0x73b1ef`-`0x73b211`); its end offers the kit's anim whatever the cast time (`0x73bc77`,
/// `0x722594`).
#[test]
fn a_start_anim_plays_whatever_the_cast_time_then_the_kits_anim_is_offered() {
    for spell in [TIMED_START, INSTANT_START] {
        for live in [None, Some(CAST)] {
            let mut rig = caster(&[]);
            if let Some(id) = live {
                rig.play(id);
            }
            rig.edge(spell, START);
            assert_eq!(rig.base(), Some(CHEER), "{spell} over {live:?}");
            rig.run(700);
            assert_eq!(rig.base(), Some(CHEER));
            rig.run(600);
            for _ in 0..30 {
                assert_eq!(rig.base(), Some(HOLD), "{spell} after its start");
                advance(&mut rig.app, 100);
            }
        }
    }
}

/// A start anim of 0 is played as Stand over whatever runs (`0x73b1f9`-`0x73b202`) and never offered
/// (`0x722590`): the next pick is the kit's anim.
#[test]
fn a_start_anim_of_0_plays_stand_ahead_of_the_kits_anim() {
    let mut rig = caster(&[]);
    rig.play(WAVE);
    rig.run(200);
    rig.edge(ZERO_START, START);
    assert_eq!(rig.base(), Some(STAND));
    rig.run(1000);
    assert_eq!(rig.base(), Some(STAND), "held off to the next pick");
    rig.packet(ALWAYS, ());
    rig.app.update();
    assert_eq!(rig.base(), Some(HOLD));
}

/// A precast anim that is a wound's is laid over the body (`0x73b36e`-`0x73b37b`) and takes no base,
/// under a cast time alone (`0x73b358`).
#[test]
fn a_wound_precast_flinches_only_under_a_cast_time() {
    for (spell, flinches) in [(TIMED_WOUND, true), (INSTANT_WOUND, false)] {
        let mut rig = caster(&[]);
        rig.edge(spell, START);
        assert_eq!(rig.flinch().is_some(), flinches, "{spell}");
        assert_eq!(rig.base(), Some(STAND));
    }
}

/// A cast's end re-picks the base ahead of its cast kit under a precast kit that names an anim
/// (`0x7fec68`-`0x7fec7a`), so each cast of a row plays its cast anim from the start; with no precast
/// kit a repeat plays on (`0x738000`).
#[test]
fn each_cast_of_a_row_restarts_its_cast_anim() {
    for (spell, restarts) in [(INSTANT, true), (TIMED, true), (BARE, false)] {
        let mut rig = caster(&[]);
        rig.queue_edge(spell, START);
        rig.edge(spell, GO);
        for _ in 0..3 {
            rig.run(200);
            assert_eq!(rig.base(), Some(CAST));
            let at = base_time(&rig);
            rig.queue_edge(spell, START);
            rig.edge(spell, GO);
            assert_eq!(rig.base(), Some(CAST));
            assert_eq!(base_time(&rig) < 0.05, restarts, "{spell}, at {at}");
        }
    }
}

/// A runner's timed start puts its precast on the torso at once (`0x723fe0`, `0x73954e`), over the
/// torso's own one-shot, and an instant's puts none.
#[test]
fn a_runners_start_takes_its_torso_only_under_a_cast_time() {
    for (spell, want) in [(TIMED, HOLD), (INSTANT, WAVE)] {
        let mut rig = caster(&[]);
        rig.moves(move_flags::FORWARD);
        rig.play(WAVE);
        assert_eq!((rig.base(), rig.torso()), (Some(RUN), Some(WAVE)));
        rig.edge(spell, START);
        assert_eq!(
            (rig.base(), rig.torso()),
            (Some(RUN), Some(want)),
            "{spell}"
        );
    }
}

/// A seated caster's precast splits onto its torso (`0x723f71`, `0x738c23`) and the hold, picked ahead
/// of the stand state (`0x7245e2`, `0x72462b`), keeps it there to the cast's end.
#[test]
fn a_seated_casters_hold_stays_on_its_torso_to_the_casts_end() {
    let mut rig = caster(&[]);
    rig.stands(1);
    rig.run(1500);
    assert_eq!(rig.base(), Some(SIT));
    rig.edge(TIMED, START);
    for _ in 0..30 {
        assert_eq!((rig.base(), rig.torso()), (Some(SIT), Some(HOLD)));
        advance(&mut rig.app, 100);
    }
    let failed = CastEventKind::Fail {
        interrupt: false,
        wire_reason: 0,
        ends_cast: true,
    };
    rig.edge(TIMED, failed);
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(SIT), None));
}

/// A refused re-press during a cast (`0x7fed91`) leaves the hold on a standing caster's base at its time.
/// On the torso the anim ends and is picked again (`0x7fed79`): a swimmer's from its start, a runner's
/// not, whose movement is picked ahead (`0x7245b9`). The cast's own end still drops the hold.
#[test]
fn a_refused_repress_leaves_the_hold_and_restarts_a_torsos() {
    let failed = |ends_cast| CastEventKind::Fail {
        interrupt: false,
        wire_reason: 0x61,
        ends_cast,
    };
    let mut rig = caster(&[]);
    rig.edge(TIMED, START);
    rig.run(500);
    let at = base_time(&rig);
    rig.edge(TIMED, failed(false));
    assert_eq!((rig.base(), rig.torso()), (Some(HOLD), None));
    assert!(base_time(&rig) >= at, "plays on");
    rig.run(500);
    assert_eq!(rig.base(), Some(HOLD));
    rig.edge(TIMED, failed(true));
    assert_eq!(rig.base(), Some(STAND));

    for (flags, base, torso) in [
        (move_flags::SWIMMING, SWIM_IDLE, Some(HOLD)),
        (move_flags::FORWARD, RUN, None),
    ] {
        let mut rig = caster(&[]);
        rig.moves(flags);
        rig.edge(TIMED, START);
        assert_eq!((rig.base(), rig.torso()), (Some(base), Some(HOLD)));
        rig.torso_clip(|a| {
            a.seek_to(0.4);
        });
        // Another spell's precast anim leaves the torso alone (`0x7fed66`).
        rig.edge(TIMED_WOUND, failed(false));
        rig.torso_clip(|a| assert!(a.seek_time() >= 0.4));
        rig.edge(TIMED, failed(false));
        assert_eq!((rig.base(), rig.torso()), (Some(base), torso));
        if torso.is_some() {
            rig.torso_clip(|a| assert!(a.seek_time() < 0.05, "from its start"));
        }
        rig.edge(TIMED, failed(true));
        assert_eq!((rig.base(), rig.torso()), (Some(base), None));
    }
}

/// A caster that sits keeps its hold on the base, picked ahead of the way down (`0x7245e2`,
/// `0x72462b`); the cast's end picks the sit's loop, its state stored (`0x73f1be`, `0x71e23f`).
#[test]
fn a_caster_that_sits_keeps_its_hold_then_sits_in_the_loop() {
    let mut rig = caster(&[]);
    rig.edge(TIMED, START);
    rig.stands(1);
    for _ in 0..15 {
        assert_eq!(rig.base(), Some(HOLD));
        advance(&mut rig.app, 100);
    }
    rig.remove::<CastHold>();
    rig.packet(ALWAYS, ());
    rig.app.update();
    assert_eq!(rig.base(), Some(SIT));
}

/// A channel's kit re-picks and plays nothing itself (`0x73b34b`): a unit that runs (`0x7245b9`) or
/// falls (`0x7245a5`) shows no channel anim on either bone, and one that stands holds it on the base.
#[test]
fn a_channel_shows_only_on_a_unit_that_neither_moves_nor_falls() {
    let falling = MovementState {
        flags: move_flags::FALLING,
        fall: Some(FallStart::Knockback(1)),
        vertical_speed: 7.96,
        ..Default::default()
    };
    let running = MovementState {
        flags: move_flags::FORWARD,
        speed: 7.0,
        ..Default::default()
    };
    for (mv, base) in [(falling, FALL), (running, RUN)] {
        let mut rig = caster(&[]);
        rig.insert(mv);
        rig.run(300);
        assert_eq!(rig.base(), Some(base));
        rig.channels(CHANNEL);
        for _ in 0..5 {
            assert_eq!((rig.base(), rig.torso()), (Some(base), None));
            advance(&mut rig.app, 100);
        }
    }
    let mut rig = caster(&[]);
    rig.channels(CHANNEL);
    rig.app.update();
    assert_eq!((rig.base(), rig.torso()), (Some(HOLD), None));
    rig.channels(0);
    rig.app.update();
    assert_eq!(rig.base(), Some(STAND));
}

/// A channel whose cast kit plays the hold's own anim arms it once: the loop's pass end finds the hold on
/// the base, picks nothing (`0x7243cc`) and the loop runs on. With no channel that end picks Stand.
#[test]
fn a_cast_kit_that_plays_the_channels_anim_arms_it_once() {
    let start = |rig: &Rig| {
        let player = rig.app.world().get::<AnimPlayer>(rig.unit).unwrap();
        player.root().unwrap().current.start_ms
    };
    let mut rig = caster(&[]);
    rig.queue(HOLD, false);
    rig.channels(CHANNEL);
    assert_eq!(rig.base(), Some(HOLD));
    let armed = start(&rig);
    rig.run(5300);
    assert_eq!((rig.base(), start(&rig)), (Some(HOLD), armed));
    rig.channels(0);
    rig.app.update();
    assert_eq!(rig.base(), Some(STAND));

    let mut rig = caster(&[]);
    rig.play(HOLD);
    assert_eq!(rig.base(), Some(HOLD));
    rig.run(1300);
    assert_eq!(rig.base(), Some(STAND));
}

/// The shipped rows: Frostbolt 116 plays its precast anim at its start and Thunderstorm 59159, an
/// instant, plays none (`0x73b275`, `0x73b358`).
#[test]
fn the_shipped_frostbolt_shows_its_precast_and_thunderstorm_does_not() {
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let visuals = benilla_formats::load_spell_visual_catalog(&mut chain).expect("SpellVisual");
    let catalog = benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc");
    let cast_times =
        benilla_formats::load_spell_cast_times(&mut chain).expect("SpellCastTimes.dbc");
    let precast_anim = |id: u32| {
        let stages = visuals.stages(catalog.get(id).unwrap().visual).unwrap();
        let kit = visuals.kit(stages.precast).unwrap();
        assert_eq!(kit.start_anim, None, "{id} has no start anim");
        kit.anim_id.unwrap()
    };
    let anims = [(116, true), (59159, false)].map(|(id, plays)| (id, precast_anim(id), plays));
    let clips: Vec<_> = anims
        .iter()
        .map(|a| a.1)
        .filter(|id| !CLIPS.iter().any(|c| c.0 == *id))
        .map(|id| (id, 1.0, true))
        .collect();
    let mut rig = caster(&clips);
    rig.app.insert_resource(SpellVisuals(visuals));
    rig.app.insert_resource(Spells {
        catalog,
        cast_times,
        ..Spells::empty_for_tests()
    });
    for (id, anim, plays) in anims {
        rig.edge(id, START);
        assert_eq!(rig.base(), Some(if plays { anim } else { STAND }), "{id}");
        rig.remove::<CastHold>();
        rig.packet(ALWAYS, ());
        rig.app.update();
        assert_eq!(rig.base(), Some(STAND));
    }
}

/// The way up is picked ahead of the state emote (`0x72462b`, `0x72463b`), which its end picks.
#[test]
fn a_way_up_plays_ahead_of_the_state_emote() {
    let mut rig = Rig::new();
    rig.app.insert_resource(eat_emote());
    rig.insert(emote_state(7));
    rig.stands(1);
    rig.run(1500);
    assert_eq!(rig.base(), Some(SIT));
    rig.stands(0);
    assert_eq!(rig.base(), Some(98));
    rig.run(1200);
    assert_eq!(rig.base(), Some(EAT));
}

/// A unit out of a chair, or of a state with no anim, has no way up (`0x71e2e6`): it stands at once.
#[test]
fn a_unit_out_of_a_chair_stands_at_once() {
    for stand in [2, 4, 5, 6] {
        let mut rig = Rig::with_clips(&[(102, 1.0, true), (103, 1.0, true), (104, 1.0, true)]);
        rig.stands(stand);
        rig.run(300);
        rig.stands(0);
        assert_eq!(rig.base(), Some(STAND), "out of {stand}");
    }
}

/// The change's own state is stored behind its pick (`0x73f1be`), so any re-pick during the way up
/// finds no way up to pick and stands (`0x71e2e6`).
#[test]
fn a_re_pick_during_the_way_up_ends_it() {
    let mut rig = posed(3, true);
    rig.stands(0);
    rig.run(200);
    assert_eq!(rig.base(), Some(101));
    rig.packet(ALWAYS, ());
    rig.app.update();
    assert_eq!(rig.base(), Some(STAND));
}

/// A unit that stands while it still goes down plays the way up from there (`0x71e2fa`).
#[test]
fn standing_up_cuts_the_way_down() {
    for own in [true, false] {
        for (stand, down, up) in [(1, 96, 98), (3, 99, 101), (8, 114, 116)] {
            let mut rig = Rig::with_clips(&POSES);
            if !own {
                rig.remove::<MovementState>();
            }
            pose(&mut rig, stand, own);
            rig.run(200);
            assert_eq!(rig.base(), Some(down));
            pose(&mut rig, 0, own);
            assert_eq!(rig.base(), Some(up), "own {own}");
        }
    }
}

/// A caster that stands up for its cast shows the hold, picked ahead of the way up (`0x7245e2`,
/// `0x72462b`), whichever comes first, and has none left when the cast ends.
#[test]
fn a_cast_started_from_a_sit_shows_no_way_up() {
    for start_first in [false, true] {
        let mut rig = caster(&[]);
        rig.stands(1);
        rig.run(1500);
        if start_first {
            rig.queue_edge(TIMED, START);
        }
        rig.packet(RepickBy::STAND, MovementState::default());
        if !start_first {
            rig.queue_edge(TIMED, START);
        }
        rig.app.update();
        for _ in 0..15 {
            assert_eq!(rig.base(), Some(HOLD), "start first {start_first}");
            advance(&mut rig.app, 100);
        }
        rig.remove::<CastHold>();
        rig.packet(ALWAYS, ());
        rig.app.update();
        assert_eq!(rig.base(), Some(STAND));
    }
}

/// The send stands its caster while it holds no cast (`0x80aed6` -> `0x73f1ad`), then starts the visuals
/// (`0x80b573`): an instant's play nothing (`0x73b358`), so the way up shows to its end or the go, and a
/// later re-pick alone offers the hold (`0x7fa3b4`, `0x724345`).
#[test]
fn an_instant_from_a_pose_shows_the_way_up_and_no_precast() {
    for own in [true, false] {
        for (stand, held, up) in WAYS_UP {
            let mut rig = caster(&POSES);
            if own {
                rig.insert(benilla_session::net::SelfPlayer);
            } else {
                rig.remove::<MovementState>();
            }
            pose(&mut rig, stand, own);
            rig.run(1500);
            assert_eq!(rig.base(), Some(held), "own {own}");
            if own {
                rig.packet(RepickBy::STAND, MovementState::default());
                rig.queue_edge(INSTANT, CastEventKind::Sent);
            } else {
                rig.packet(RepickBy::STAND, unit_in(0));
                rig.queue_edge(INSTANT, START);
            }
            rig.app.update();
            for _ in 0..5 {
                assert_eq!((rig.base(), rig.torso()), (Some(up), None), "own {own}");
                advance(&mut rig.app, 100);
            }
            rig.edge(INSTANT, GO);
            assert_eq!(rig.base(), Some(CAST), "own {own}");

            pose(&mut rig, stand, own);
            rig.run(1500);
            rig.packet(RepickBy::STAND, (MovementState::default(), unit_in(0)));
            rig.queue_edge(INSTANT, START);
            rig.packet(ALWAYS, ());
            rig.app.update();
            assert_eq!(
                rig.base(),
                Some(HOLD),
                "own {own}, a re-pick behind the start"
            );
        }
    }
}

/// A timed cast from a pose plays its precast over the way up in the send's own frame, on the body
/// that already stands (`0x73f1be`, then `0x73b389`): none goes on the torso.
#[test]
fn a_timed_cast_from_a_pose_takes_the_standing_body() {
    for (stand, _, _) in WAYS_UP {
        let mut rig = caster(&POSES);
        rig.insert(benilla_session::net::SelfPlayer);
        rig.stands(stand);
        rig.run(1500);
        rig.packet(RepickBy::STAND, MovementState::default());
        rig.queue_edge(TIMED, CastEventKind::Sent);
        rig.app.update();
        for _ in 0..15 {
            assert_eq!((rig.base(), rig.torso()), (Some(HOLD), None));
            advance(&mut rig.app, 100);
        }
    }
}

/// A melee enter ahead of a cast's start picks the running swing again (`0x71e0ff`-`0x71e117`), the hold
/// being none yet, and one behind it picks the hold (`0x7245e2`).
#[test]
fn a_melee_enter_reads_the_hold_by_arrival() {
    for (enter_first, base) in [(true, MELEE), (false, HOLD)] {
        let mut rig = caster(&[(READY, 1.0, true)]);
        rig.engages();
        rig.play(MELEE);
        rig.run(200);
        if !enter_first {
            rig.queue_edge(INSTANT, START);
        }
        rig.packet(RepickBy::ENTER, ());
        if enter_first {
            rig.queue_edge(INSTANT, START);
        }
        rig.app.update();
        assert_eq!(rig.base(), Some(base), "enter first: {enter_first}");
    }
}

/// Another kit's play over a running start anim ends the start's turn (`0x73b406`), a flinch's too,
/// under which it plays on: the pick behind it is the kit's own anim (`0x722594`).
#[test]
fn a_kit_over_a_start_anim_ends_its_turn() {
    for (kit, over) in [(50, WAVE), (51, CHEER)] {
        for one_frame in [false, true] {
            let mut rig = caster(&[(9, 0.5, false)]);
            rig.queue_edge(TIMED_START, START);
            if !one_frame {
                rig.app.update();
                rig.run(200);
                assert_eq!(rig.base(), Some(CHEER));
            }
            rig.queue_kit(kit);
            rig.app.update();
            assert_eq!(rig.base(), Some(over), "kit {kit}");
            rig.run(1200);
            for _ in 0..30 {
                assert_eq!(rig.base(), Some(HOLD), "kit {kit}, not the start again");
                advance(&mut rig.app, 100);
            }
        }
    }
}

/// A flinch leaves the start anim running, and a re-pick ahead of its end finds the turn over
/// (`0x722581`); with no kit's anim between, one of a kit without included (`0x73b21a`), it offers the
/// start anim again (`0x722592`).
#[test]
fn a_re_pick_offers_the_start_anim_until_a_kit_plays() {
    for (kit, want) in [(None, CHEER), (Some(54), CHEER), (Some(51), HOLD)] {
        let mut rig = caster(&[(9, 0.5, false)]);
        rig.edge(TIMED_START, START);
        rig.run(200);
        if let Some(kit) = kit {
            rig.queue_kit(kit);
            rig.app.update();
            assert_eq!(rig.base(), Some(CHEER));
        }
        rig.packet(ALWAYS, ());
        rig.app.update();
        assert_eq!(rig.base(), Some(want), "after {kit:?}");
    }
}

/// A state kit re-picks (`0x73b34b`) ahead of its clear (`0x73b406`): the pick of its own play still
/// offers the start anim, and the next one does not.
#[test]
fn a_state_kit_ends_the_start_anims_turn_behind_its_own_pick() {
    let mut rig = caster(&[]);
    rig.edge(TIMED_START, START);
    rig.run(200);
    let entity = rig.unit;
    rig.app
        .world_mut()
        .write_message(crate::units::creature_anim::BaseAnimRecompute {
            entity,
            anim_id: EAT,
            play: Default::default(),
        });
    rig.app.update();
    assert_eq!(rig.base(), Some(CHEER));
    rig.packet(ALWAYS, ());
    rig.app.update();
    assert_eq!(rig.base(), Some(HOLD));
}

/// A kit's wound anim is told by its row's BehaviorID (`0x71d531`) and lays CombatCritical for id 10
/// (`0x73b370`, `0x7366ab`), else the plain flinch by engagement (`0x736735`, `0x73673f`), never its
/// own id.
#[test]
fn a_kits_wound_anim_lays_the_flinch_its_severity_names() {
    let clips = [
        (9, 0.5, false),
        (10, 0.5, false),
        (WOUND_BY_BEHAVIOR, 0.5, false),
    ];
    for (kit, engaged, want) in [
        (51, false, 8),
        (51, true, 9),
        (52, false, 10),
        (52, true, 10),
        (53, false, 8),
        (53, true, 9),
    ] {
        let mut rig = caster(&clips);
        let ids = CLIPS.iter().map(|c| (c.0, c.0)).chain([(9, 9), (10, 10)]);
        let rows = ids.chain([(WOUND_BY_BEHAVIOR, 9)]).map(|(id, behavior)| {
            let entry = AnimEntry {
                weapon_flags: 0,
                fallback: 0,
                flags: 0,
                behavior,
                tier: 0,
            };
            (id, entry)
        });
        rig.app
            .insert_resource(AnimData(AnimDataCatalog::from_rows(rows)));
        if engaged {
            rig.insert(Engaged(0));
        }
        rig.queue_kit(kit);
        rig.app.update();
        assert_eq!(rig.flinch(), Some(want), "kit {kit}, engaged {engaged}");
        assert_eq!(rig.base(), Some(STAND));
    }
}

/// An instant's own flinch is behind its kit's (`0x73b37b`, `0x73b41d`) and a missile's ahead
/// (`0x702de9`), so the later one is what shows.
#[test]
fn a_hits_own_flinch_is_behind_an_instants_kit_and_ahead_of_a_missiles() {
    for (after_kit, want) in [(true, 8), (false, 10)] {
        let mut rig = caster(&[(10, 0.5, false)]);
        rig.queue_kit(52);
        let (entity, seq) = (rig.unit, rig.seq);
        rig.app.world_mut().write_message(WoundAnim {
            entity,
            seq,
            after_kit,
        });
        rig.app.update();
        assert_eq!(rig.flinch(), Some(want), "behind its kit: {after_kit}");
    }
}
