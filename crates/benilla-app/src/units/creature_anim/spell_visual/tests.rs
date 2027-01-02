//! Headless tests for the cast-edge router [`super::route_cast_visuals`] and the aura and mount
//! watchers, over synthetic visual chains and, where an install is present, the shipped tables.

use std::collections::HashMap;

use bevy::prelude::*;

use benilla_formats::{SpellCatalog, SpellDisplay, SpellVisualCatalog, VisualKit, VisualStages};

use super::super::{CastEvent, CastEventKind, CastHold, EmoteAnim, RangedHold, WoundAnim};
use super::{
    route_cast_visuals, KitPush, MissileSpawn, SpellKitFx, SpellKitShake, SpellKitSound,
    SpellVisuals, StateDoneKit,
};
use crate::units::creature_anim::SpellGoTargets;

mod object_caster;

/// Demon Armor's shipped chain: visual 130 → precast kit 217 with anim 52, an instant self-buff.
const SPELL: u32 = 706;
const VISUAL: u32 = 130;
const PRECAST_KIT: u32 = 217;
const HOLD_ANIM: u16 = 52;

/// A ranged-slot spell (`Attributes & 0x2`) whose own visual's cast kit plays the fire clip.
const RANGED_SPELL: u32 = 19434;
const RANGED_VISUAL: u32 = 3180;
const RANGED_CAST_KIT: u32 = 900;
const FIRE_ANIM: u16 = 46;

fn app() -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<CastEvent>()
        .add_message::<SpellGoTargets>()
        .add_message::<KitPush>()
        .add_message::<EmoteAnim>()
        .add_message::<WoundAnim>()
        .add_message::<SpellKitSound>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>()
        .add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>()
        .add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>()
        .add_message::<MissileSpawn>()
        .add_message::<super::MissileRelease>()
        .add_message::<super::DelayedAreaKit>()
        .add_message::<crate::units::entities::dest_fx::GroundBurst>()
        .add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([
            (
                VISUAL,
                VisualStages {
                    precast: PRECAST_KIT,
                    ..Default::default()
                },
            ),
            (
                RANGED_VISUAL,
                VisualStages {
                    cast: RANGED_CAST_KIT,
                    ..Default::default()
                },
            ),
        ]),
        HashMap::from([
            (
                PRECAST_KIT,
                VisualKit {
                    id: PRECAST_KIT,
                    anim_id: Some(HOLD_ANIM),
                    rearms_base: true,
                    ..Default::default()
                },
            ),
            (
                RANGED_CAST_KIT,
                VisualKit {
                    id: RANGED_CAST_KIT,
                    anim_id: Some(FIRE_ANIM),
                    ..Default::default()
                },
            ),
        ]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([
            (
                SPELL,
                SpellDisplay {
                    visual: VISUAL,
                    ..Default::default()
                },
            ),
            (
                RANGED_SPELL,
                SpellDisplay {
                    visual: RANGED_VISUAL,
                    attributes: 0x2, // USES_RANGED_SLOT, the `0x400` hold's gate
                    ..Default::default()
                },
            ),
        ])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(Update, route_cast_visuals);
    app
}

fn cast_event(entity: Entity, spell_id: u32, kind: CastEventKind) -> CastEvent {
    CastEvent {
        entity,
        spell_id,
        kind,
        cast_count: 0,
        seq: 1,
    }
}

fn hold(app: &App, unit: Entity) -> Option<u32> {
    app.world().entity(unit).get::<CastHold>().map(|h| {
        assert_eq!(h.anim_id, HOLD_ANIM);
        h.spell_id
    })
}

#[test]
fn timed_cast_hold_arms_and_releases_across_frames() {
    let mut app = app();
    let unit = app.world_mut().spawn_empty().id();

    app.world_mut().write_message(cast_event(
        unit,
        SPELL,
        CastEventKind::Start { visuals: true },
    ));
    app.update();
    assert_eq!(hold(&app, unit), Some(SPELL), "START arms the hold");

    app.world_mut().write_message(cast_event(
        unit,
        SPELL,
        CastEventKind::Go { ends_cast: true },
    ));
    app.update();
    assert_eq!(hold(&app, unit), None, "GO releases it");
}

/// An instant cast's START and GO drain in one frame: the GO must see the hold its own batch
/// inserted, or the hold leaks and the cast pose loops forever.
#[test]
fn same_frame_start_and_go_leave_no_hold() {
    let mut app = app();
    let unit = app.world_mut().spawn_empty().id();

    app.world_mut().write_message(cast_event(
        unit,
        SPELL,
        CastEventKind::Start { visuals: true },
    ));
    app.world_mut().write_message(cast_event(
        unit,
        SPELL,
        CastEventKind::Go { ends_cast: true },
    ));
    app.update();
    assert_eq!(
        hold(&app, unit),
        None,
        "the instant cast's hold is released"
    );
}

/// The base re-picks a frame wrote, as (unit, seq).
fn rearms(app: &mut App) -> Vec<(Entity, u64)> {
    let world = app.world_mut();
    let cues: Vec<(Entity, u64)> = world
        .query::<(Entity, &super::super::RepickCue)>()
        .iter(world)
        .map(|(e, cue)| (e, cue.always))
        .collect();
    for &(e, _) in &cues {
        world.entity_mut(e).remove::<super::super::RepickCue>();
    }
    cues
}

/// An instant cast's START and GO in one frame: the end that clears the cast state re-picks the
/// base under a precast kit with an anim (`0x7fec7a`), at the GO's stamp; a GO that ends no cast
/// state re-picks nothing (`0x7fed81`), and neither does a failure that ends none.
#[test]
fn a_cast_end_rearms_the_base_under_a_precast_anim() {
    let mut app = app();
    let unit = app.world_mut().spawn_empty().id();
    let edge = |app: &mut App, kind, seq| {
        app.world_mut().write_message(CastEvent {
            seq,
            ..cast_event(unit, SPELL, kind)
        });
    };

    edge(&mut app, CastEventKind::Start { visuals: true }, 4);
    edge(&mut app, CastEventKind::Go { ends_cast: true }, 5);
    app.update();
    assert_eq!(rearms(&mut app), vec![(unit, 5)], "the GO's end re-picks");

    edge(&mut app, CastEventKind::Go { ends_cast: false }, 6);
    app.update();
    assert!(rearms(&mut app).is_empty(), "a GO that ends no cast state");

    let fail = |ends_cast| CastEventKind::Fail {
        interrupt: false,
        wire_reason: 0,
        ends_cast,
    };
    edge(&mut app, fail(true), 7);
    app.update();
    assert_eq!(
        rearms(&mut app),
        vec![(unit, 7)],
        "a failure's end re-picks"
    );
    edge(&mut app, fail(false), 8);
    app.update();
    assert!(rearms(&mut app).is_empty(), "a failure that ends none");
}

/// An end of another count than the running cast's leaves its hold, precast sound, effects and kit alone
/// (`0x7fed81`-`0x7fed9c`): a refused re-press of the spell, the end ahead of a go, a hidden go. The first
/// two still end a torso on the spell's precast anim (`0x7fed79`). The running cast's own end clears all.
#[test]
fn an_end_of_another_cast_leaves_the_running_precast() {
    let fail = |ends_cast| CastEventKind::Fail {
        interrupt: false,
        wire_reason: 0x61,
        ends_cast,
    };
    let told = |app: &mut App| {
        let world = app.world_mut();
        let sounds = world
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter(|s| matches!(s, SpellKitSound::EndPrecast { .. }))
            .count();
        let reaps = world
            .resource_mut::<Messages<SpellKitFx>>()
            .drain()
            .filter(|f| matches!(f, SpellKitFx::Reap { .. }))
            .count();
        let clears = world
            .resource_mut::<Messages<super::KitEffectClear>>()
            .drain()
            .count();
        (sounds, reaps, clears)
    };
    for own_end in [fail(true), CastEventKind::Go { ends_cast: true }] {
        for (other, torso) in [
            (fail(false), true),
            (CastEventKind::OtherEnd, true),
            (CastEventKind::Go { ends_cast: false }, false),
        ] {
            let mut app = app();
            let unit = app.world_mut().spawn_empty().id();
            let edge = |app: &mut App, kind| {
                app.world_mut().write_message(cast_event(unit, SPELL, kind));
                app.update();
            };
            edge(&mut app, CastEventKind::Start { visuals: true });
            told(&mut app);
            precasts(&mut app);

            edge(&mut app, other);
            assert_eq!(hold(&app, unit), Some(SPELL), "{other:?}");
            assert_eq!(told(&mut app), (0, 0, 0), "{other:?}");
            assert!(rearms(&mut app).is_empty(), "{other:?}");
            let ends = [(HOLD_ANIM, 1, super::PrecastKind::End)];
            assert_eq!(precasts(&mut app), ends[..usize::from(torso)], "{other:?}");

            edge(&mut app, own_end);
            assert_eq!(hold(&app, unit), None, "{own_end:?} after {other:?}");
            assert_eq!(told(&mut app), (1, 1, 1));
            assert_eq!(rearms(&mut app), [(unit, 1)]);
        }
    }
}

/// A spell with no precast kit plays its cast kit's anim with no re-pick before it, so the driver's
/// same-id keep holds a repeat (`0x738000`); a precast kit whose start and anim are both 0
/// re-picks nothing either (`0x7fec68`).
#[test]
fn no_precast_anim_no_rearm() {
    let mut app = app();
    let unit = app.world_mut().spawn_empty().id();

    app.world_mut().write_message(cast_event(
        unit,
        RANGED_SPELL,
        CastEventKind::Start { visuals: true },
    ));
    app.world_mut().write_message(cast_event(
        unit,
        RANGED_SPELL,
        CastEventKind::Go { ends_cast: true },
    ));
    app.update();
    assert!(rearms(&mut app).is_empty(), "no precast kit, no re-pick");
    let anims: Vec<(u16, u64)> = app
        .world_mut()
        .resource_mut::<Messages<EmoteAnim>>()
        .drain()
        .map(|e| (e.anim_id, e.seq))
        .collect();
    assert_eq!(
        anims,
        vec![(FIRE_ANIM, 1)],
        "the cast kit's anim still plays"
    );

    // The same precast kit with columns 1 and 2 both 0.
    let bare = VisualKit {
        id: PRECAST_KIT,
        start_anim: Some(0),
        ..Default::default()
    };
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(
            VISUAL,
            VisualStages {
                precast: PRECAST_KIT,
                ..Default::default()
            },
        )]),
        HashMap::from([(PRECAST_KIT, bare)]),
    )));
    app.world_mut().write_message(cast_event(
        unit,
        SPELL,
        CastEventKind::Go { ends_cast: true },
    ));
    app.update();
    assert!(rearms(&mut app).is_empty(), "a 0/0 precast kit");
}

/// The hold is keyed by spell id, so a proc's GO never drops it, in the same frame or later.
#[test]
fn a_foreign_go_never_drops_the_hold() {
    let mut app = app();
    let unit = app.world_mut().spawn_empty().id();

    app.world_mut().write_message(cast_event(
        unit,
        SPELL,
        CastEventKind::Start { visuals: true },
    ));
    app.world_mut().write_message(cast_event(
        unit,
        999,
        CastEventKind::Go { ends_cast: false },
    ));
    app.update();
    assert_eq!(
        hold(&app, unit),
        Some(SPELL),
        "same-frame foreign GO ignored"
    );

    app.world_mut().write_message(cast_event(
        unit,
        999,
        CastEventKind::Go { ends_cast: false },
    ));
    app.update();
    assert_eq!(hold(&app, unit), Some(SPELL), "later foreign GO ignored");
}

/// The precast kit's sound (kit field 13) rings once at START, not again at GO. Herb Gathering's
/// shipped chain: visual 91 → precast kit 64, anim 123 (UseStandingLoop), sound 1104 (Gather_Herb).
#[test]
fn precast_kit_sound_rings_once_at_start() {
    const HERB: u32 = 2366;
    const HERB_VISUAL: u32 = 91;
    const HERB_KIT: u32 = 64;
    const HERB_SOUND: u32 = 1104;

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<CastEvent>()
        .add_message::<SpellGoTargets>()
        .add_message::<KitPush>()
        .add_message::<EmoteAnim>()
        .add_message::<WoundAnim>()
        .add_message::<SpellKitSound>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>()
        .add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>()
        .add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>()
        .add_message::<MissileSpawn>()
        .add_message::<super::MissileRelease>()
        .add_message::<super::DelayedAreaKit>()
        .add_message::<crate::units::entities::dest_fx::GroundBurst>()
        .add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(
            HERB_VISUAL,
            VisualStages {
                precast: HERB_KIT,
                ..Default::default()
            },
        )]),
        HashMap::from([(
            HERB_KIT,
            VisualKit {
                anim_id: Some(123),
                sound: Some(HERB_SOUND),
                ..Default::default()
            },
        )]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            HERB,
            SpellDisplay {
                visual: HERB_VISUAL,
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(Update, route_cast_visuals);
    let unit = app.world_mut().spawn_empty().id();

    app.world_mut().write_message(cast_event(
        unit,
        HERB,
        CastEventKind::Start { visuals: true },
    ));
    app.update();
    let played: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<SpellKitSound>>()
        .drain()
        .collect();
    assert!(
        matches!(
            played.as_slice(),
            [SpellKitSound::Play { kit_sound, .. }] if *kit_sound == HERB_SOUND
        ),
        "START rings the precast kit's sound once (got {played:?})"
    );

    app.world_mut().write_message(cast_event(
        unit,
        HERB,
        CastEventKind::Go { ends_cast: true },
    ));
    app.update();
    let after_go: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<SpellKitSound>>()
        .drain()
        .collect();
    assert!(
        !after_go
            .iter()
            .any(|s| matches!(s, SpellKitSound::Play { .. })),
        "the GO plays no second kit sound (got {after_go:?})"
    );
}

/// The `$TRD` strike sound is the held spell's `SpellVisual` field 14: Mining's visual 93 names
/// 1143 (Mining Impact), Fireball's visual 67 none.
#[test]
fn held_strike_sound_reads_the_visuals_field_14() {
    const MINING: u32 = 2575;
    const FIREBALL: u32 = 133;
    let visuals = SpellVisualCatalog::from_tables(
        HashMap::from([
            (
                93,
                VisualStages {
                    precast: 166,
                    strike_sound: Some(1143),
                    ..Default::default()
                },
            ),
            (
                67,
                VisualStages {
                    precast: 30,
                    ..Default::default()
                },
            ),
        ]),
        HashMap::new(),
    );
    let spells = crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([
            (
                MINING,
                SpellDisplay {
                    visual: 93,
                    ..Default::default()
                },
            ),
            (
                FIREBALL,
                SpellDisplay {
                    visual: 67,
                    ..Default::default()
                },
            ),
        ])),
        ..crate::frames::action::Spells::empty_for_tests()
    };
    assert_eq!(
        super::held_strike_sound(&spells, &visuals, MINING, || None),
        Some(1143)
    );
    for silent in [FIREBALL, 999] {
        let strike = super::held_strike_sound(&spells, &visuals, silent, || None);
        assert_eq!(strike, None, "{silent}");
    }
}

#[test]
fn same_frame_start_and_fail_leave_no_hold() {
    let mut app = app();
    let unit = app.world_mut().spawn_empty().id();

    app.world_mut().write_message(cast_event(
        unit,
        SPELL,
        CastEventKind::Start { visuals: true },
    ));
    app.world_mut().write_message(cast_event(
        unit,
        SPELL,
        CastEventKind::Fail {
            interrupt: false,
            wire_reason: 0,
            ends_cast: true,
        },
    ));
    app.update();
    assert_eq!(hold(&app, unit), None, "the failed cast's hold is released");
}

/// The ranged weapon-visual merge: a spell with `Attributes & 0x2` fills every zero slot of its own
/// row from the caster's weapon visual; a non-ranged spell never looks.
#[test]
fn ranged_spells_merge_the_weapon_visual_into_their_empty_slots() {
    const THROW: u32 = 2764; // Attributes 0x410012, SpellVisual1 0: the shipped Throw row
    const FIREBALL: u32 = 133; // its own visual; the fallback must stay unused
    const MULTI_SHOT: u32 = 2643; // RANGED, own visual 567: impact + missile, no body kits
    const NO_VIS_MELEE: u32 = 772; // no visual, no RANGED attribute: stays silent
    const WEAPON_VISUAL: u32 = 98; // a shipped thrown weapon's ItemDisplayInfo col-10 visual
    const MULTI_SHOT_VISUAL: u32 = 567;

    let visuals = SpellVisualCatalog::from_tables(
        HashMap::from([
            (
                WEAPON_VISUAL,
                VisualStages {
                    precast: 171,
                    cast: 172,
                    ..Default::default()
                },
            ),
            (
                VISUAL,
                VisualStages {
                    precast: PRECAST_KIT,
                    ..Default::default()
                },
            ),
            (
                // The shipped row: impact kit 658, missile 528, gate 1, attach 1, no body kits.
                MULTI_SHOT_VISUAL,
                VisualStages {
                    impact: 658,
                    missile_gate: 1,
                    missile_model: 528,
                    missile_attach: 1,
                    ..Default::default()
                },
            ),
        ]),
        HashMap::new(),
    );
    let spells = crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([
            (
                THROW,
                SpellDisplay {
                    visual: 0,
                    attributes: 0x410012,
                    ..Default::default()
                },
            ),
            (
                FIREBALL,
                SpellDisplay {
                    visual: VISUAL,
                    attributes: 0x2, // ranged, with its own visual: its own slot wins
                    ..Default::default()
                },
            ),
            (
                MULTI_SHOT,
                SpellDisplay {
                    visual: MULTI_SHOT_VISUAL,
                    attributes: 0x10002, // the shipped word: RANGED set, own visual present
                    ..Default::default()
                },
            ),
            (
                NO_VIS_MELEE,
                SpellDisplay {
                    visual: 0,
                    attributes: 0,
                    ..Default::default()
                },
            ),
        ])),
        ..crate::frames::action::Spells::empty_for_tests()
    };

    let throw = super::resolve_stages(&spells, &visuals, THROW, || Some(WEAPON_VISUAL));
    assert_eq!(
        throw.map(|s| (s.precast, s.cast)),
        Some((171, 172)),
        "Throw borrows the weapon visual's kits"
    );
    assert!(
        super::resolve_stages(&spells, &visuals, THROW, || None).is_none(),
        "no ranged weapon equipped → still silent"
    );
    assert_eq!(
        super::resolve_stages(&spells, &visuals, FIREBALL, || Some(WEAPON_VISUAL))
            .map(|s| s.precast),
        Some(PRECAST_KIT),
        "a populated slot is never displaced by the weapon's"
    );
    let multi = super::resolve_stages(&spells, &visuals, MULTI_SHOT, || Some(WEAPON_VISUAL))
        .expect("Multi-Shot has its own row");
    assert_eq!(
        (multi.precast, multi.cast),
        (171, 172),
        "the empty body-kit slots fill from the weapon — else the draw/release is missing"
    );
    assert_eq!(
        (multi.impact, multi.missile_model, multi.missile_attach),
        (658, 528, 1),
        "its own impact + missile block survives the merge untouched"
    );
    assert_eq!(
        super::resolve_stages(&spells, &visuals, MULTI_SHOT, || None).map(|s| (s.cast, s.impact)),
        Some((0, 658)),
        "no ranged weapon equipped → the own row stands alone, unfilled"
    );
    assert!(
        super::resolve_stages(&spells, &visuals, NO_VIS_MELEE, || Some(WEAPON_VISUAL)).is_none(),
        "a non-ranged spell never takes the fallback"
    );
}

/// The aura watcher arms a state kit's effects persistent under [`super::FxClass::AuraState`] as
/// the spell enters the slots and reaps them as it leaves. Food: spell 433 → visual 51 → kit 409.
#[test]
fn aura_state_kit_arms_persistent_and_reaps_on_aura_end() {
    const FOOD: u32 = 433;
    const FOOD_VISUAL: u32 = 51;
    const STATE_KIT: u32 = 409;
    const BREAD_FX: u32 = 393;

    #[derive(Resource, Default)]
    struct FxLog(Vec<SpellKitFx>);

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>();
    app.add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>();
    // The watcher's CharProc and sound writers need their messages; kit 409 carries neither.
    app.add_message::<crate::spell::aura_visual::AuraProc>();
    app.add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>();
    app.init_resource::<benilla_session::net::GuidIndex>();
    app.add_message::<crate::spell::aura_visual::BodyProcPlay>();
    app.add_message::<SpellKitSound>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>();
    app.init_resource::<FxLog>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables_with_paths(
        HashMap::from([(
            FOOD_VISUAL,
            VisualStages {
                state: STATE_KIT,
                ..Default::default()
            },
        )]),
        HashMap::from([(
            STATE_KIT,
            VisualKit {
                id: STATE_KIT,
                // Slot 4 is the spell-hand tag (KIT_SLOT_TAGS[4] = 0x16), bread's shipped slot.
                effect_slots: [
                    None,
                    None,
                    None,
                    None,
                    Some(BREAD_FX),
                    None,
                    None,
                    None,
                    None,
                ],
                ..Default::default()
            },
        )]),
        HashMap::from([(BREAD_FX, "Spells\\Item_Bread.mdx".to_string())]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            FOOD,
            SpellDisplay {
                visual: FOOD_VISUAL,
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(
        Update,
        (
            super::arm_aura_state_fx,
            |mut r: MessageReader<SpellKitFx>, mut log: ResMut<FxLog>| {
                log.0.extend(r.read().cloned());
            },
        )
            .chain(),
    );

    let unit = app
        .world_mut()
        .spawn(crate::units::unit_auras::aura_unit_for_test(&[FOOD]))
        .id();
    app.update();
    {
        let log = &app.world().resource::<FxLog>().0;
        assert_eq!(log.len(), 1, "one Begin on the ADD edge");
        let SpellKitFx::Begin {
            spell_id,
            persistent,
            class,
            effects,
            ..
        } = &log[0]
        else {
            panic!("expected Begin");
        };
        assert_eq!(*spell_id, FOOD);
        assert!(*persistent, "state kit persists for the aura's life");
        assert_eq!(*class, super::FxClass::AuraState);
        assert_eq!(
            effects.as_slice(),
            [super::FxSlot {
                tag: 0x16,
                effect: BREAD_FX,
                path: "Spells\\Item_Bread.mdx".to_string(),
                scale: 1.0,
                attach: None,
                own_alpha: false,
                kit_id: STATE_KIT,
                kit_anim: None,
            }],
            "bread at the spell hand"
        );
    }

    app.update();
    assert_eq!(
        app.world().resource::<FxLog>().0.len(),
        1,
        "a held aura re-arms nothing"
    );

    crate::units::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    {
        let log = &app.world().resource::<FxLog>().0;
        // The spell clear on the REMOVE edge takes every class of the spell's models (`0x743b40`).
        let reaps: Vec<_> = log[1..]
            .iter()
            .map(|e| match e {
                SpellKitFx::Reap {
                    spell_id, class, ..
                } => (*spell_id, *class),
                SpellKitFx::Begin { .. } | SpellKitFx::Hold { .. } => panic!("expected Reap"),
            })
            .collect();
        assert_eq!(
            reaps,
            [
                (FOOD, super::FxClass::AuraState),
                (FOOD, super::FxClass::Hold),
                (FOOD, super::FxClass::PrecastKit)
            ]
        );
    }
}

/// The spell's visual pick (`0x7fa290`): below violence 2 the second visual, when the spell has
/// one.
#[test]
fn low_violence_takes_the_second_visual_when_there_is_one() {
    let both = SpellDisplay {
        visual: 10,
        visual_low_violence: 11,
        ..Default::default()
    };
    let one = SpellDisplay {
        visual: 10,
        ..Default::default()
    };
    assert_eq!(super::pick_visual(&both, false), 10);
    assert_eq!(super::pick_visual(&both, true), 11);
    assert_eq!(super::pick_visual(&one, true), 10);
}

/// The removal core's tail (`0x71ebef`): an armed aura's end plays its state-done kit (column 5)
/// once, one-shot, even with no state kit; the add edge plays nothing of it.
#[test]
fn an_ending_aura_plays_its_state_done_kit_once() {
    const AURA: u32 = 43039;
    const VISUAL: u32 = 7001;
    const DONE_KIT: u32 = 7002;
    const DONE_FX: u32 = 7003;

    #[derive(Resource, Default)]
    struct FxLog(Vec<SpellKitFx>);

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>();
    app.add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>();
    app.add_message::<crate::spell::aura_visual::AuraProc>();
    app.add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>();
    app.init_resource::<benilla_session::net::GuidIndex>();
    app.add_message::<crate::spell::aura_visual::BodyProcPlay>();
    app.add_message::<SpellKitSound>()
        .add_message::<SpellKitShake>()
        .add_message::<EmoteAnim>()
        .add_message::<WoundAnim>()
        .add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>();
    app.init_resource::<FxLog>();
    app.init_resource::<super::super::PlaySeq>();
    let mut slots = [None; 9];
    slots[4] = Some(DONE_FX);
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables_with_paths(
        HashMap::from([(
            VISUAL,
            VisualStages {
                state_done: DONE_KIT,
                ..Default::default()
            },
        )]),
        HashMap::from([(
            DONE_KIT,
            VisualKit {
                effect_slots: slots,
                ..Default::default()
            },
        )]),
        HashMap::from([(DONE_FX, "Spells\\Done.mdx".to_string())]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            AURA,
            SpellDisplay {
                visual: VISUAL,
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(
        Update,
        (
            super::arm_aura_state_fx,
            super::play_state_done_kits,
            |mut r: MessageReader<SpellKitFx>, mut log: ResMut<FxLog>| {
                log.0.extend(r.read().cloned());
            },
        )
            .chain(),
    );

    let unit = app
        .world_mut()
        .spawn(crate::units::unit_auras::aura_unit_for_test(&[AURA]))
        .id();
    app.update();
    assert!(
        app.world().resource::<FxLog>().0.is_empty(),
        "no state kit: the add edge spawns nothing"
    );

    crate::units::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    let begins: Vec<_> = app
        .world()
        .resource::<FxLog>()
        .0
        .iter()
        .filter_map(|f| match f {
            SpellKitFx::Begin {
                spell_id,
                persistent,
                stage,
                effects,
                ..
            } => Some((*spell_id, *persistent, *stage, effects.len())),
            _ => None,
        })
        .collect();
    assert_eq!(
        begins,
        [(AURA, false, super::FxStage::OneShot, 1)],
        "the state-done kit plays once, one-shot"
    );
    let count = app.world().resource::<FxLog>().0.len();
    app.update();
    assert_eq!(
        app.world().resource::<FxLog>().0.len(),
        count,
        "and only once"
    );
}

/// An instant harmful GO lays one severity-0 wound on each hit, a helpful one none; a state kit's
/// wound anim adds nothing (stage 2 never reaches the `[8,10]` test); a missile arrival always
/// wounds.
#[test]
fn a_harmful_go_wounds_each_hit_once_and_a_missile_arrival_always() {
    const HARMFUL: u32 = 7386; // Sunder Armor's shape: instant, enemy-targeted
    const HELPFUL: u32 = 139; // Renew's shape: instant, ally-targeted
    const VISUAL_H: u32 = 406;
    const VISUAL_F: u32 = 280;
    const IMPACT_KIT: u32 = 556; // no anim
    const STATE_KIT: u32 = 436; // names CombatWound (9), which must add nothing

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<CastEvent>()
        .add_message::<SpellGoTargets>()
        .add_message::<KitPush>()
        .add_message::<EmoteAnim>()
        .add_message::<WoundAnim>()
        .add_message::<SpellKitSound>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>()
        .add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>()
        .add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>()
        .add_message::<MissileSpawn>()
        .add_message::<super::MissileRelease>()
        .add_message::<super::DelayedAreaKit>()
        .add_message::<crate::units::entities::dest_fx::GroundBurst>()
        .add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>();
    let stages = VisualStages {
        impact: IMPACT_KIT,
        state: STATE_KIT,
        ..Default::default()
    };
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(VISUAL_H, stages), (VISUAL_F, stages)]),
        HashMap::from([
            (
                IMPACT_KIT,
                VisualKit {
                    anim_id: None,
                    ..Default::default()
                },
            ),
            (
                STATE_KIT,
                VisualKit {
                    anim_id: Some(9),
                    ..Default::default()
                },
            ),
        ]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([
            (
                HARMFUL,
                SpellDisplay {
                    visual: VISUAL_H,
                    targets: 0x80,
                    ..Default::default()
                },
            ),
            (
                HELPFUL,
                SpellDisplay {
                    visual: VISUAL_F,
                    targets: 0x100,
                    ..Default::default()
                },
            ),
        ])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(Update, route_cast_visuals);

    let caster = app.world_mut().spawn_empty().id();
    let target = app.world_mut().spawn_empty().id();
    let wounds = |app: &mut App| -> Vec<Entity> {
        app.world_mut()
            .resource_mut::<Messages<WoundAnim>>()
            .drain()
            .map(|w| w.entity)
            .collect()
    };
    for (spell_id, expected) in [(HARMFUL, vec![target]), (HELPFUL, Vec::new())] {
        app.world_mut().write_message(cast_event(
            caster,
            spell_id,
            CastEventKind::Go { ends_cast: true },
        ));
        app.world_mut().write_message(SpellGoTargets {
            list: Vec::new(),
            target_mask: 0x2,
            src: None,
            src_deck: None,
            caster,
            spell_id,
            hits: vec![target],
            misses: Vec::new(),
            dest: None,
            dest_deck: None,
            points: Vec::new(),
            ammo: None,
            seq: 1,
            trajectory: None,
            reflected: 0,
            reflects: Vec::new(),
            caster_guid: 0,
            server_time: 0,
        });
        app.update();
        assert_eq!(wounds(&mut app), expected, "instant GO of spell {spell_id}");
    }
    app.world_mut().write_message(cast_event(
        target,
        HELPFUL,
        CastEventKind::Impact {
            on_caster: false,
            at: None,
            caster: target,
        },
    ));
    app.update();
    assert_eq!(wounds(&mut app), vec![target], "missile arrival");
}

/// The GO's release gate: a Speed>0 spell whose cast kit plays a body animation defers its
/// [`MissileSpawn`] to the animation's release keyframe; any other launches at GO. A row with no
/// missile flies only on an ammo model (`0x7fffb0`).
#[test]
fn missile_spawn_defers_iff_the_cast_kit_animates() {
    const ANIMATED: u32 = 133; // Fireball's shape: cast kit with anim 53
    const SILENT: u32 = 134; // same chain, cast kit with no anim
    const STANDING: u32 = 135; // same chain, cast kit with Stand
    const ANIMATED_VISUAL: u32 = 67;
    const SILENT_VISUAL: u32 = 68;
    const STANDING_VISUAL: u32 = 69;
    const CAST_KIT: u32 = 38;
    const MUTE_KIT: u32 = 39;
    const STAND_KIT: u32 = 40;

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<CastEvent>()
        .add_message::<SpellGoTargets>()
        .add_message::<KitPush>()
        .add_message::<EmoteAnim>()
        .add_message::<WoundAnim>()
        .add_message::<SpellKitSound>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>()
        .add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>()
        .add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>()
        .add_message::<MissileSpawn>()
        .add_message::<super::MissileRelease>()
        .add_message::<super::DelayedAreaKit>()
        .add_message::<crate::units::entities::dest_fx::GroundBurst>()
        .add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([
            (
                ANIMATED_VISUAL,
                VisualStages {
                    cast: CAST_KIT,
                    missile_gate: 1,
                    ..Default::default()
                },
            ),
            (
                SILENT_VISUAL,
                VisualStages {
                    cast: MUTE_KIT,
                    ..Default::default()
                },
            ),
            (
                STANDING_VISUAL,
                VisualStages {
                    cast: STAND_KIT,
                    missile_gate: 1,
                    ..Default::default()
                },
            ),
        ]),
        HashMap::from([
            (
                CAST_KIT,
                VisualKit {
                    anim_id: Some(53),
                    ..Default::default()
                },
            ),
            (
                MUTE_KIT,
                VisualKit {
                    anim_id: None,
                    ..Default::default()
                },
            ),
            (
                STAND_KIT,
                VisualKit {
                    anim_id: Some(0),
                    ..Default::default()
                },
            ),
        ]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([
            (
                ANIMATED,
                SpellDisplay {
                    visual: ANIMATED_VISUAL,
                    speed: 24.0,
                    ..Default::default()
                },
            ),
            (
                SILENT,
                SpellDisplay {
                    visual: SILENT_VISUAL,
                    speed: 24.0,
                    ..Default::default()
                },
            ),
            (
                STANDING,
                SpellDisplay {
                    visual: STANDING_VISUAL,
                    speed: 24.0,
                    ..Default::default()
                },
            ),
        ])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(Update, route_cast_visuals);

    let caster = app.world_mut().spawn_empty().id();
    let target = app.world_mut().spawn_empty().id();
    for (spell_id, ammo) in [
        (ANIMATED, None),
        (SILENT, Some(5)),
        (SILENT, None),
        (STANDING, None),
    ] {
        app.world_mut().write_message(SpellGoTargets {
            list: Vec::new(),
            target_mask: 0x2,
            src: None,
            src_deck: None,
            caster,
            spell_id,
            hits: vec![target],
            misses: Vec::new(),
            dest: None,
            dest_deck: None,
            points: Vec::new(),
            ammo: ammo.map(|display_id| crate::units::creature_anim::ItemModel {
                display_id,
                inventory_type: 24,
            }),
            seq: 1,
            trajectory: None,
            reflected: 0,
            reflects: Vec::new(),
            caster_guid: 0,
            server_time: 0,
        });
    }
    app.update();
    let spawns: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<MissileSpawn>>()
        .drain()
        .map(|m| (m.spell_id, m.awaits_release, m.path.clone()))
        .collect();
    let cube = Some(super::ERROR_CUBE.to_string());
    assert_eq!(
        spawns,
        vec![
            (ANIMATED, true, cube.clone()),
            (SILENT, false, None),
            (STANDING, false, cube)
        ],
        "deferred iff the cast kit animates past Stand (`0x80f5b9`); a missile row with no model flies the error cube; no missile and no ammo, no flight"
    );

    // The GO's cast kit plays as type 0 (`0x7453f2`): its anim is the one that latches.
    let caster_go = cast_event(caster, ANIMATED, CastEventKind::Go { ends_cast: true });
    app.world_mut().write_message(caster_go);
    app.update();
    let plays: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<EmoteAnim>>()
        .drain()
        .map(|e| (e.anim_id, e.play.latches()))
        .collect();
    assert_eq!(plays, vec![(53, true)]);
}

/// A server-pushed kit at stage 0 plays as type 0 (`0x800610`), whose anim latches, a wound's too
/// (`0x73b37b`-`0x73b38e`); at stage 1 none does (`0x8006c0`). The driver tells the wound by its row.
#[test]
fn a_pushed_kits_anim_latches_at_stage_0_alone() {
    let kit = |anim_id| VisualKit {
        anim_id: Some(anim_id),
        ..Default::default()
    };
    for (stage, anim, latches) in [(0, 61, true), (1, 61, false), (0, 9, true), (1, 9, false)] {
        let mut app = app();
        app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
            Default::default(),
            [(900, kit(anim))].into(),
        )));
        let entity = app.world_mut().spawn_empty().id();
        app.world_mut().write_message(KitPush {
            entity,
            kit_id: 900,
            seq: 1,
            stage,
        });
        app.update();
        let got: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<EmoteAnim>>()
            .drain()
            .map(|e| (e.anim_id, e.play.latches(), e.play.kit()))
            .collect();
        assert_eq!(got, [(anim, latches, true)], "stage {stage}, anim {anim}");
        assert!(app.world().resource::<Messages<WoundAnim>>().is_empty());
    }
}

/// A router app with one dest-targeted spell of this visual row, its kits and effect paths.
fn ground_app(
    spell_id: u32,
    speed: f32,
    stages: VisualStages,
    kits: HashMap<u32, VisualKit>,
    paths: HashMap<u32, String>,
) -> App {
    const VISUAL: u32 = 318;
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<CastEvent>()
        .add_message::<SpellGoTargets>()
        .add_message::<KitPush>()
        .add_message::<EmoteAnim>()
        .add_message::<WoundAnim>()
        .add_message::<SpellKitSound>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>()
        .add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>()
        .add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>()
        .add_message::<MissileSpawn>()
        .add_message::<super::MissileRelease>()
        .add_message::<super::DelayedAreaKit>()
        .add_message::<crate::units::entities::dest_fx::GroundBurst>()
        .add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables_with_paths(
        HashMap::from([(VISUAL, stages)]),
        kits,
        paths,
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            spell_id,
            SpellDisplay {
                visual: VISUAL,
                speed,
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(Update, route_cast_visuals);
    app
}

/// A Speed>0 GO with no hits but a ground point spawns one projectile at it, whose arrival rings
/// `SpellVisual` column 24's kit sound at the landing point.
#[test]
fn a_targetless_dest_go_spawns_a_ground_missile_whose_arrival_sounds_at_the_point() {
    const GROUND: u32 = 1543; // Flare's shape: speed>0, dest-targeted, empty hit list
    const AREA_KIT: u32 = 3270;
    const BOOM: u32 = 4100;
    let at = Vec3::new(11.0, 2.0, -3.0);
    let mut app = ground_app(
        GROUND,
        5.0,
        VisualStages {
            missile_gate: 1,
            impact_area_kit: AREA_KIT,
            ..Default::default()
        },
        HashMap::from([(
            AREA_KIT,
            VisualKit {
                sound: Some(BOOM),
                ..Default::default()
            },
        )]),
        HashMap::new(),
    );

    let caster = app.world_mut().spawn_empty().id();
    app.world_mut().write_message(SpellGoTargets {
        list: Vec::new(),
        target_mask: 0x40,
        src: None,
        src_deck: None,
        caster,
        spell_id: GROUND,
        hits: Vec::new(),
        misses: Vec::new(),
        dest: Some(at),
        dest_deck: None,
        points: Vec::new(),
        ammo: None,
        seq: 1,
        trajectory: None,
        reflected: 0,
        reflects: Vec::new(),
        caster_guid: 0,
        server_time: 0,
    });
    app.update();
    let spawns: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<MissileSpawn>>()
        .drain()
        .collect();
    assert_eq!(spawns.len(), 1, "one projectile at the point");
    assert_eq!(spawns[0].ground_aim, Some(at));
    assert!(spawns[0].targets.is_empty(), "no unit owns it");
    assert!(
        app.world_mut()
            .resource_mut::<Messages<crate::units::entities::dest_fx::GroundBurst>>()
            .drain()
            .next()
            .is_none(),
        "no instant area kit, no burst at GO: the impact area kit waits for the landing"
    );

    // The arrival the missile lane writes back.
    app.world_mut().write_message(CastEvent {
        entity: caster,
        spell_id: GROUND,
        kind: CastEventKind::GroundImpact {
            pos: at,
            deck: None,
        },
        cast_count: 0,
        seq: 2,
    });
    app.update();
    let sounds: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<SpellKitSound>>()
        .drain()
        .collect();
    assert!(
        matches!(
            sounds[..],
            [SpellKitSound::PlayAt { pos, kit_sound, by_model: false, .. }] if pos == at && kit_sound == BOOM
        ),
        "the area kit's sound, at the landing point: {sounds:?}"
    );
}

/// `SMSG_SPELL_GO` with a dest point plays column 23's kit there (`0x80ee85`): every effect model
/// once at the point and the sound there, missile or not.
#[test]
fn a_dest_go_plays_the_instant_area_kit_at_the_point() {
    const INSTANT_KIT: u32 = 1944;
    const SPARK: u32 = 4101;
    let at = Vec3::new(-4.0, 1.0, 9.0);
    let mut app = ground_app(
        2120,
        0.0,
        VisualStages {
            instant_area_kit: INSTANT_KIT,
            ..Default::default()
        },
        HashMap::from([(
            INSTANT_KIT,
            VisualKit {
                sound: Some(SPARK),
                // A base slot and a world effect: both land at the point.
                effect_slots: [None, None, Some(420), None, None, None, None, None, None],
                world_effect: Some(5721),
                ..Default::default()
            },
        )]),
        HashMap::from([
            (420, "Spells\\Flamestrike_Impact_Base.mdx".to_string()),
            (5721, "Spells\\Blizzard_Spawn.mdx".to_string()),
        ]),
    );
    let caster = app.world_mut().spawn_empty().id();
    app.world_mut().write_message(SpellGoTargets {
        list: Vec::new(),
        target_mask: 0x40,
        src: None,
        src_deck: None,
        caster,
        spell_id: 2120,
        hits: Vec::new(),
        misses: Vec::new(),
        dest: Some(at),
        dest_deck: None,
        points: Vec::new(),
        ammo: None,
        seq: 1,
        trajectory: None,
        reflected: 0,
        reflects: Vec::new(),
        caster_guid: 0,
        server_time: 0,
    });
    app.update();
    // The world effect is made ahead of the base one, so it carries the sound (`0x745230`).
    let bursts: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<crate::units::entities::dest_fx::GroundBurst>>()
        .drain()
        .map(|b| (b.path, b.pos, b.owner, b.looping, b.voice))
        .collect();
    // In the caster's effect list, for one pass (`0x745742`).
    let held = Some((caster, 2120));
    assert_eq!(
        bursts,
        [
            (
                "Spells\\Flamestrike_Impact_Base.mdx".to_string(),
                at,
                held,
                false,
                None
            ),
            (
                "Spells\\Blizzard_Spawn.mdx".to_string(),
                at,
                held,
                false,
                Some(SPARK)
            ),
        ]
    );
    let sounds: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<SpellKitSound>>()
        .drain()
        .collect();
    assert!(
        matches!(
            sounds[..],
            [SpellKitSound::PlayAt { pos, kit_sound, by_model: true, hold: None, .. }] if pos == at && kit_sound == SPARK
        ),
        "the kit sound at the point: {sounds:?}"
    );

    // On a transport the models ride it through the caster; the sound rings once at the place.
    let deck = app.world_mut().spawn_empty().id();
    let local = Vec3::new(2.0, 0.0, 1.0);
    app.world_mut().write_message(SpellGoTargets {
        list: Vec::new(),
        target_mask: 0x40,
        src: None,
        src_deck: None,
        caster,
        spell_id: 2120,
        hits: Vec::new(),
        misses: Vec::new(),
        dest: Some(at),
        dest_deck: Some((deck, local)),
        points: Vec::new(),
        ammo: None,
        seq: 2,
        trajectory: None,
        reflected: 0,
        reflects: Vec::new(),
        caster_guid: 0,
        server_time: 0,
    });
    app.update();
    let ride = Some(crate::game_world::transport::DeckRide {
        deck,
        local,
        source: caster,
    });
    let rides: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<crate::units::entities::dest_fx::GroundBurst>>()
        .drain()
        .map(|b| (b.pos, b.ride))
        .collect();
    assert_eq!(rides, [(at, ride), (at, ride)]);
}

/// A cast edge for a despawned unit neither panics the hold insert nor resurrects the unit, whether
/// it died in the wire drain applied before this chain, or `model_fade::apply_despawn_fade`,
/// unordered against it, queued the despawn first, which no queue-time check can see.
#[test]
fn a_despawned_subject_never_panics_the_router() {
    {
        let mut app = app();
        let unit = app.world_mut().spawn_empty().id();
        app.world_mut().entity_mut(unit).despawn();
        app.world_mut().write_message(cast_event(
            unit,
            SPELL,
            CastEventKind::Start { visuals: true },
        ));
        app.update(); // window 1: the unit is gone before the edge is read
        assert!(
            app.world().get_entity(unit).is_err(),
            "the hold write must not resurrect a dead subject"
        );
    }
    {
        // Window 2, the fade lane's shape: an ordering edge with no sync point, so both command
        // queues flush together and the despawn applies first.
        let mut app = app();
        let unit = app.world_mut().spawn_empty().id();
        app.add_systems(
            Update,
            (move |mut commands: Commands| {
                commands.entity(unit).try_despawn();
            })
            .before_ignore_deferred(route_cast_visuals),
        );
        app.world_mut().write_message(cast_event(
            unit,
            SPELL,
            CastEventKind::Start { visuals: true },
        ));
        app.update();
        assert!(
            app.world().get_entity(unit).is_err(),
            "the same-frame despawn wins; the hold write is dropped"
        );
    }
}

/// The `0x400` weapon-visual hold: a ranged spell's visual play inserts [`RangedHold`] on any
/// caster, and a non-ranged play clears it.
#[test]
fn ranged_visual_play_arms_the_any_caster_hold_and_a_non_ranged_play_clears_it() {
    let mut app = app();
    let unit = app.world_mut().spawn_empty().id();

    app.world_mut().write_message(cast_event(
        unit,
        RANGED_SPELL,
        CastEventKind::Go { ends_cast: true },
    ));
    app.update();
    assert!(
        app.world().entity(unit).get::<RangedHold>().is_some(),
        "a ranged GO's visual play sets the hold"
    );

    app.world_mut().write_message(cast_event(
        unit,
        SPELL,
        CastEventKind::Start { visuals: true },
    ));
    app.update();
    assert!(
        app.world().entity(unit).get::<RangedHold>().is_none(),
        "a non-ranged visual play clears the hold"
    );

    // A ranged START re-arms it too, but this chain's precast stage is empty, so the GO re-arms it.
    app.world_mut().write_message(cast_event(
        unit,
        RANGED_SPELL,
        CastEventKind::Go { ends_cast: true },
    ));
    app.update();
    assert!(
        app.world().entity(unit).get::<RangedHold>().is_some(),
        "the next ranged play re-arms"
    );
}

/// The mount poof, as the reference gives it: only the build leg allocates it, behind a test on the
/// new value, so a dismount is silent; any changed value puffs; and a unit streaming in already
/// mounted does not.
#[test]
fn the_mount_poof_puffs_on_the_build_leg_only() {
    use benilla_protocol::ObjectFields;

    /// `UNIT_FIELD_MOUNTDISPLAYID` (index 133).
    const FIELD_MOUNTDISPLAYID: u16 = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
    /// The shipped path of `SpellVisualEffectName` row 1185, the druid-morph cloud.
    const POOF: &str = "Spells\\DruidMorph_Impact_Base.mdx";
    const POOF_FX: u32 = 1185;
    /// The M2 attach the hardcoded-effect spawn stamps.
    const BASE_ATTACH: u16 = 0x13;

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>();
    app.add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>();
    app.insert_resource(SpellVisuals(
        SpellVisualCatalog::from_tables(HashMap::new(), HashMap::new()).with_hardcoded(
            "HARDCODED Mount Poof",
            POOF_FX,
            POOF,
        ),
    ));
    app.add_systems(Update, super::arm_mount_poof_fx);

    let fields = |v: u32| ObjectFields::from_pairs(&[(FIELD_MOUNTDISPLAYID, v)]);
    // Streams in already mounted: a create block is no edge.
    let unit = app
        .world_mut()
        .spawn(benilla_session::net::ObjectStore(
            fields(2404).into_created(benilla_protocol::messages::ObjectType::Unit),
        ))
        .id();
    app.update();
    let puffs = |app: &mut App| -> Vec<super::FxSlot> {
        let mut out = Vec::new();
        let world = app.world_mut();
        let mut msgs = world.resource_mut::<Messages<SpellKitFx>>();
        for m in msgs.drain() {
            if let SpellKitFx::Begin {
                entity, effects, ..
            } = m
            {
                assert_eq!(entity, unit);
                out.extend(effects);
            }
        }
        out
    };
    assert!(
        puffs(&mut app).is_empty(),
        "a rider that streams into view did not just mount"
    );

    // Dismount: the new value is 0, so the build leg is skipped.
    benilla_session::net::apply_fields_for_test(app.world_mut(), unit, fields(0));
    app.update();
    assert!(puffs(&mut app).is_empty(), "no poof on the way down");

    benilla_session::net::apply_fields_for_test(app.world_mut(), unit, fields(2404));
    app.update();
    assert_eq!(
        puffs(&mut app),
        vec![super::FxSlot {
            tag: BASE_ATTACH,
            effect: POOF_FX,
            path: POOF.to_string(),
            scale: 1.0,
            attach: None,
            own_alpha: false,
            kit_id: 0,
            kit_anim: None,
        }],
        "the build leg puffs the druid-morph cloud at the base attach"
    );

    benilla_session::net::apply_fields_for_test(app.world_mut(), unit, fields(2404));
    app.update();
    assert!(puffs(&mut app).is_empty(), "no re-puff while just riding");

    // A swap (N → N′) is a change: the reference rebuilds and puffs again.
    benilla_session::net::apply_fields_for_test(app.world_mut(), unit, fields(2405));
    app.update();
    assert_eq!(
        puffs(&mut app),
        vec![super::FxSlot {
            tag: BASE_ATTACH,
            effect: POOF_FX,
            path: POOF.to_string(),
            scale: 1.0,
            attach: None,
            own_alpha: false,
            kit_id: 0,
            kit_anim: None,
        }]
    );
}

/// A kit with a chain `CharProc` emits a `ChainProcPlay` from both dispatcher sites: the kit
/// player's tail (the cast release) and the channel poll, the only way a channelled beam is
/// reached.
#[test]
fn a_kit_with_a_chain_char_proc_asks_for_a_beam_from_both_dispatcher_sites() {
    use benilla_formats::{char_proc_type, CharProc};

    const BEAM_SPELL: u32 = 421; // Chain Lightning
    const BEAM_VISUAL: u32 = 36;
    const BEAM_CAST_KIT: u32 = 321;
    const BEAM_CHANNEL_KIT: u32 = 402;

    let mut app = app();
    // A cast kit with a type-12 proc and a channel kit with a type-0 one, in the shipped shape:
    // chain id 1, one strand, and the flag that splits cast (0) from channel (1).
    let mut visuals = HashMap::from([(
        BEAM_VISUAL,
        VisualStages {
            cast: BEAM_CAST_KIT,
            channel: BEAM_CHANNEL_KIT,
            ..Default::default()
        },
    )]);
    let mut kits = HashMap::new();
    for (kit, ty, flag) in [
        (BEAM_CAST_KIT, char_proc_type::CHAIN_CAST, 0.0),
        (BEAM_CHANNEL_KIT, char_proc_type::CHAIN_CHANNEL, 1.0),
    ] {
        kits.insert(
            kit,
            VisualKit {
                char_proc_slots: [
                    Some(CharProc {
                        ty,
                        params: [1.0, 1.0, flag, 0.0],
                    }),
                    None,
                    None,
                    None,
                ],
                ..Default::default()
            },
        );
    }
    // A beam-less kit, the control.
    kits.insert(PRECAST_KIT, VisualKit::default());
    visuals.insert(
        VISUAL,
        VisualStages {
            cast: PRECAST_KIT,
            ..Default::default()
        },
    );
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(visuals, kits)));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([
            (
                BEAM_SPELL,
                SpellDisplay {
                    visual: BEAM_VISUAL,
                    ..Default::default()
                },
            ),
            (
                SPELL,
                SpellDisplay {
                    visual: VISUAL,
                    ..Default::default()
                },
            ),
        ])),
        ..crate::frames::action::Spells::empty_for_tests()
    });

    let plays = |app: &mut App| -> Vec<(Entity, u32, bool)> {
        app.world_mut()
            .resource_mut::<Messages<super::ChainProcPlay>>()
            .drain()
            .map(|p| (p.entity, p.spell_id, p.proc.flag))
            .collect()
    };

    // Site 1, the cast release.
    let unit = app.world_mut().spawn_empty().id();
    app.world_mut().write_message(cast_event(
        unit,
        BEAM_SPELL,
        CastEventKind::Go { ends_cast: true },
    ));
    app.update();
    assert_eq!(
        plays(&mut app),
        vec![(unit, BEAM_SPELL, false)],
        "the cast kit's type-12 proc asks for a one-shot beam"
    );

    app.world_mut().write_message(cast_event(
        unit,
        SPELL,
        CastEventKind::Go { ends_cast: true },
    ));
    app.update();
    assert!(plays(&mut app).is_empty(), "a beam-less kit stays silent");

    // Site 2, the channel poll, on the rising edge of `UNIT_CHANNEL_SPELL`: the only play of a
    // channel kit.
    let channeller = app
        .world_mut()
        .spawn(benilla_session::net::ObjectStore(
            benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_CHANNEL_SPELL,
                BEAM_SPELL,
            )])
            .into_created(benilla_protocol::messages::ObjectType::Unit),
        ))
        .id();
    app.update();
    assert_eq!(
        plays(&mut app),
        vec![(channeller, BEAM_SPELL, true)],
        "the channel kit's type-0 proc asks for a persistent beam"
    );
}

// ── The shipped-table shooter ────────────────────────────────────────────────────────────────
//
// The tests above use bare units, for which `WeaponVisualSrc::caster` (a player's ranged weapon →
// its substitute visual) is always `None`. These run the shipped DBCs, a self-player and a real
// `item_template` row: one `CastEvent` in, the body's clip out.

/// Auto Shot, one `SMSG_SPELL_GO` per shot. Its shipped row: `Attributes` 0x50012 (`& 0x2` set),
/// `AttributesEx2` 0x20 (auto-repeat), Speed 40 and `SpellVisual1` 0, so every clip it plays comes
/// from the weapon's substitute visual through [`super::resolve_stages`]'s merge.
const AUTO_SHOT: u32 = 75;

/// A ranged weapon's vmangos `item_template` row; the display → `ItemDisplayInfo` col 10 →
/// `SpellVisual` → kit → anim chain is re-derived from the shipped DBCs by the test.
struct RealRanged {
    name: &'static str,
    entry: u32,
    display_id: u32,
    /// `ItemClass` 2 (weapon) and its subclass: 2 bow, 3 gun, 18 crossbow.
    class: u32,
    subclass: u32,
    /// The pull, from the weapon visual's precast kit: LoadBow 105 or LoadRifle 106.
    load_anim: u16,
    /// The release, from its cast kit: AttackBow 46 or AttackRifle 49.
    fire_anim: u16,
}

/// A bow (`item_template` 2504, display 8106 → visual 5 → kits 7/164 → 105/46).
const WORN_SHORTBOW: RealRanged = RealRanged {
    name: "Worn Shortbow",
    entry: 2504,
    display_id: 8106,
    class: 2,
    subclass: 2,
    load_anim: 105,
    fire_anim: 46,
};

/// A gun (`item_template` 2508, display 6606 → visual 224 → kits 161/167 → 106/49).
const OLD_BLUNDERBUSS: RealRanged = RealRanged {
    name: "Old Blunderbuss",
    entry: 2508,
    display_id: 6606,
    class: 2,
    subclass: 3,
    load_anim: 106,
    fire_anim: 49,
};

/// A crossbow (`item_template` 12651, display 22929 → visual 743 → kits 803/804 → 106/49):
/// crossbows share the rifle clips.
const BLACKCROW: RealRanged = RealRanged {
    name: "Blackcrow",
    entry: 12651,
    display_id: 22929,
    class: 2,
    subclass: 18,
    load_anim: 106,
    fire_anim: 49,
};

/// `PLAYER_VISIBLE_ITEM_18_ENTRYID`, the item entry in equipment slot 17, the ranged slot.
const VISIBLE_RANGED_ENTRY_FIELD: u16 =
    benilla_protocol::field::player_visible_item_entry_field(17);

/// Keeps the item layer's ask-once channel alive, so an unexpected `ItemQuery` (a template not
/// landed, which starves the weapon lookup) is observable.
#[derive(Resource)]
struct AskLog(crossbeam_channel::Receiver<benilla_session::net::ClientCommand>);

/// The cast router over the shipped tables, with a self-player wearing `weapon` in the ranged slot
/// and its template landed, as it is by the time anything shoots; `None` without an install.
fn real_shooter(weapon: &RealRanged) -> Option<(App, Entity)> {
    let data = benilla_formats::wow_data_or_skip!(None);
    let mut chain = benilla_formats::open_chain(&data).expect("open the install's MPQ chain");
    let visuals =
        benilla_formats::load_spell_visual_catalog(&mut chain).expect("SpellVisual/SpellVisualKit");
    let spells = benilla_formats::load_spell_catalog(&mut chain).expect("Spell.dbc");
    let displays =
        benilla_formats::load_item_display_catalog(&mut chain).expect("ItemDisplayInfo.dbc");

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<CastEvent>()
        .add_message::<SpellGoTargets>()
        .add_message::<KitPush>()
        .add_message::<EmoteAnim>()
        .add_message::<WoundAnim>()
        .add_message::<SpellKitSound>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>()
        .add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>()
        .add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>()
        .add_message::<MissileSpawn>()
        .add_message::<super::MissileRelease>()
        .add_message::<super::DelayedAreaKit>()
        .add_message::<crate::units::entities::dest_fx::GroundBurst>()
        .add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>();
    app.insert_resource(SpellVisuals(visuals));
    app.insert_resource(crate::frames::action::Spells {
        catalog: spells,
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.insert_resource(crate::units::entities::ItemDisplays::icons_for_tests(
        displays,
    ));

    let mut items = crate::items::Items::default();
    let mut template = crate::items::test_template(weapon.name);
    template.class = weapon.class;
    template.subclass = weapon.subclass;
    template.display_info_id = weapon.display_id;
    template.inventory_type = 15; // INVTYPE_RANGED, the real row's; unread by this chain
    items.insert_template(weapon.entry, Some(template));
    app.insert_resource(items);

    let (tx, rx) = crossbeam_channel::unbounded();
    app.insert_resource(benilla_session::net::NetCommands(tx));
    app.insert_resource(AskLog(rx));

    // Our own body, a player, with the weapon's entry in the visible-item field.
    let unit = app
        .world_mut()
        .spawn((
            benilla_session::net::SelfPlayer,
            benilla_session::net::NetEntity {
                kind: benilla_protocol::EntityKind::Player,
                display_id: Some(49), // HumanMale, which authors 46/49/105/106
                scale: 1.0,
            },
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                VISIBLE_RANGED_ENTRY_FIELD,
                weapon.entry,
            )])),
        ))
        .id();
    app.add_systems(Update, route_cast_visuals);
    Some((app, unit))
}

/// The one-shot clips this frame asked of `unit`'s body.
fn emote_anims(app: &mut App, unit: Entity) -> Vec<u16> {
    app.world_mut()
        .resource_mut::<Messages<EmoteAnim>>()
        .drain()
        .filter(|e| e.entity == unit)
        .map(|e| e.anim_id)
        .collect()
}

/// The entries the item layer asked the server for; any means the weapon lookup starved.
fn asked_entries(app: &App) -> Vec<u32> {
    app.world()
        .resource::<AskLog>()
        .0
        .try_iter()
        .filter_map(|c| match c {
            benilla_session::net::ClientCommand::ItemQuery { entry, .. } => Some(entry),
            _ => None,
        })
        .collect()
}

/// Auto Shot's GO with a bow equipped reaches the body as AttackBow (46): slot 17's template →
/// display 8106 → `ItemDisplayInfo` col 10 (visual 5) → the merge → cast kit 164 → anim 46.
#[test]
fn a_real_bow_shooters_auto_shot_go_plays_attackbow() {
    let Some((mut app, unit)) = real_shooter(&WORN_SHORTBOW) else {
        return;
    };
    app.world_mut().write_message(cast_event(
        unit,
        AUTO_SHOT,
        CastEventKind::Go { ends_cast: true },
    ));
    app.update();
    assert_eq!(
        emote_anims(&mut app, unit),
        vec![WORN_SHORTBOW.fire_anim],
        "Auto Shot's GO plays the bow's release clip (asked the server for {:?})",
        asked_entries(&app)
    );
    assert!(
        asked_entries(&app).is_empty(),
        "the weapon template was already landed — no ask-once miss starved the lookup"
    );
}

/// A gun and a crossbow take the same road to AttackRifle (49), through visuals 224 and 743.
#[test]
fn a_real_gun_or_crossbow_shooters_auto_shot_go_plays_attackrifle() {
    for weapon in [&OLD_BLUNDERBUSS, &BLACKCROW] {
        let Some((mut app, unit)) = real_shooter(weapon) else {
            return;
        };
        app.world_mut().write_message(cast_event(
            unit,
            AUTO_SHOT,
            CastEventKind::Go { ends_cast: true },
        ));
        app.update();
        assert_eq!(
            emote_anims(&mut app, unit),
            vec![weapon.fire_anim],
            "{}'s Auto Shot GO plays its release clip",
            weapon.name
        );
    }
}

/// Auto Shot's START, once per auto-repeat activation, arms the LoadBow (105) pull as the cast
/// hold, with [`RangedHold`]; the GO releases it and fires.
#[test]
fn a_real_bow_shooters_auto_shot_start_arms_the_loadbow_hold() {
    let Some((mut app, unit)) = real_shooter(&WORN_SHORTBOW) else {
        return;
    };
    app.world_mut().write_message(cast_event(
        unit,
        AUTO_SHOT,
        CastEventKind::Start { visuals: true },
    ));
    app.update();
    let held = app.world().entity(unit).get::<CastHold>();
    assert_eq!(
        held.map(|h| (h.anim_id, h.spell_id, h.ranged)),
        Some((WORN_SHORTBOW.load_anim, AUTO_SHOT, true)),
        "START arms the bow's pull as the cast hold"
    );
    assert!(
        app.world().entity(unit).get::<RangedHold>().is_some(),
        "…and the any-caster `0x400` weapon-visual hold"
    );
    app.world_mut().write_message(cast_event(
        unit,
        AUTO_SHOT,
        CastEventKind::Go { ends_cast: true },
    ));
    app.update();
    assert!(
        app.world().entity(unit).get::<CastHold>().is_none(),
        "the GO releases the pull"
    );
    assert_eq!(
        emote_anims(&mut app, unit),
        vec![WORN_SHORTBOW.fire_anim],
        "…and plays the release"
    );
}

/// The control: with the ranged slot empty Auto Shot resolves no clip, having no visual of its own.
#[test]
fn a_shooter_with_no_ranged_weapon_resolves_no_clip_at_all() {
    let Some((mut app, unit)) = real_shooter(&WORN_SHORTBOW) else {
        return;
    };
    // Slot 17 empty, as the wire says it.
    benilla_session::net::apply_fields_for_test(
        app.world_mut(),
        unit,
        benilla_protocol::ObjectFields::from_pairs(&[(VISIBLE_RANGED_ENTRY_FIELD, 0)])
            .into_created(benilla_protocol::messages::ObjectType::Unit),
    );
    app.world_mut().write_message(cast_event(
        unit,
        AUTO_SHOT,
        CastEventKind::Start { visuals: true },
    ));
    app.world_mut().write_message(cast_event(
        unit,
        AUTO_SHOT,
        CastEventKind::Go { ends_cast: true },
    ));
    app.update();
    assert!(
        emote_anims(&mut app, unit).is_empty(),
        "no weapon, no substitute visual, no clip"
    );
    assert!(
        app.world().entity(unit).get::<CastHold>().is_none(),
        "and no pull to hold"
    );
}

/// An instant hit plays the impact kits alone (`0x801f10`): Charge (22911) plays Knockdown (121)
/// from impact kit 348, and state kit 349's Stun (14) is neither a second play nor a recompute; it
/// comes with the aura's own state kit.
#[test]
fn an_instant_hit_plays_its_impact_kit_and_no_state_kit() {
    const CHARGE: u32 = 22911;
    const CHARGE_VISUAL: u32 = 3783;
    const IMPACT_KIT: u32 = 348;
    const STATE_KIT: u32 = 349;
    const KNOCKDOWN: u16 = 121;
    const STUN: u16 = 14;

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<CastEvent>()
        .add_message::<SpellGoTargets>()
        .add_message::<KitPush>()
        .add_message::<EmoteAnim>()
        .add_message::<WoundAnim>()
        .add_message::<SpellKitSound>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>()
        .add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>()
        .add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>()
        .add_message::<MissileSpawn>()
        .add_message::<super::MissileRelease>()
        .add_message::<super::DelayedAreaKit>()
        .add_message::<crate::units::entities::dest_fx::GroundBurst>()
        .add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(
            CHARGE_VISUAL,
            VisualStages {
                impact: IMPACT_KIT,
                state: STATE_KIT,
                ..Default::default()
            },
        )]),
        HashMap::from([
            (
                IMPACT_KIT,
                VisualKit {
                    anim_id: Some(KNOCKDOWN),
                    ..Default::default()
                },
            ),
            (
                STATE_KIT,
                VisualKit {
                    anim_id: Some(STUN),
                    ..Default::default()
                },
            ),
        ]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            CHARGE,
            SpellDisplay {
                visual: CHARGE_VISUAL,
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(Update, route_cast_visuals);

    let caster = app.world_mut().spawn_empty().id();
    let victim = struck_unit(app.world_mut(), 1, &[(0, CHARGE, 1)]);
    app.world_mut().write_message(cast_event(
        caster,
        CHARGE,
        CastEventKind::Go { ends_cast: true },
    ));
    app.world_mut().write_message(SpellGoTargets {
        list: Vec::new(),
        target_mask: 0x2,
        src: None,
        src_deck: None,
        caster,
        spell_id: CHARGE,
        hits: vec![victim],
        misses: Vec::new(),
        dest: None,
        dest_deck: None,
        points: Vec::new(),
        ammo: None,
        seq: 1,
        trajectory: None,
        reflected: 0,
        reflects: Vec::new(),
        caster_guid: 0,
        server_time: 0,
    });
    app.update();

    let plays: Vec<(Entity, u16)> = app
        .world_mut()
        .resource_mut::<Messages<EmoteAnim>>()
        .drain()
        .map(|e| (e.entity, e.anim_id))
        .collect();
    assert_eq!(
        plays,
        vec![(victim, KNOCKDOWN)],
        "the impact kit plays; the state kit must not add a second one-shot"
    );
    let recomputes: Vec<(Entity, u16)> = app
        .world_mut()
        .resource_mut::<Messages<super::BaseAnimRecompute>>()
        .drain()
        .map(|r| (r.entity, r.anim_id))
        .collect();
    assert!(
        recomputes.is_empty(),
        "no state kit plays at the instant hit, not even its Stun ({STUN}) compare"
    );
}

/// A unit at `health` holding `auras` as `(slot, spell, flags)`.
fn struck_unit(world: &mut World, health: u32, auras: &[(u8, u32, u8)]) -> Entity {
    use benilla_protocol::field::FIELD_UNIT_HEALTH;
    let store = benilla_protocol::ObjectFields::from_pairs(&[(FIELD_UNIT_HEALTH, health)])
        .into_created(benilla_protocol::messages::ObjectType::Unit);
    world
        .spawn((
            benilla_session::net::ObjectStore(store),
            crate::units::unit_auras::UnitAuras::of(0, auras),
        ))
        .id()
}

/// An anim-only state kit still arms, and its add edge owes a recompute: 15 shipped state kits are
/// anim-only (`benilla-extract kitanim`), kit 586's Stun (14) among them.
#[test]
fn an_anim_only_state_kit_still_arms_on_the_aura_add_edge() {
    const SPELL: u32 = 6902; // Sneezing Fit
    const VISUAL: u32 = 517;
    const STATE_KIT: u32 = 586; // anim 14, no effect slot, no sound, no CharProc
    const STUN: u16 = 14;

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>()
        .add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<SpellKitSound>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(
            VISUAL,
            VisualStages {
                state: STATE_KIT,
                ..Default::default()
            },
        )]),
        HashMap::from([(
            STATE_KIT,
            VisualKit {
                anim_id: Some(STUN),
                ..Default::default()
            },
        )]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            SPELL,
            SpellDisplay {
                visual: VISUAL,
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(Update, super::arm_aura_state_fx);

    let unit = app
        .world_mut()
        .spawn(crate::units::unit_auras::aura_unit_for_test(&[SPELL]))
        .id();
    app.update();

    let recomputes: Vec<(Entity, u16)> = app
        .world_mut()
        .resource_mut::<Messages<super::BaseAnimRecompute>>()
        .drain()
        .map(|r| (r.entity, r.anim_id))
        .collect();
    assert_eq!(
        recomputes,
        vec![(unit, STUN)],
        "an anim-only state kit is not nothing — its ADD edge owes a recompute"
    );
}

/// A stealth-detection aura's state kit arms only while our own `PLAYER_FIELD_BYTES2` byte 3
/// carries the stealth vision (`0x724979`), and gaining or losing it re-arms or reaps the kit on
/// a unit whose auras did not change (`0x727a70`).
#[test]
fn a_detection_aura_s_state_kit_follows_our_own_aura_vision() {
    const SPELL: u32 = 1;
    const VISUAL: u32 = 2;
    const STATE_KIT: u32 = 3;
    const ANIM: u16 = 14;
    const MOD_STEALTH_DETECT: u32 = 17;

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>()
        .add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<SpellKitSound>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(
            VISUAL,
            VisualStages {
                state: STATE_KIT,
                ..Default::default()
            },
        )]),
        HashMap::from([(
            STATE_KIT,
            VisualKit {
                anim_id: Some(ANIM),
                ..Default::default()
            },
        )]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            SPELL,
            SpellDisplay {
                visual: VISUAL,
                effect_apply_aura: [MOD_STEALTH_DETECT, 0, 0],
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(Update, super::arm_aura_state_fx);

    let vision = |byte3: u32| {
        benilla_session::net::ObjectStore(benilla_protocol::messages::ObjectFields::from_pairs(&[
            (
                benilla_protocol::field::FIELD_PLAYER_FIELD_BYTES2,
                byte3 << 24,
            ),
        ]))
    };
    let me = app
        .world_mut()
        .spawn((benilla_session::net::SelfPlayer, vision(0)))
        .id();
    let guard = app
        .world_mut()
        .spawn(crate::units::unit_auras::aura_unit_for_test(&[SPELL]))
        .id();
    let step = |app: &mut App| {
        app.update();
        let armed: Vec<Entity> = app
            .world_mut()
            .resource_mut::<Messages<super::BaseAnimRecompute>>()
            .drain()
            .map(|r| r.entity)
            .collect();
        let reaped: Vec<Entity> = app
            .world_mut()
            .resource_mut::<Messages<crate::spell::aura_visual::AuraProc>>()
            .drain()
            .filter_map(|p| match p {
                crate::spell::aura_visual::AuraProc::Reap { entity, .. } => Some(entity),
                _ => None,
            })
            .collect();
        (armed, reaped)
    };

    assert_eq!(
        step(&mut app),
        (vec![], vec![]),
        "hidden without stealth vision"
    );
    app.world_mut().entity_mut(me).insert(vision(0x20));
    assert_eq!(
        step(&mut app),
        (vec![guard], vec![]),
        "shown once we see stealth"
    );
    app.world_mut().entity_mut(me).insert(vision(0x40));
    assert_eq!(
        step(&mut app),
        (vec![], vec![guard]),
        "reaped when the vision goes"
    );
}

/// `SMSG_ACHIEVEMENT_EARNED`'s effect gates (`0x5b30c5`-`0x5b30d3`): silent, an unknown row, and a
/// row with flag `0x4` each skip it.
#[test]
fn the_earn_effect_plays_only_for_a_loud_known_row_without_flag_4() {
    use benilla_ui::script::{AchievementDb, AchievementRow};
    let row = |id, flags| AchievementRow {
        id,
        flags,
        ..Default::default()
    };
    let db = AchievementDb::new(vec![row(6, 0), row(7, 0x4)], Vec::new(), Vec::new());
    assert!(super::earn_effect_plays(Some(&db), 6, false));
    assert!(!super::earn_effect_plays(Some(&db), 6, true), "silent");
    assert!(!super::earn_effect_plays(Some(&db), 7, false), "flag 0x4");
    assert!(
        !super::earn_effect_plays(Some(&db), 99, false),
        "unknown row"
    );
    assert!(!super::earn_effect_plays(None, 6, false), "no tables");
}

/// Any player's earn arms the one-shot at attachment `0x13` on that player's entity.
#[test]
fn an_earn_arms_the_achievement_base_on_the_earning_player() {
    use benilla_protocol::messages::AchievementEarned;
    use benilla_ui::script::{AchievementDb, AchievementRow};
    const FX: u32 = 4000;
    const PATH: &str = "Spells/AchievementBase.mdx";
    let mut app = App::new();
    app.add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>();
    app.insert_resource(SpellVisuals(
        SpellVisualCatalog::from_tables(HashMap::new(), HashMap::new()).with_hardcoded(
            "HARDCODED Achievement Base",
            FX,
            PATH,
        ),
    ));
    let db = AchievementDb::new(
        vec![AchievementRow {
            id: 6,
            ..Default::default()
        }],
        Vec::new(),
        Vec::new(),
    );
    app.insert_resource(crate::frames::achievement::Achievements(
        std::sync::Arc::new(db),
    ));
    let unit = app.world_mut().spawn_empty().id();
    let mut index = benilla_session::net::GuidIndex::default();
    index.0.insert(0x55, unit);
    app.insert_resource(index);
    let earn = |silent| {
        benilla_protocol::SessionEvent::AchievementEarned(AchievementEarned {
            player: 0x55,
            achievement: 6,
            date: 0,
            silent,
        })
    };
    let world = app.world_mut();
    world
        .run_system_cached_with(super::super::net::on_achievement_earned, earn(true))
        .unwrap();
    world
        .run_system_cached_with(super::super::net::on_achievement_earned, earn(false))
        .unwrap();
    let mut msgs = world.resource_mut::<Messages<SpellKitFx>>();
    let begins: Vec<_> = msgs
        .drain()
        .filter_map(|m| match m {
            SpellKitFx::Begin {
                entity, effects, ..
            } => Some((entity, effects)),
            _ => None,
        })
        .collect();
    assert_eq!(begins.len(), 1, "the silent earn plays nothing");
    assert_eq!(begins[0].0, unit);
    assert_eq!(begins[0].1[0].tag, 0x13);
    assert_eq!(begins[0].1[0].effect, FX);
}

/// Column 24 at `SMSG_SPELL_GO` (`0x80ef23`): played at the dest point at Speed 0, deferred to the
/// would-be landing at Speed > 0 with no `HasMissile`, left to the landing with one, and never for
/// a row whose kits draw a beam.
#[test]
fn a_dest_go_plays_the_impact_area_kit_unless_a_missile_or_a_beam_carries_it() {
    const AREA_KIT: u32 = 3270;
    const BEAM_KIT: u32 = 3271;
    const BOOM: u32 = 4100;
    const RING: u32 = 5721;
    let at = Vec3::new(3.0, 0.0, 4.0);
    let kits = || {
        HashMap::from([
            (
                AREA_KIT,
                VisualKit {
                    sound: Some(BOOM),
                    world_effect: Some(RING),
                    ..Default::default()
                },
            ),
            (
                BEAM_KIT,
                VisualKit {
                    char_proc_slots: [
                        Some(benilla_formats::CharProc {
                            ty: benilla_formats::char_proc_type::CHAIN_CAST,
                            params: [743.0, 0.0, 0.0, 0.0],
                        }),
                        None,
                        None,
                        None,
                    ],
                    ..Default::default()
                },
            ),
        ])
    };
    let go = |app: &mut App| {
        let caster = app.world_mut().spawn(GlobalTransform::default()).id();
        app.world_mut().write_message(SpellGoTargets {
            list: Vec::new(),
            target_mask: 0x40,
            src: None,
            src_deck: None,
            caster,
            spell_id: 1,
            hits: Vec::new(),
            misses: Vec::new(),
            dest: Some(at),
            dest_deck: None,
            points: Vec::new(),
            ammo: None,
            seq: 1,
            trajectory: None,
            reflected: 0,
            reflects: Vec::new(),
            caster_guid: 0,
            server_time: 0,
        });
        app.update();
        caster
    };
    let booms = |app: &mut App| -> usize {
        app.world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter(|s| {
                matches!(s, SpellKitSound::PlayAt { pos, kit_sound, .. } if *pos == at && *kit_sound == BOOM)
            })
            .count()
    };
    let delayed = |app: &mut App| -> Vec<super::DelayedAreaKit> {
        app.world_mut()
            .resource_mut::<Messages<super::DelayedAreaKit>>()
            .drain()
            .collect()
    };
    let area = VisualStages {
        impact_area_kit: AREA_KIT,
        ..Default::default()
    };

    let paths = HashMap::from([(RING, "Spells\\Ring.mdx".to_string())]);
    let mut app = ground_app(1, 0.0, area, kits(), paths);
    let caster = go(&mut app);
    assert_eq!(booms(&mut app), 1, "Speed 0 plays it at GO");
    let owners: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<crate::units::entities::dest_fx::GroundBurst>>()
        .drain()
        .map(|b| (b.owner, b.looping))
        .collect();
    assert_eq!(owners, [(Some((caster, 1)), false)], "the caster's own");

    let beam_row = VisualStages {
        cast: BEAM_KIT,
        ..area
    };
    let mut app = ground_app(1, 0.0, beam_row, kits(), HashMap::new());
    go(&mut app);
    assert_eq!(booms(&mut app), 0, "a beam row skips it (0x800bf0)");

    let mut app = ground_app(1, 8.0, area, kits(), HashMap::new());
    let caster = go(&mut app);
    assert_eq!(booms(&mut app), 0, "Speed > 0 defers it");
    assert_eq!(
        delayed(&mut app),
        [super::DelayedAreaKit {
            kit_id: AREA_KIT,
            pos: at,
            wait: super::AreaKitWait::Flight {
                caster,
                speed: 8.0,
                to: at
            },
            deck: None,
            spell_id: 1,
            source: Some((caster, 1)),
        }]
    );

    let missile_row = VisualStages {
        missile_gate: 1,
        ..area
    };
    let mut app = ground_app(1, 8.0, missile_row, kits(), HashMap::new());
    go(&mut app);
    assert_eq!(booms(&mut app), 0, "HasMissile leaves it to the landing");
    assert!(delayed(&mut app).is_empty());
}

/// The deferred area kit waits distance / speed from the caster, and plays at once without one.
#[test]
fn a_delayed_area_kit_waits_the_missile_flight() {
    assert_eq!(
        super::area_kit_delay(Some(Vec3::ZERO), Vec3::new(3.0, 0.0, 4.0), 10.0),
        0.5
    );
    assert_eq!(super::area_kit_delay(None, Vec3::ONE, 10.0), 0.0);
}

/// Each extra point takes the instant area kit and, with no missile to carry it, the impact area
/// kit, as the dest does; at Speed > 0 every one waits for the last point's flight and a
/// transport's point plays on its transport (`0x80f1cc`, `0x80e978`).
#[test]
fn a_go_plays_the_area_kits_at_each_extra_point() {
    const INSTANT_KIT: u32 = 1944;
    const AREA_KIT: u32 = 3270;
    const SPARK: u32 = 4101;
    const BOOM: u32 = 4100;
    let dest = Vec3::new(3.0, 0.0, 4.0);
    let (p, local, on_deck) = (
        Vec3::new(6.0, 0.0, 8.0),
        Vec3::new(1.0, 0.0, 0.0),
        Vec3::new(1.0, 0.0, 30.0),
    );
    let stages = VisualStages {
        instant_area_kit: INSTANT_KIT,
        impact_area_kit: AREA_KIT,
        ..Default::default()
    };
    let kits = || {
        HashMap::from([
            (
                INSTANT_KIT,
                VisualKit {
                    sound: Some(SPARK),
                    ..Default::default()
                },
            ),
            (
                AREA_KIT,
                VisualKit {
                    sound: Some(BOOM),
                    ..Default::default()
                },
            ),
        ])
    };
    let go = |app: &mut App| {
        let caster = app.world_mut().spawn(GlobalTransform::default()).id();
        let deck = app.world_mut().spawn_empty().id();
        let point = |at, deck, world| crate::units::entities::DeckPoint { at, deck, world };
        app.world_mut().write_message(SpellGoTargets {
            list: Vec::new(),
            target_mask: 0x80040,
            src: None,
            src_deck: None,
            caster,
            spell_id: 1,
            hits: Vec::new(),
            misses: Vec::new(),
            dest: Some(dest),
            dest_deck: None,
            points: vec![point(p, None, p), point(local, Some(deck), on_deck)],
            ammo: None,
            seq: 1,
            trajectory: None,
            reflected: 0,
            reflects: Vec::new(),
            caster_guid: 0,
            server_time: 0,
        });
        app.update();
        (caster, deck)
    };
    let sounds = |app: &mut App| -> Vec<(u32, Vec3)> {
        app.world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter_map(|s| match s {
                SpellKitSound::PlayAt { pos, kit_sound, .. } => Some((kit_sound, pos)),
                _ => None,
            })
            .collect()
    };

    let mut app = ground_app(1, 0.0, stages, kits(), HashMap::new());
    go(&mut app);
    assert_eq!(
        sounds(&mut app),
        vec![
            (SPARK, dest),
            (BOOM, dest),
            (SPARK, p),
            (BOOM, p),
            (SPARK, on_deck),
            (BOOM, on_deck),
        ]
    );

    let mut app = ground_app(1, 8.0, stages, kits(), HashMap::new());
    let (caster, deck) = go(&mut app);
    assert_eq!(
        sounds(&mut app),
        vec![(SPARK, dest), (SPARK, p), (SPARK, on_deck)]
    );
    let wait = super::AreaKitWait::Flight {
        caster,
        speed: 8.0,
        to: on_deck,
    };
    let delayed: Vec<super::DelayedAreaKit> = app
        .world_mut()
        .resource_mut::<Messages<super::DelayedAreaKit>>()
        .drain()
        .collect();
    let kit = |pos, deck| super::DelayedAreaKit {
        kit_id: AREA_KIT,
        pos,
        wait,
        deck,
        spell_id: 1,
        source: Some((caster, 1)),
    };
    assert_eq!(
        delayed,
        vec![
            kit(dest, None),
            kit(p, None),
            kit(on_deck, Some((deck, local)))
        ]
    );
}

/// A delayed area kit on a transport plays where the transport is when it comes due, and at its
/// place at the GO once the transport is gone.
#[test]
fn a_delayed_area_kit_on_a_transport_plays_where_it_has_moved() {
    const AREA_KIT: u32 = 3270;
    const BOOM: u32 = 4100;
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .add_message::<super::DelayedAreaKit>()
        .add_message::<SpellKitSound>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::entities::dest_fx::GroundBurst>()
        .insert_resource(SpellVisuals(SpellVisualCatalog::from_tables_with_paths(
            HashMap::new(),
            HashMap::from([(
                AREA_KIT,
                VisualKit {
                    sound: Some(BOOM),
                    world_effect: Some(5721),
                    ..Default::default()
                },
            )]),
            HashMap::from([(5721, "Spells\\Ring.mdx".to_string())]),
        )))
        .add_systems(Update, super::play_delayed_area_kits);
    let deck = app
        .world_mut()
        .spawn(GlobalTransform::from_xyz(0.0, 0.0, 50.0))
        .id();
    let local = Vec3::new(2.0, 0.0, 0.0);
    let at_go = Vec3::new(2.0, 0.0, 10.0);
    for deck in [Some((deck, local)), Some((Entity::PLACEHOLDER, local))] {
        app.world_mut().write_message(super::DelayedAreaKit {
            kit_id: AREA_KIT,
            pos: at_go,
            wait: super::AreaKitWait::Secs(0.0),
            deck,
            spell_id: 0,
            source: None,
        });
    }
    app.update();
    let played: Vec<Vec3> = app
        .world_mut()
        .resource_mut::<Messages<SpellKitSound>>()
        .drain()
        .filter_map(|s| match s {
            SpellKitSound::PlayAt { pos, .. } => Some(pos),
            _ => None,
        })
        .collect();
    assert_eq!(played, vec![Vec3::new(2.0, 0.0, 50.0), at_go]);
}

/// A delayed area kit's models are in the effect list of the unit that holds it, a no-caster
/// cast's in none; an impact kit at a point is in its target's.
#[test]
fn a_point_kits_models_belong_to_the_unit_that_plays_it() {
    const KIT: u32 = 3270;
    const EFFECT: u32 = 420;
    const SPELL: u32 = 2120;
    type Owned = (Option<(Entity, u32)>, u32, bool);
    let owners = |app: &mut App| -> Vec<Owned> {
        app.world_mut()
            .resource_mut::<Messages<crate::units::entities::dest_fx::GroundBurst>>()
            .drain()
            .map(|b| (b.owner, b.kit_id, b.looping))
            .collect()
    };
    let stages = VisualStages {
        impact: KIT,
        ..Default::default()
    };
    let kits = HashMap::from([(
        KIT,
        VisualKit {
            id: KIT,
            effect_slots: [None, None, Some(EFFECT), None, None, None, None, None, None],
            ..Default::default()
        },
    )]);
    let paths = HashMap::from([(EFFECT, "Spells\\Base.mdx".to_string())]);
    let mut app = ground_app(SPELL, 5.0, stages, kits, paths);
    app.add_systems(Update, super::play_delayed_area_kits);
    let (caster, target) = (
        app.world_mut().spawn_empty().id(),
        app.world_mut().spawn_empty().id(),
    );
    for source in [Some((caster, SPELL)), None] {
        app.world_mut().write_message(super::DelayedAreaKit {
            kit_id: KIT,
            pos: Vec3::ZERO,
            wait: super::AreaKitWait::Secs(0.0),
            deck: None,
            spell_id: SPELL,
            source,
        });
    }
    app.update();
    assert_eq!(
        owners(&mut app),
        [(Some((caster, SPELL)), KIT, false), (None, KIT, false)]
    );

    app.world_mut().write_message(cast_event(
        target,
        SPELL,
        CastEventKind::Impact {
            on_caster: false,
            at: Some(Vec3::ONE),
            caster,
        },
    ));
    app.update();
    assert_eq!(owners(&mut app), [(Some((target, SPELL)), KIT, false)]);
}

/// The beam test reads the cast, impact, state, channel and the two impact-kit columns, never
/// precast or state-done, and keys on a type-0 or type-12 slot whatever its params (`0x7fe470`).
#[test]
fn has_chain_effect_asks_six_stage_kits() {
    let beam = VisualKit {
        char_proc_slots: [
            None,
            Some(benilla_formats::CharProc {
                ty: benilla_formats::char_proc_type::CHAIN_CHANNEL,
                params: [0.0; 4],
            }),
            None,
            None,
        ],
        ..Default::default()
    };
    let cat = SpellVisualCatalog::from_tables(HashMap::new(), HashMap::from([(7, beam)]));
    let row = |f: fn(&mut VisualStages)| {
        let mut s = VisualStages::default();
        f(&mut s);
        cat.has_chain_effect(&s)
    };
    assert!(row(|s| s.cast = 7));
    assert!(row(|s| s.impact = 7));
    assert!(row(|s| s.state = 7));
    assert!(row(|s| s.channel = 7));
    assert!(row(|s| s.caster_impact = 7));
    assert!(row(|s| s.target_impact = 7));
    assert!(!row(|s| s.precast = 7));
    assert!(!row(|s| s.state_done = 7));
}

/// `0x70d0f1`: object scale times model height times 1.15, clamped to 1..5.
#[test]
fn the_go_loot_sparkle_scales_to_its_object() {
    assert!((super::go_loot_fx_scale(1.0, 2.0) - 2.3).abs() < 1e-6);
    assert_eq!(super::go_loot_fx_scale(1.0, 0.2), 1.0, "floor 1");
    assert_eq!(super::go_loot_fx_scale(2.0, 10.0), 5.0, "ceiling 5");
    assert_eq!(super::go_loot_fx_scale(1.0, f32::NAN), 1.0);
}

/// The GameObject sparkle arms on a flip of `GAMEOBJECT_DYNAMIC` bit `0x08` once the model has
/// loaded, re-arms at model load, ignores other bits and reaps with the bit.
#[test]
fn a_go_loot_sparkle_follows_dynamic_bit_8_and_the_model_load() {
    use benilla_protocol::field::FIELD_GAMEOBJECT_DYNAMIC;
    use benilla_protocol::messages::ObjectType;
    use benilla_protocol::ObjectFields;
    const LOOT_FX: u32 = 14;
    const LOOT: &str = "Particles\\LootFX.mdl";
    assert!(super::go_sparkle_edge(0, 0x8));
    assert!(!super::go_sparkle_edge(0x8, 0x9));

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<SpellKitFx>()
        .add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>();
    app.insert_resource(SpellVisuals(
        SpellVisualCatalog::from_tables(HashMap::new(), HashMap::new()).with_hardcoded(
            "HARDCODED Loot Art",
            LOOT_FX,
            LOOT,
        ),
    ));
    app.add_systems(Update, super::arm_go_loot_fx);
    let dyn_flags = |v: u32| ObjectFields::from_pairs(&[(FIELD_GAMEOBJECT_DYNAMIC, v)]);
    let go = app
        .world_mut()
        .spawn((
            benilla_session::net::ObjectStore(dyn_flags(0).into_created(ObjectType::GameObject)),
            benilla_session::net::NetEntity {
                kind: benilla_protocol::EntityKind::GameObject,
                display_id: Some(1),
                scale: 1.0,
            },
            benilla_session::net::Guid(0xF110_0000_0000_0001),
        ))
        .id();
    app.update();
    let drain = |app: &mut App| -> Vec<SpellKitFx> {
        app.world_mut()
            .resource_mut::<Messages<SpellKitFx>>()
            .drain()
            .collect()
    };
    drain(&mut app);

    benilla_session::net::apply_fields_for_test(app.world_mut(), go, dyn_flags(0x8));
    app.update();
    assert!(drain(&mut app).is_empty(), "no model yet (0x70d0af)");

    // The model loads: its bbox Z extent of 2 yards sizes the sparkle.
    app.world_mut()
        .entity_mut(go)
        .insert(crate::units::entities::OverheadFallback(2.0));
    app.update();
    let armed = drain(&mut app);
    match &armed[..] {
        [SpellKitFx::Begin {
            entity, effects, ..
        }] => {
            assert_eq!(*entity, go);
            assert_eq!(effects.len(), 1);
            assert_eq!((effects[0].tag, effects[0].effect), (0x13, LOOT_FX));
            assert!((effects[0].scale - 2.3).abs() < 1e-6);
        }
        other => panic!("one sparkle arms at model load, got {}", other.len()),
    }

    benilla_session::net::apply_fields_for_test(app.world_mut(), go, dyn_flags(0x9));
    app.update();
    assert!(drain(&mut app).is_empty(), "bit 0x08 did not flip");

    benilla_session::net::apply_fields_for_test(app.world_mut(), go, dyn_flags(0x1));
    app.update();
    assert!(
        matches!(drain(&mut app)[..], [SpellKitFx::Reap { entity, .. }] if entity == go),
        "the falling edge reaps"
    );
}

/// The tracking sparkle's use check (`0x6dca90`) takes a GameObject's creator's reaction ahead of
/// its own faction's (`0x70edd0`).
#[test]
fn a_tracked_go_sparkle_takes_its_creators_reaction() {
    use crate::spell::targeting::corpse_fixture as cfx;
    use benilla_formats::{LockCatalog, LockSlot, LOCK_KEY_SKILL, MAX_LOCK_SLOTS};
    use benilla_protocol::field::{
        FIELD_GAMEOBJECT_BYTES_1, FIELD_GAMEOBJECT_CREATED_BY, FIELD_GAMEOBJECT_FACTION,
        FIELD_OBJECT_TYPE, FIELD_PLAYER_TRACK_RESOURCES, FIELD_UNIT_FACTIONTEMPLATE,
        FIELD_UNIT_HEALTH,
    };
    use benilla_protocol::ObjectFields;
    const CHEST: u64 = 0xF110_0000_0000_0001;
    const CREATOR: u64 = 30;
    let store =
        |pairs: &[(u16, u32)]| benilla_session::net::ObjectStore(ObjectFields::from_pairs(pairs));
    for (creator_template, sparkles) in [(Some(2), false), (Some(1), true), (None, true)] {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.add_message::<SpellKitFx>()
            .add_message::<benilla_session::net::FieldChanged>();
        app.insert_resource(SpellVisuals(
            SpellVisualCatalog::from_tables(HashMap::new(), HashMap::new()).with_hardcoded(
                "HARDCODED Loot Art",
                14,
                "Particles\\LootFX.mdl",
            ),
        ));
        // Lock 38 asks `LockType` 3, the bit 2 our tracking mask carries.
        let mut slots = [LockSlot::default(); MAX_LOCK_SLOTS];
        slots[0] = LockSlot {
            key_type: LOCK_KEY_SKILL,
            index: 3,
            skill: 0,
            action: 0,
        };
        app.insert_resource(crate::game_world::go_templates::Locks(
            LockCatalog::from_rows([(38, slots)]),
        ));
        let mut templates = crate::game_world::go_templates::GameObjectTemplates::default();
        let mut data = [0i32; 24];
        data[0] = 38;
        templates.insert(0, 3, 0, "Vein".into(), &data);
        app.insert_resource(templates);
        app.insert_resource(cfx::factions());
        app.world_mut().spawn((
            benilla_session::net::SelfPlayer,
            store(&[
                (FIELD_UNIT_FACTIONTEMPLATE, 1),
                (FIELD_UNIT_HEALTH, 100),
                (FIELD_PLAYER_TRACK_RESOURCES, 1 << 2),
            ]),
        ));
        let spawn = |app: &mut App, guid: u64, kind, fields| {
            app.world_mut()
                .spawn((
                    fields,
                    benilla_session::net::NetEntity {
                        kind,
                        display_id: None,
                        scale: 1.0,
                    },
                    benilla_session::net::Guid(guid),
                    crate::units::entities::OverheadFallback(2.0),
                ))
                .id()
        };
        let chest = spawn(
            &mut app,
            CHEST,
            benilla_protocol::EntityKind::GameObject,
            store(&[
                (FIELD_GAMEOBJECT_BYTES_1, 3 << 8),
                (FIELD_GAMEOBJECT_FACTION, 1),
                (FIELD_GAMEOBJECT_CREATED_BY, CREATOR as u32),
            ]),
        );
        let mut index = benilla_session::net::GuidIndex::default();
        if let Some(template) = creator_template {
            let fields = [
                (FIELD_OBJECT_TYPE, 0x9),
                (FIELD_UNIT_FACTIONTEMPLATE, template),
            ];
            let creator = spawn(
                &mut app,
                CREATOR,
                benilla_protocol::EntityKind::Unit,
                store(&fields),
            );
            index.0.insert(CREATOR, creator);
        }
        app.insert_resource(index);
        app.add_systems(Update, super::arm_go_loot_fx);
        app.update();
        let armed = app
            .world_mut()
            .resource_mut::<Messages<SpellKitFx>>()
            .drain()
            .any(|fx| matches!(fx, SpellKitFx::Begin { entity, .. } if entity == chest));
        assert_eq!(armed, sparkles, "{creator_template:?}");
    }
}

/// An instant hit on the caster takes the caster impact kit and one on anyone else the target
/// impact kit, each falling back on the impact kit (`0x800d00`); a missile arrival with a point
/// sounds its kit there, not on the unit (`0x702e5a`).
#[test]
fn the_impact_kit_is_the_casters_on_the_caster_and_the_targets_elsewhere() {
    const SPELL_ID: u32 = 48438; // Wild Growth's shape: an instant group heal
    const MISSILE_SPELL: u32 = 2061;
    const VISUAL_ID: u32 = 10000;
    const BARE_VISUAL: u32 = 10001;
    const IMPACT: u32 = 1;
    const CASTER_IMPACT: u32 = 2;
    const TARGET_IMPACT: u32 = 3;
    let kit = |sound| VisualKit {
        sound: Some(sound),
        ..Default::default()
    };
    let mut app = app();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([
            (
                VISUAL_ID,
                VisualStages {
                    impact: IMPACT,
                    caster_impact: CASTER_IMPACT,
                    target_impact: TARGET_IMPACT,
                    ..Default::default()
                },
            ),
            (
                BARE_VISUAL,
                VisualStages {
                    impact: IMPACT,
                    caster_impact: CASTER_IMPACT,
                    ..Default::default()
                },
            ),
        ]),
        HashMap::from([
            (IMPACT, kit(100)),
            (CASTER_IMPACT, kit(200)),
            (TARGET_IMPACT, kit(300)),
        ]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([
            (
                SPELL_ID,
                SpellDisplay {
                    visual: VISUAL_ID,
                    ..Default::default()
                },
            ),
            (
                MISSILE_SPELL,
                SpellDisplay {
                    visual: BARE_VISUAL,
                    ..Default::default()
                },
            ),
        ])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    let caster = app.world_mut().spawn_empty().id();
    let target = app.world_mut().spawn_empty().id();
    let sounds = |app: &mut App| -> Vec<SpellKitSound> {
        app.world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .collect()
    };
    app.world_mut().write_message(SpellGoTargets {
        list: Vec::new(),
        target_mask: 0x2,
        src: None,
        src_deck: None,
        caster,
        spell_id: SPELL_ID,
        hits: vec![caster, target],
        misses: Vec::new(),
        dest: None,
        dest_deck: None,
        points: Vec::new(),
        ammo: None,
        seq: 1,
        trajectory: None,
        reflected: 0,
        reflects: Vec::new(),
        caster_guid: 0,
        server_time: 0,
    });
    app.update();
    let rung: Vec<(Entity, u32)> = sounds(&mut app)
        .into_iter()
        .filter_map(|s| match s {
            SpellKitSound::Play {
                entity, kit_sound, ..
            } => Some((entity, kit_sound)),
            _ => None,
        })
        .collect();
    assert_eq!(rung, vec![(caster, 200), (target, 300)]);

    // A reflect with no outcome of its own plays the caster's kit on the caster.
    app.world_mut().write_message(SpellGoTargets {
        list: Vec::new(),
        target_mask: 0x2,
        src: None,
        src_deck: None,
        caster,
        spell_id: SPELL_ID,
        hits: Vec::new(),
        misses: vec![(target, 11)],
        dest: None,
        dest_deck: None,
        points: Vec::new(),
        ammo: None,
        seq: 1,
        trajectory: None,
        reflected: 1,
        reflects: Vec::new(),
        caster_guid: 0,
        server_time: 0,
    });
    app.update();
    assert!(matches!(
        sounds(&mut app)[..],
        [SpellKitSound::Play {
            entity,
            kit_sound: 200,
            ..
        }] if entity == caster
    ));

    // No target impact kit: the target falls back on column 3, and a point takes the kit.
    let at = Vec3::new(1.0, 2.0, 3.0);
    app.world_mut().write_message(cast_event(
        target,
        MISSILE_SPELL,
        CastEventKind::Impact {
            on_caster: false,
            at: Some(at),
            caster,
        },
    ));
    app.update();
    match &sounds(&mut app)[..] {
        [SpellKitSound::PlayAt {
            pos,
            kit_sound: 100,
            ..
        }] => assert_eq!(*pos, at),
        other => panic!("one point sound of the impact kit, got {other:?}"),
    }
}

/// A unit play hangs the slots, then the weapon effects at hands 2 and 1 (`0x73a6c0`), then the
/// kit's `SpellVisualKitModelAttach` rows at their own attachments (`0x745a7e`).
#[test]
fn a_kit_resolves_its_weapon_effects_and_model_attach_rows() {
    let row = |id, effect, attachment| benilla_formats::ModelAttach {
        id,
        effect,
        attachment,
        ..Default::default()
    };
    let visuals = SpellVisualCatalog::from_tables_with_paths(
        HashMap::new(),
        HashMap::new(),
        HashMap::from([
            (10, "Spells\\Slot.mdx".to_string()),
            (11, "Spells\\Pick.mdx".to_string()),
            (12, "Spells\\Cone.mdx".to_string()),
            (13, "Spells\\Ring.mdx".to_string()),
        ]),
    )
    .with_model_attach(7, &[row(1, 12, 21), row(2, 13, -1), row(3, 99, 19)]);
    let mut kit = VisualKit {
        id: 7,
        weapon_effects: [None, Some(11)],
        ..Default::default()
    };
    kit.effect_slots[0] = Some(10);
    let slots = super::resolve_kit_effects(&visuals, &kit);
    let got: Vec<(u16, u32, Option<u32>)> = slots
        .iter()
        .map(|s| (s.tag, s.effect, s.attach.map(|a| a.id)))
        .collect();
    assert_eq!(
        got,
        vec![
            (0x14, 10, None),
            (1, 11, None),
            (21, 12, Some(1)),
            (benilla_formats::WORLD_EFFECT_TAG, 13, Some(2)),
        ],
        "a row naming no model is skipped"
    );
}

/// Our own body, its melee weapon drawn, and the tap its `CMSG_SETSHEATHED` go to.
fn armed_self(
    app: &mut App,
) -> (
    Entity,
    crossbeam_channel::Receiver<benilla_session::net::ClientCommand>,
) {
    let (tx, rx) = crossbeam_channel::unbounded();
    app.insert_resource(benilla_session::net::NetCommands(tx));
    let unit = app
        .world_mut()
        .spawn((
            benilla_session::net::SelfPlayer,
            super::super::AnimDriver::sheathed_as(1),
        ))
        .id();
    (unit, rx)
}

/// The sheath states sent.
fn sheaths(rx: &crossbeam_channel::Receiver<benilla_session::net::ClientCommand>) -> Vec<u32> {
    rx.try_iter()
        .filter_map(|c| match c {
            benilla_session::net::ClientCommand::SetSheathed { state } => Some(state),
            _ => None,
        })
        .collect()
}

/// A weapon effect stows the weapons unless the spell keeps its sheath (`Attributes & 0x40000`).
#[test]
fn a_weapon_effect_stows_unless_the_spell_keeps_the_sheath() {
    use bevy::ecs::system::RunSystemOnce;
    let kit = VisualKit {
        weapon_effects: [None, Some(11)],
        ..Default::default()
    };
    let run = |attributes: u32| {
        let mut app = App::new();
        app.insert_resource(crate::frames::action::Spells {
            catalog: SpellCatalog::from_displays(HashMap::from([(
                SPELL,
                SpellDisplay {
                    attributes,
                    ..Default::default()
                },
            )])),
            ..crate::frames::action::Spells::empty_for_tests()
        });
        let (unit, rx) = armed_self(&mut app);
        let _ = app.world_mut().run_system_once(
            move |mut w: super::super::SheathCalls, spells: Res<crate::frames::action::Spells>| {
                super::stow_for_weapon_effects(&mut w, &spells, unit, SPELL, &kit);
            },
        );
        sheaths(&rx)
    };
    assert_eq!(run(0), vec![0], "stowed");
    assert_eq!(run(0x40000), Vec::<u32>::new(), "the sheath is kept");
    assert_eq!(
        run(0x2),
        vec![0, 2],
        "a ranged-slot spell draws its ranged weapon again"
    );
}

/// A precast kit's start anim rides the hold with the cast edge's stamp (`0x73b207`).
#[test]
fn a_precast_start_anim_rides_the_hold() {
    let mut app = app();
    {
        let mut visuals = app.world_mut().resource_mut::<SpellVisuals>();
        visuals.0 = SpellVisualCatalog::from_tables(
            HashMap::from([(
                VISUAL,
                VisualStages {
                    precast: PRECAST_KIT,
                    ..Default::default()
                },
            )]),
            HashMap::from([(
                PRECAST_KIT,
                VisualKit {
                    start_anim: Some(112),
                    anim_id: Some(HOLD_ANIM),
                    ..Default::default()
                },
            )]),
        );
    }
    let unit = app.world_mut().spawn_empty().id();
    app.world_mut().write_message(CastEvent {
        seq: 9,
        ..cast_event(unit, SPELL, CastEventKind::Start { visuals: true })
    });
    app.update();
    let h = app.world().entity(unit).get::<CastHold>().expect("held");
    assert_eq!((h.anim_id, h.start_anim, h.seq), (HOLD_ANIM, Some(112), 9));
}

/// The precast plays a frame wrote.
fn precasts(app: &mut App) -> Vec<(u16, u64, super::PrecastKind)> {
    app.world_mut()
        .resource_mut::<Messages<super::PrecastAnim>>()
        .drain()
        .map(|p| (p.anim_id, p.seq, p.kind))
        .collect()
}

/// A start plays the precast kit's start anim whatever the cast time (`0x73b1ef`-`0x73b207`) and its
/// anim only under one (`0x73b358`), which the caster's own getter gives (`0x73b275`): a unit's a
/// ranged slot always (`0x71ad20`), a player's the row and 500 ms, and our own its cast-time modifiers
/// (`0x6d68d0`). Either way the pick is offered it (`0x7fa3b4`).
#[test]
fn a_starts_cast_time_decides_whether_its_precast_plays() {
    use super::PrecastKind::{Hold, Start};
    const CAST_ANIM: u16 = 54;
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Who {
        Creature,
        Player,
        Me,
    }
    let run = |who: Who, row_ms: i32, attributes: u32, start: Option<u16>, cut: i32| {
        let mut app = app();
        app.world_mut().resource_mut::<SpellVisuals>().0 = SpellVisualCatalog::from_tables(
            HashMap::from([(
                VISUAL,
                VisualStages {
                    precast: PRECAST_KIT,
                    cast: 7,
                    ..Default::default()
                },
            )]),
            HashMap::from([
                (
                    PRECAST_KIT,
                    VisualKit {
                        id: PRECAST_KIT,
                        start_anim: start,
                        anim_id: Some(HOLD_ANIM),
                        ..Default::default()
                    },
                ),
                (
                    7,
                    VisualKit {
                        id: 7,
                        anim_id: Some(CAST_ANIM),
                        ..Default::default()
                    },
                ),
            ]),
        );
        let mut mods = crate::spell::SpellModifiers::default();
        mods.set_class_family(3);
        mods.set(true, 0, crate::spell::OP_CAST_TIME, cut);
        app.insert_resource(mods);
        {
            let mut spells = app
                .world_mut()
                .resource_mut::<crate::frames::action::Spells>();
            spells.catalog = SpellCatalog::from_displays(HashMap::from([(
                SPELL,
                SpellDisplay {
                    visual: VISUAL,
                    attributes,
                    spell_family: 3,
                    spell_family_flags: 1,
                    ..Default::default()
                },
            )]));
            spells.cast_times = benilla_formats::SpellCastTimeCatalog::from_rows([(
                0,
                benilla_formats::SpellCastTime {
                    base_ms: row_ms,
                    per_level_ms: 0,
                    minimum_ms: row_ms,
                },
            )]);
        }
        let kind = if who == Who::Creature { 0x9 } else { 0x19 };
        let unit = app
            .world_mut()
            .spawn(benilla_session::net::ObjectStore(
                benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_OBJECT_TYPE,
                    kind,
                )]),
            ))
            .id();
        if who == Who::Me {
            app.world_mut()
                .entity_mut(unit)
                .insert(benilla_session::net::SelfPlayer);
        }
        app.world_mut().write_message(CastEvent {
            seq: 9,
            ..cast_event(unit, SPELL, CastEventKind::Start { visuals: true })
        });
        app.update();
        assert_eq!(hold(&app, unit), Some(SPELL), "offered to the pick");
        precasts(&mut app)
    };
    let held = vec![(
        HOLD_ANIM,
        9,
        Hold {
            cast_kit: Some(CAST_ANIM),
        },
    )];
    use Who::{Creature, Me, Player};
    for (who, row, attributes, cut, plays) in [
        (Creature, 1500, 0, 0, true),
        (Creature, 0, 0, 0, false),
        (Creature, -1_000_000, 0, 0, false),
        (Creature, -1_000_000, 0x2, 0, true),
        (Player, 0, 0x2, 0, true),
        (Player, -1_000_000, 0x2, 0, false),
        (Player, 1500, 0, -1500, true),
        (Me, 1500, 0, -1500, false),
        (Me, 1500, 0, -500, true),
    ] {
        let want = if plays { held.clone() } else { vec![] };
        let told = format!("{who:?} row {row} attributes {attributes:#x} cut {cut}");
        assert_eq!(run(who, row, attributes, None, cut), want, "{told}");
        let start = vec![(112, 9, Start)];
        assert_eq!(run(who, row, attributes, Some(112), cut), start, "{told}");
    }
}

/// A spell whose cast time row is missing has no cast time, a ranged one's either (`0x71ad5e`,
/// `0x6d6912`).
#[test]
fn a_spell_without_a_cast_time_row_has_no_cast_time() {
    let mut app = app();
    let mut spells = app
        .world_mut()
        .resource_mut::<crate::frames::action::Spells>();
    let ranged = SpellDisplay {
        attributes: 0x2,
        casting_time_index: 7,
        ..Default::default()
    };
    for row in [false, true] {
        if row {
            let zero = benilla_formats::SpellCastTime {
                base_ms: 0,
                per_level_ms: 0,
                minimum_ms: 0,
            };
            spells.cast_times = benilla_formats::SpellCastTimeCatalog::from_rows([(7, zero)]);
        }
        for player in [false, true] {
            assert_eq!(spells.has_cast_time(&ranged, 80, player, None), row);
        }
    }
}

/// A start that replaces another cast drops its hold and re-picks ahead of its own precast, gated on
/// the new spell's kit (`0x805392`, `0x80545c`, `0x7fec68`).
#[test]
fn a_replacing_start_re_picks_ahead_of_its_precast() {
    for (spell, want) in [(SPELL, true), (RANGED_SPELL, false)] {
        let mut app = app();
        let unit = app.world_mut().spawn_empty().id();
        let start = CastEventKind::Start { visuals: true };
        app.world_mut()
            .write_message(cast_event(unit, SPELL, start));
        app.update();
        assert!(rearms(&mut app).is_empty(), "a free state's start");
        app.world_mut().write_message(CastEvent {
            seq: 6,
            ..cast_event(unit, spell, CastEventKind::Replaced)
        });
        app.update();
        assert_eq!(hold(&app, unit), None);
        let told = if want { vec![(unit, 6)] } else { vec![] };
        assert_eq!(rearms(&mut app), told, "{spell}");
    }
}

/// The replaced cast's precast kit goes with it, one with no anim and so no hold too: its models, its
/// loop and its effects, an anim's among them (`0x7fec2f`), not the new spell's (`0x80545a`). A
/// second replacement finds none.
#[test]
fn a_replaced_cast_takes_its_precast_kits_effects() {
    for anim_id in [Some(HOLD_ANIM), None] {
        let mut app = app();
        app.world_mut().resource_mut::<SpellVisuals>().0 = SpellVisualCatalog::from_tables(
            HashMap::from([(
                VISUAL,
                VisualStages {
                    precast: PRECAST_KIT,
                    ..Default::default()
                },
            )]),
            HashMap::from([(
                PRECAST_KIT,
                VisualKit {
                    id: PRECAST_KIT,
                    anim_id,
                    ..Default::default()
                },
            )]),
        );
        let unit = app
            .world_mut()
            .spawn(benilla_session::net::ObjectStore(
                benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_OBJECT_TYPE,
                    0x9,
                )]),
            ))
            .id();
        let start = CastEventKind::Start { visuals: true };
        app.world_mut()
            .write_message(cast_event(unit, SPELL, start));
        app.update();
        app.world_mut()
            .resource_mut::<Messages<super::KitEffectClear>>()
            .clear();
        app.world_mut()
            .resource_mut::<Messages<SpellKitFx>>()
            .clear();
        for want in [1, 0] {
            app.world_mut()
                .write_message(cast_event(unit, RANGED_SPELL, CastEventKind::Replaced));
            app.update();
            let clears: Vec<_> = app
                .world_mut()
                .resource_mut::<Messages<super::KitEffectClear>>()
                .drain()
                .map(|c| (c.entity, c.kit_id))
                .collect();
            assert_eq!(clears, vec![(unit, PRECAST_KIT); want], "{anim_id:?}");
            let reaps = app
                .world_mut()
                .resource_mut::<Messages<SpellKitFx>>()
                .drain()
                .filter(|fx| {
                    matches!(fx, SpellKitFx::Reap { entity, spell_id: SPELL, class: super::FxClass::PrecastKit }
                        if *entity == unit)
                })
                .count();
            assert_eq!(reaps, want, "{anim_id:?}");
        }
    }
}

/// A harmful instant's flinch is its kit play's own, behind the kit's anim (`0x73b41d`), so a hit with
/// no impact kit has none (`0x801ff7`); a missile's is ahead of its kit (`0x702de9`), kit or no kit.
#[test]
fn an_instants_flinch_is_its_kits_and_a_missiles_its_own() {
    for impact in [0, PRECAST_KIT] {
        let mut app = app();
        let kit = VisualKit {
            id: PRECAST_KIT,
            anim_id: Some(HOLD_ANIM),
            ..Default::default()
        };
        let stages = VisualStages {
            impact,
            ..Default::default()
        };
        app.world_mut().resource_mut::<SpellVisuals>().0 = SpellVisualCatalog::from_tables(
            HashMap::from([(VISUAL, stages)]),
            HashMap::from([(PRECAST_KIT, kit)]),
        );
        app.world_mut()
            .resource_mut::<crate::frames::action::Spells>()
            .catalog = SpellCatalog::from_displays(HashMap::from([(
            SPELL,
            SpellDisplay {
                visual: VISUAL,
                targets: 0x80,
                ..Default::default()
            },
        )]));
        let caster = app.world_mut().spawn_empty().id();
        let target = app.world_mut().spawn_empty().id();
        let flinches = |app: &mut App| -> Vec<_> {
            app.world_mut()
                .resource_mut::<Messages<WoundAnim>>()
                .drain()
                .map(|w| (w.entity, w.after_kit))
                .collect()
        };
        app.world_mut().write_message(cast_event(
            caster,
            SPELL,
            CastEventKind::Go { ends_cast: true },
        ));
        app.world_mut().write_message(SpellGoTargets {
            caster,
            ..listed_go(&[target], &[], 0x2, None)
        });
        app.update();
        let own = if impact == 0 {
            vec![]
        } else {
            vec![(target, true)]
        };
        assert_eq!(flinches(&mut app), own, "impact kit {impact}");
        let landed = CastEventKind::Impact {
            on_caster: false,
            at: None,
            caster,
        };
        app.world_mut()
            .write_message(cast_event(target, SPELL, landed));
        app.update();
        assert_eq!(flinches(&mut app), [(target, false)], "impact kit {impact}");
    }
}

/// What `edge` plays on a caster whose stages all name `kit_anim`: its one-shots, whether a hold
/// stands, and its base re-picks. The spell has a cast time.
fn stage_plays(kit_anim: Option<u16>, edge: CastEventKind) -> (Vec<u16>, bool, usize) {
    const KIT: u32 = 6353;
    let mut app = app();
    app.world_mut().resource_mut::<SpellVisuals>().0 = SpellVisualCatalog::from_tables(
        HashMap::from([(
            VISUAL,
            VisualStages {
                precast: KIT,
                cast: KIT,
                ..Default::default()
            },
        )]),
        HashMap::from([(
            KIT,
            VisualKit {
                id: KIT,
                anim_id: kit_anim,
                ..Default::default()
            },
        )]),
    );
    app.world_mut()
        .resource_mut::<crate::frames::action::Spells>()
        .cast_times = benilla_formats::SpellCastTimeCatalog::from_rows([(
        0,
        benilla_formats::SpellCastTime {
            base_ms: 1500,
            per_level_ms: 0,
            minimum_ms: 1500,
        },
    )]);
    let unit = app.world_mut().spawn_empty().id();
    app.world_mut().write_message(cast_event(unit, SPELL, edge));
    app.update();
    let mut plays = emote_anims(&mut app, unit);
    plays.extend(precasts(&mut app).iter().map(|p| p.0));
    let held = app.world().entity(unit).contains::<CastHold>();
    let repicks = app
        .world_mut()
        .resource_mut::<Messages<super::BaseAnimRecompute>>()
        .drain()
        .count();
    (plays, held, repicks)
}

/// A kit's `AnimID` of 0 plays Stand and -1 nothing (`0x73b216`); a precast's Stand plays once and
/// holds nothing (`0x7fa3aa`, `0x722597`).
#[test]
fn a_kit_naming_stand_plays_it_and_one_naming_none_does_not() {
    for edge in [
        CastEventKind::Start { visuals: true },
        CastEventKind::Go { ends_cast: true },
    ] {
        assert_eq!(stage_plays(Some(0), edge), (vec![0], false, 0), "{edge:?}");
        assert_eq!(stage_plays(None, edge), (vec![], false, 0), "{edge:?}");
    }
}

/// A channel kit's Stand re-picks the base and holds nothing (`0x72bd70`, `0x73b34b`), unless the
/// cast kit before it put an anim on the torso (`0x72bd62`).
#[test]
fn a_channel_kit_naming_stand_only_repicks_the_base() {
    for (cast_anim, want) in [(None, 1), (Some(54), 0)] {
        let mut app = app();
        app.world_mut().resource_mut::<SpellVisuals>().0 = SpellVisualCatalog::from_tables(
            HashMap::from([(
                VISUAL,
                VisualStages {
                    cast: 1,
                    channel: 2,
                    ..Default::default()
                },
            )]),
            HashMap::from([(1, cast_anim), (2, Some(0))].map(|(id, anim_id)| {
                (
                    id,
                    VisualKit {
                        id,
                        anim_id,
                        ..Default::default()
                    },
                )
            })),
        );
        let unit = app
            .world_mut()
            .spawn(benilla_session::net::ObjectStore(
                benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_UNIT_CHANNEL_SPELL,
                    SPELL,
                )]),
            ))
            .id();
        app.update();
        let repicks = app
            .world_mut()
            .resource_mut::<Messages<super::BaseAnimRecompute>>()
            .drain()
            .filter(|r| r.entity == unit && r.anim_id == 0)
            .count();
        assert_eq!(repicks, want, "cast kit {cast_anim:?}");
        assert!(!app.world().entity(unit).contains::<CastHold>());
        assert!(emote_anims(&mut app, unit).is_empty());
    }
}

/// Cast again, a running channel leaves `UNIT_CHANNEL_SPELL` as it was, so no cast edge of it may
/// end the channel's hold (`0x722518`-`0x722594`); the field clearing does.
#[test]
fn a_running_channel_cast_again_keeps_its_hold() {
    const CHANNEL_ANIM: u16 = 125;
    let go = CastEventKind::Go { ends_cast: true };
    let start = CastEventKind::Start { visuals: true };
    let fail = CastEventKind::Fail {
        interrupt: true,
        wire_reason: 0,
        ends_cast: true,
    };
    let channel = |spell| unit_with_channel(spell);
    let anim = |app: &App, unit: Entity| {
        app.world()
            .entity(unit)
            .get::<CastHold>()
            .map(|h| (h.spell_id, h.anim_id))
    };
    // Each recast as the edges of the frames it takes, on our own character and a watched unit.
    let recasts = [
        vec![vec![go]],
        vec![vec![start, go]],
        vec![vec![start], vec![go]],
        vec![vec![fail, start, go]],
        vec![vec![fail]],
        // Replaced by another start (`0x8051a9`), whose own precast holds nothing.
        vec![vec![CastEventKind::Replaced]],
        vec![vec![start], vec![CastEventKind::Replaced]],
    ];
    for (me, frames) in [true, false]
        .into_iter()
        .flat_map(|me| recasts.iter().map(move |f| (me, f)))
    {
        let mut app = app();
        app.world_mut().resource_mut::<SpellVisuals>().0 = SpellVisualCatalog::from_tables(
            HashMap::from([(
                VISUAL,
                VisualStages {
                    precast: PRECAST_KIT,
                    channel: 2,
                    ..Default::default()
                },
            )]),
            HashMap::from(
                [(PRECAST_KIT, HOLD_ANIM), (2, CHANNEL_ANIM)].map(|(id, anim_id)| {
                    (
                        id,
                        VisualKit {
                            id,
                            anim_id: Some(anim_id),
                            ..Default::default()
                        },
                    )
                }),
            ),
        );
        let unit = app.world_mut().spawn(channel(SPELL)).id();
        if me {
            app.world_mut()
                .entity_mut(unit)
                .insert(benilla_session::net::SelfPlayer);
        }
        app.update();
        assert_eq!(anim(&app, unit), Some((SPELL, CHANNEL_ANIM)));

        for edges in frames {
            for &kind in edges {
                app.world_mut().write_message(cast_event(unit, SPELL, kind));
            }
            app.update();
        }
        assert_eq!(
            anim(&app, unit),
            Some((SPELL, CHANNEL_ANIM)),
            "own: {me}, {} frame(s)",
            frames.len()
        );

        update_channel(&mut app, unit, channel(0));
        app.update();
        assert_eq!(anim(&app, unit), None, "the cleared field ends it");
    }
}

/// Cast again, a running channel keeps its kit's models: a cast's end takes the precast kit's alone
/// (`0x7fec2f`), and the field clearing takes the channel's (`0x73ebb4`).
#[test]
fn a_running_channel_cast_again_keeps_its_models() {
    const CHANNEL_KIT: u32 = 2;
    let go = CastEventKind::Go { ends_cast: true };
    let start = CastEventKind::Start { visuals: true };
    let fail = CastEventKind::Fail {
        interrupt: true,
        wire_reason: 0,
        ends_cast: true,
    };
    let kit = |id, effect| {
        let mut kit = VisualKit {
            id,
            ..Default::default()
        };
        kit.effect_slots[0] = Some(effect);
        (id, kit)
    };
    // The kits whose models the unit wears, as `spell_fx` takes the frame's messages: the kit
    // clears first, then the plays and reaps in order.
    fn step(app: &mut App, live: &mut Vec<(super::FxClass, u32)>) -> Vec<u32> {
        app.update();
        let world = app.world_mut();
        for clear in world
            .resource_mut::<Messages<super::KitEffectClear>>()
            .drain()
        {
            live.retain(|&(_, kit)| kit != clear.kit_id);
        }
        for fx in world.resource_mut::<Messages<SpellKitFx>>().drain() {
            match fx {
                SpellKitFx::Begin { class, effects, .. } => {
                    live.extend(effects.iter().map(|e| (class, e.kit_id)));
                }
                SpellKitFx::Reap { class, .. } => live.retain(|&(c, _)| !class.reaps(c)),
                SpellKitFx::Hold { .. } => {}
            }
        }
        live.iter().map(|&(_, kit)| kit).collect()
    }
    for end in [go, fail, CastEventKind::Replaced] {
        for same_frame in [false, true] {
            let mut app = app();
            app.world_mut().resource_mut::<SpellVisuals>().0 =
                SpellVisualCatalog::from_tables_with_paths(
                    HashMap::from([(
                        VISUAL,
                        VisualStages {
                            precast: PRECAST_KIT,
                            channel: CHANNEL_KIT,
                            ..Default::default()
                        },
                    )]),
                    HashMap::from([kit(PRECAST_KIT, 10), kit(CHANNEL_KIT, 11)]),
                    HashMap::from([
                        (10, "Spells\\Precast.mdx".to_string()),
                        (11, "Spells\\Channel.mdx".to_string()),
                    ]),
                );
            let store = |spell| unit_with_channel(spell);
            let unit = app.world_mut().spawn(store(SPELL)).id();
            let mut live = Vec::new();
            assert_eq!(step(&mut app, &mut live), [CHANNEL_KIT]);

            app.world_mut()
                .write_message(cast_event(unit, SPELL, start));
            if !same_frame {
                assert_eq!(step(&mut app, &mut live), [CHANNEL_KIT, PRECAST_KIT]);
            }
            app.world_mut().write_message(cast_event(unit, SPELL, end));
            assert_eq!(
                step(&mut app, &mut live),
                [CHANNEL_KIT],
                "{end:?}, same frame: {same_frame}"
            );

            update_channel(&mut app, unit, store(0));
            assert!(step(&mut app, &mut live).is_empty());
        }
    }
}

/// A cast end in the frame that clears the field offers no channel.
#[test]
fn a_cast_end_after_the_channel_cleared_leaves_no_hold() {
    let mut app = app();
    let unit = app
        .world_mut()
        .spawn(benilla_session::net::ObjectStore(
            benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_CHANNEL_SPELL,
                0,
            )]),
        ))
        .id();
    for kind in [
        CastEventKind::Start { visuals: true },
        CastEventKind::Go { ends_cast: true },
    ] {
        app.world_mut().write_message(cast_event(unit, SPELL, kind));
    }
    app.update();
    assert_eq!(hold(&app, unit), None);
}

/// A dest-location cast whose row flies a missile launches it from the packet's source at the
/// dest, landing on our own player, instead of timing the area kit (`0x8022d0`); with no player of
/// ours the area kit keeps the flight time.
#[test]
fn a_dest_location_missile_flies_from_the_source_to_the_dest() {
    const SPELL_ID: u32 = 52694;
    const VISUAL_ID: u32 = 10100;
    const AREA_KIT: u32 = 5;
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<super::super::DestLocCast>()
        .add_message::<SpellKitSound>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::entities::dest_fx::GroundBurst>()
        .add_message::<super::DelayedAreaKit>()
        .add_message::<MissileSpawn>()
        .add_message::<super::MissileRelease>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(
            VISUAL_ID,
            VisualStages {
                missile_gate: 1,
                missile_model: 7,
                impact_area_kit: AREA_KIT,
                follow_ground_flags: 1,
                ..Default::default()
            },
        )]),
        HashMap::from([(AREA_KIT, VisualKit::default())]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            SPELL_ID,
            SpellDisplay {
                visual: VISUAL_ID,
                speed: 20.0,
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(Update, super::play_dest_loc_casts);
    let (src, dest) = (Vec3::new(0.0, 5.0, 0.0), Vec3::new(30.0, 0.0, 0.0));
    let cast = super::super::DestLocCast {
        spell_id: SPELL_ID,
        src,
        dest,
        delay_ms: 0,
        trajectory: None,
    };

    app.world_mut().write_message(cast);
    app.update();
    let waits: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<super::DelayedAreaKit>>()
        .drain()
        .map(|d| d.wait)
        .collect();
    assert_eq!(
        waits,
        vec![super::AreaKitWait::FlightFrom {
            from: src,
            speed: 20.0
        }],
        "no player of ours: the kit keeps the flight time"
    );

    let me = app.world_mut().spawn(benilla_session::net::SelfPlayer).id();
    app.world_mut().write_message(cast);
    app.update();
    let spawns: Vec<MissileSpawn> = app
        .world_mut()
        .resource_mut::<Messages<MissileSpawn>>()
        .drain()
        .collect();
    match &spawns[..] {
        [s] => {
            assert_eq!(
                (s.caster, s.from, s.ground_aim),
                (me, Some(src), Some(dest))
            );
            assert!(s.targets.is_empty() && !s.awaits_release);
            assert!(
                s.shape.follow.is_some(),
                "the row's ground following rides along"
            );
        }
        other => panic!("one missile, got {}", other.len()),
    }
    assert!(app
        .world_mut()
        .resource_mut::<Messages<super::DelayedAreaKit>>()
        .drain()
        .next()
        .is_none());
}

/// A dest-location cast at a missile speed above 0 hands its missile the packet's pitch, speed
/// and landing time with the spell's `SpellMissile.dbc` row (`0x80264d`-`0x80266f`); with no
/// player of ours the area kit waits the packet's delay, not the flight.
#[test]
fn a_dest_location_missile_takes_the_packets_trajectory() {
    const SPELL_ID: u32 = 52694;
    const VISUAL_ID: u32 = 10100;
    const AREA_KIT: u32 = 5;
    const MISSILE_ROW: u32 = 33;
    let row = benilla_formats::SpellMissileRec {
        flags: 0x10,
        gravity: 19.29,
        ..Default::default()
    };
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<super::super::DestLocCast>()
        .add_message::<SpellKitSound>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::entities::dest_fx::GroundBurst>()
        .add_message::<super::DelayedAreaKit>()
        .add_message::<MissileSpawn>()
        .add_message::<super::MissileRelease>();
    app.insert_resource(SpellVisuals(
        SpellVisualCatalog::from_tables(
            HashMap::from([(
                VISUAL_ID,
                VisualStages {
                    missile_gate: 1,
                    missile_model: 7,
                    impact_area_kit: AREA_KIT,
                    ..Default::default()
                },
            )]),
            HashMap::from([(AREA_KIT, VisualKit::default())]),
        )
        .with_missile(MISSILE_ROW, row),
    ));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            SPELL_ID,
            SpellDisplay {
                visual: VISUAL_ID,
                speed: 20.0,
                missile: MISSILE_ROW,
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(Update, super::play_dest_loc_casts);
    let trajectory = super::super::Trajectory {
        pitch: 0.7,
        speed: 31.0,
        delay: 2.5,
        caster: 0xF130_0000_0000_0042,
        cast_id: 9,
    };
    let cast = super::super::DestLocCast {
        spell_id: SPELL_ID,
        src: Vec3::new(0.0, 5.0, 0.0),
        dest: Vec3::new(30.0, 0.0, 0.0),
        delay_ms: 2500,
        trajectory: Some(trajectory),
    };

    app.world_mut().write_message(cast);
    app.update();
    let waits: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<super::DelayedAreaKit>>()
        .drain()
        .map(|d| d.wait)
        .collect();
    assert_eq!(
        waits,
        vec![super::AreaKitWait::Secs(2.5)],
        "no player of ours: the kit waits the packet's landing time"
    );

    app.world_mut().spawn(benilla_session::net::SelfPlayer);
    app.world_mut().write_message(cast);
    app.update();
    let spawns: Vec<MissileSpawn> = app
        .world_mut()
        .resource_mut::<Messages<MissileSpawn>>()
        .drain()
        .collect();
    match &spawns[..] {
        [s] => assert_eq!(s.trajectory, Some((trajectory, Some(row)))),
        other => panic!("one missile, got {}", other.len()),
    }
}

/// A kit held at a point plants its head, base and world slots and its attach rows, not the rest.
#[test]
fn an_area_kit_at_a_point_plays_only_its_head_base_and_world_slots() {
    let mut slots = [None; 9];
    for (i, slot) in slots.iter_mut().enumerate() {
        *slot = Some(100 + i as u32);
    }
    let kit = VisualKit {
        effect_slots: slots,
        ..Default::default()
    };
    let paths = (0..9)
        .map(|i| (100 + i, format!("Slot{i}.m2")))
        .collect::<HashMap<_, _>>();
    let visuals = SpellVisualCatalog::from_tables_with_paths(HashMap::new(), HashMap::new(), paths);
    let mut got: Vec<&str> = super::area_kit_models(&visuals, &kit)
        .map(|(p, ..)| p)
        .collect();
    got.sort_unstable();
    let tags = benilla_formats::KIT_SLOT_TAGS;
    let want = |tag| format!("Slot{}.m2", tags.iter().position(|t| *t == tag).unwrap());
    let mut expected = [want(0x14), want(0x13)];
    expected.sort_unstable();
    assert_eq!(got, expected);
}

/// A point kit's sound goes with its first model, with none it is its unit's effect (`0x6f7e60`), with no caster silent (`0x802385`).
#[test]
fn a_point_kits_sound_is_its_models_or_its_units() {
    use super::{LoopHold, SpellKitShake};
    use crate::units::entities::dest_fx::GroundBurst;
    use bevy::ecs::system::RunSystemOnce;
    type Played = (Vec<Option<(Entity, u32, u32, LoopHold)>>, Vec<Option<u32>>);
    let played = |model: bool, owner: Option<(Entity, u32)>| -> Played {
        let mut kit = VisualKit {
            id: 7,
            sound: Some(77),
            ..Default::default()
        };
        kit.effect_slots[2] = model.then_some(10);
        let visuals = SpellVisualCatalog::from_tables_with_paths(
            HashMap::new(),
            HashMap::new(),
            HashMap::from([(10, "Slot.m2".to_string())]),
        );
        let mut world = World::new();
        world.init_resource::<Messages<SpellKitSound>>();
        world.init_resource::<Messages<SpellKitShake>>();
        world.init_resource::<Messages<GroundBurst>>();
        let play = move |mut sounds: MessageWriter<SpellKitSound>,
                         mut shakes: MessageWriter<SpellKitShake>,
                         mut bursts: MessageWriter<GroundBurst>| {
            super::play_area_kit_at(
                &kit,
                Vec3::X,
                (9, owner.map(|(unit, _)| unit)),
                None,
                &visuals,
                &mut sounds,
                &mut shakes,
                &mut bursts,
            );
        };
        world.run_system_once(play).expect("the play");
        let mut sounds = world.resource_mut::<Messages<SpellKitSound>>();
        let holds = sounds.drain().map(|s| match s {
            SpellKitSound::PlayAt { hold, .. } => hold,
            other => panic!("a point play, got {other:?}"),
        });
        let holds = holds.collect();
        let mut bursts = world.resource_mut::<Messages<GroundBurst>>();
        (holds, bursts.drain().map(|b| b.voice).collect())
    };
    let unit = Entity::from_raw_u32(1).unwrap();
    let own = (unit, 9, 7, LoopHold::OneShot);
    assert_eq!(played(true, Some((unit, 9))), (vec![None], vec![Some(77)]));
    assert_eq!(played(true, None), (vec![None], vec![Some(77)]));
    assert_eq!(played(false, Some((unit, 9))), (vec![Some(own)], vec![]));
    assert_eq!(played(false, None), (vec![], vec![]));
}

/// A cast with no caster plants a kit's base model, with the sound, and its world model (`0x802385`, `0x8023ff`).
#[test]
fn a_no_caster_kit_plants_its_base_and_world_models() {
    use crate::units::entities::dest_fx::GroundBurst;
    use bevy::ecs::system::RunSystemOnce;
    let kit = VisualKit {
        id: 7,
        sound: Some(77),
        effect_slots: [Some(1), None, Some(2), None, None, None, None, None, None],
        world_effect: Some(3),
        ..Default::default()
    };
    let paths = (1..4).map(|i| (i, format!("{i}.m2"))).collect();
    let row = benilla_formats::ModelAttach {
        id: 1,
        effect: 1,
        attachment: -1,
        ..Default::default()
    };
    let visuals = SpellVisualCatalog::from_tables_with_paths(HashMap::new(), HashMap::new(), paths)
        .with_model_attach(7, &[row]);
    let mut world = World::new();
    world.init_resource::<Messages<SpellKitSound>>();
    world.init_resource::<Messages<SpellKitShake>>();
    world.init_resource::<Messages<GroundBurst>>();
    let play = move |mut sounds: MessageWriter<SpellKitSound>,
                     mut shakes: MessageWriter<SpellKitShake>,
                     mut bursts: MessageWriter<GroundBurst>| {
        super::play_area_kit_at(
            &kit,
            Vec3::X,
            (0, None),
            None,
            &visuals,
            &mut sounds,
            &mut shakes,
            &mut bursts,
        );
    };
    world.run_system_once(play).expect("the play");
    let mut bursts = world.resource_mut::<Messages<GroundBurst>>();
    let made: Vec<_> = bursts.drain().map(|b| (b.path, b.voice)).collect();
    assert_eq!(
        made,
        [("2.m2".to_string(), Some(77)), ("3.m2".to_string(), None)]
    );
}

/// What the router sends the hold and the missile spawner for one cast edge.
#[derive(Debug, PartialEq)]
enum HoldEdge {
    /// A hold, with its slot's `(tag, effect)` when its row's own gate passes.
    Hold(u8, Option<(u16, u32)>),
    Fire,
    Clear(u8),
}

fn hold_edges(app: &mut App) -> Vec<HoldEdge> {
    let mut out: Vec<HoldEdge> = app
        .world_mut()
        .resource_mut::<Messages<SpellKitFx>>()
        .drain()
        .filter_map(|m| match m {
            SpellKitFx::Hold {
                cast_count, slot, ..
            } => Some(HoldEdge::Hold(
                cast_count,
                slot.map(|sl| (sl.tag, sl.effect)),
            )),
            _ => None,
        })
        .collect();
    out.extend(
        app.world_mut()
            .resource_mut::<Messages<super::MissileRelease>>()
            .drain()
            .filter_map(|r| match r.kind {
                super::ReleaseKind::Fire => Some(HoldEdge::Fire),
                super::ReleaseKind::Clear { cast_count, .. } => Some(HoldEdge::Clear(cast_count)),
                super::ReleaseKind::Retime { .. } => None,
            }),
    );
    out
}

/// A catalog of flag `0x20` rows for the hold tests: visual 1 a held missile at index 3, 2 with
/// column 16's -1, 3 naming no file, 4 unflagged, 5 index 13 with a cast animation; spells
/// `100 + visual`, 105 and 106 flying an aim (`SpellMissile` flag 1), 106 on visual 1.
fn hold_app() -> (App, Entity, Entity) {
    let mut app = app();
    let stages = |flags, missile_source_attach, missile_model| VisualStages {
        flags,
        missile_source_attach,
        missile_model,
        missile_gate: 1,
        ..Default::default()
    };
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables_with_paths(
        HashMap::from([
            (1, stages(0x20, 3, 50)),
            (2, stages(0x20, u32::MAX, 50)),
            (3, stages(0x20, 3, 51)),
            (4, stages(0, 3, 50)),
            (
                5,
                VisualStages {
                    cast: 9,
                    ..stages(0x20, 13, 50)
                },
            ),
        ]),
        HashMap::from([(
            9,
            VisualKit {
                anim_id: Some(FIRE_ANIM),
                ..Default::default()
            },
        )]),
        HashMap::from([(50, "Spells\\Held.mdx".to_string())]),
    )));
    let display = |visual, flies_aim| SpellDisplay {
        visual,
        speed: 20.0,
        flies_aim,
        ..Default::default()
    };
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(
            (1..=5)
                .map(|v| (100 + v, display(v, v == 5)))
                .chain([(106, display(1, true))])
                .collect(),
        ),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    let unit = app.world_mut().spawn_empty().id();
    let me = app
        .world_mut()
        .spawn((
            benilla_session::net::SelfPlayer,
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[])),
        ))
        .id();
    (app, unit, me)
}

fn edge_of(
    app: &mut App,
    unit: Entity,
    spell_id: u32,
    cast_count: u8,
    kind: CastEventKind,
) -> Vec<HoldEdge> {
    app.world_mut().write_message(CastEvent {
        cast_count,
        ..cast_event(unit, spell_id, kind)
    });
    app.update();
    hold_edges(app)
}

/// A `SpellVisual` flag `0x20` row holds column 8's model at column 16 from START with the cast's
/// count; column 16's -1 and a column 8 naming no file still send the hold that drops the last,
/// and index 13 holds at the weapon hand's slot-4 attachment (`0x722950`, `0x71a7f0`).
#[test]
fn a_flagged_visual_holds_its_missile_from_start() {
    use HoldEdge::*;
    let (mut app, unit, _) = hold_app();
    let start = CastEventKind::Start { visuals: true };
    assert_eq!(
        edge_of(&mut app, unit, 101, 7, start),
        vec![Hold(7, Some((0x15, 50)))],
        "index 3 is the left spell hand"
    );
    assert_eq!(edge_of(&mut app, unit, 102, 0, start), vec![Hold(0, None)]);
    assert_eq!(edge_of(&mut app, unit, 103, 0, start), vec![Hold(0, None)]);
    assert!(edge_of(&mut app, unit, 104, 0, start).is_empty());
    assert_eq!(
        edge_of(&mut app, unit, 105, 0, start),
        vec![Hold(0, Some((0x16, 50)))]
    );
}

/// Our own START launches our missiles and drops any hold right after the start visuals, so it
/// holds nothing, flagged or not (`0x806a0b`).
#[test]
fn our_own_start_releases_our_missiles() {
    let (mut app, _, me) = hold_app();
    for spell_id in [101, 104] {
        assert_eq!(
            edge_of(
                &mut app,
                me,
                spell_id,
                1,
                CastEventKind::Start { visuals: true }
            ),
            vec![HoldEdge::Fire]
        );
    }
}

/// Our send's precast holds a flagged row's model like any unit's start, launching nothing; the
/// server's start over that state replays no precast and releases (`0x80b573`, `0x806a0b`).
#[test]
fn our_send_holds_and_our_start_releases_without_a_second_precast() {
    use HoldEdge::*;
    let (mut app, unit, me) = hold_app();
    assert_eq!(
        edge_of(&mut app, me, 101, 0, CastEventKind::Sent),
        vec![Hold(0, Some((0x15, 50)))]
    );
    assert!(edge_of(&mut app, me, 104, 0, CastEventKind::Sent).is_empty());
    assert_eq!(
        edge_of(
            &mut app,
            me,
            101,
            3,
            CastEventKind::Start { visuals: false }
        ),
        vec![Fire]
    );
    assert!(
        edge_of(
            &mut app,
            unit,
            101,
            3,
            CastEventKind::Start { visuals: false }
        )
        .is_empty(),
        "another unit's start that sets no state holds nothing"
    );
}

/// The sheath snap tests `Attributes & 0x2` alone (`0x7fa301`); `AttributesEx2 & 0x20` is the auto-repeat arming (`0x7fa314`).
#[test]
fn only_the_ranged_attribute_snaps_the_sheath_at_a_cast_start() {
    const AUTO_ONLY: u32 = 19435;
    let mut app = app();
    app.world_mut()
        .resource_mut::<crate::frames::action::Spells>()
        .catalog = SpellCatalog::from_displays(HashMap::from([
        (
            SPELL,
            SpellDisplay {
                visual: VISUAL,
                ..Default::default()
            },
        ),
        (
            RANGED_SPELL,
            SpellDisplay {
                visual: RANGED_VISUAL,
                attributes: 0x2,
                ..Default::default()
            },
        ),
        (
            AUTO_ONLY,
            SpellDisplay {
                visual: RANGED_VISUAL,
                attributes_ex2: 0x20,
                ..Default::default()
            },
        ),
    ]));
    let (unit, rx) = armed_self(&mut app);
    super::draw_for_cast_start(app.world_mut(), unit, AUTO_ONLY);
    assert!(sheaths(&rx).is_empty(), "auto-repeat alone does not");
    super::draw_for_cast_start(app.world_mut(), unit, SPELL);
    assert!(sheaths(&rx).is_empty(), "a plain spell does not");
    super::draw_for_cast_start(app.world_mut(), unit, RANGED_SPELL);
    assert_eq!(sheaths(&rx), [2], "the ranged attribute snaps it");
}

/// A visual that throws a hand's item, its missile model -1 or -2, draws the melee weapons
/// (`0x7fa35c`-`0x7fa37b`); one without the missile column set, or with a model of its own, does not.
#[test]
fn a_cast_that_throws_a_held_weapon_draws_it() {
    let draws = |missile_gate: u32, missile_model: i32| {
        let mut app = app();
        app.world_mut().resource_mut::<SpellVisuals>().0 = SpellVisualCatalog::from_tables(
            HashMap::from([(
                VISUAL,
                VisualStages {
                    missile_gate,
                    missile_model: missile_model as u32,
                    ..Default::default()
                },
            )]),
            HashMap::new(),
        );
        let (unit, rx) = armed_self(&mut app);
        app.world_mut()
            .entity_mut(unit)
            .insert(super::super::AnimDriver::sheathed_as(0));
        super::draw_for_cast_start(app.world_mut(), unit, SPELL);
        sheaths(&rx)
    };
    assert_eq!(draws(1, -1), [1], "the main hand's");
    assert_eq!(draws(1, -2), [1], "the off hand's");
    assert_eq!(draws(0, -1), [0u32; 0], "no missile");
    assert_eq!(draws(1, 7), [0u32; 0], "a model of its own");
}

/// A failure: `SMSG_SPELL_FAILURE` naming the running cast launches and drops (`0x72ed80`); the
/// end-cast drops only a numbered cast's hold of a flag-1 missile, not on wire result 187 alone
/// (`0x7feeb0`).
#[test]
fn a_failure_releases_the_hold_on_the_reference_s_paths() {
    use HoldEdge::*;
    let (mut app, unit, _) = hold_app();
    let fail = |interrupt, wire_reason| CastEventKind::Fail {
        interrupt,
        wire_reason,
        ends_cast: true,
    };
    assert_eq!(
        edge_of(&mut app, unit, 101, 4, fail(true, 0x28)),
        vec![Fire],
        "an interrupt; no flag 1"
    );
    assert!(
        edge_of(&mut app, unit, 101, 4, fail(false, 0x28)).is_empty(),
        "another failure leaves a hold without flag 1"
    );
    assert_eq!(
        edge_of(&mut app, unit, 106, 4, fail(false, 0x28)),
        vec![Clear(4)]
    );
    assert_eq!(
        edge_of(&mut app, unit, 106, 4, fail(true, 0x28)),
        vec![Fire, Clear(4)]
    );
    assert!(
        edge_of(&mut app, unit, 106, 0, fail(false, 0x28)).is_empty(),
        "an unnumbered cast"
    );
    assert!(
        edge_of(&mut app, unit, 106, 4, fail(false, 187)).is_empty(),
        "the launch result"
    );
    assert_eq!(
        edge_of(&mut app, unit, 106, 4, fail(false, 188)),
        vec![Clear(4)],
        "a reason past it, shared 0x91 with it"
    );
    assert!(
        edge_of(
            &mut app,
            unit,
            101,
            4,
            CastEventKind::Go { ends_cast: true }
        )
        .is_empty(),
        "GO keeps it"
    );
}

/// A missile row's GO with no cast animation releases the caster's missiles, the hold with them,
/// even when it made no missile; one with a cast animation waits for it (`0x80f5c1`).
#[test]
fn a_go_without_a_cast_animation_releases_even_with_no_missile() {
    let (mut app, unit, _) = hold_app();
    let go = |app: &mut App, spell_id, hits: Vec<Entity>| {
        app.world_mut().write_message(SpellGoTargets {
            list: Vec::new(),
            target_mask: 0x2,
            src: None,
            src_deck: None,
            caster: unit,
            spell_id,
            hits,
            misses: Vec::new(),
            dest: None,
            dest_deck: None,
            points: Vec::new(),
            ammo: None,
            seq: 3,
            trajectory: None,
            reflected: 0,
            reflects: Vec::new(),
            caster_guid: 0,
            server_time: 0,
        });
        app.update();
        let spawns = app
            .world_mut()
            .resource_mut::<Messages<MissileSpawn>>()
            .drain()
            .map(|sp| sp.seq)
            .collect::<Vec<_>>();
        (spawns, hold_edges(app))
    };
    assert_eq!(
        go(&mut app, 101, Vec::new()),
        (Vec::new(), vec![HoldEdge::Fire]),
        "no missile, still a release"
    );
    assert_eq!(
        go(&mut app, 101, vec![unit]),
        (vec![3], vec![HoldEdge::Fire]),
        "the spawn, then its GO's release"
    );
    assert_eq!(
        go(&mut app, 105, Vec::new()),
        (Vec::new(), Vec::new()),
        "a cast animation releases at its keyframe"
    );
}

/// A kit whose one slot is a beam of chain row `effect_id`.
fn beam_kit(id: u32, effect_id: u32) -> VisualKit {
    use benilla_formats::{char_proc_type, CharProc};
    VisualKit {
        id,
        char_proc_slots: [
            Some(CharProc {
                ty: char_proc_type::CHAIN_CHANNEL,
                params: [effect_id as f32, 0.0, 1.0, 0.0],
            }),
            None,
            None,
            None,
        ],
        ..Default::default()
    }
}

/// Every beam play as `(owner, chain row, source)`.
fn beam_plays(app: &mut App) -> Vec<(Entity, u32, Option<Entity>)> {
    app.world_mut()
        .resource_mut::<Messages<super::ChainProcPlay>>()
        .drain()
        .map(|p| (p.entity, p.proc.effect_id, p.from))
        .collect()
}

/// A missile hit's two plays both carry the caster, but only the stage-2 state kit's sets
/// `0x1000` (`0x745409`), so only its beam names a source.
#[test]
fn only_the_state_kit_play_hands_the_caster_to_its_beam() {
    const BEAM_SPELL: u32 = 44776;
    const BEAM_VISUAL: u32 = 9118;
    const IMPACT_KIT: u32 = 910;
    const STATE_KIT: u32 = 911;
    let mut app = app();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(
            BEAM_VISUAL,
            VisualStages {
                impact: IMPACT_KIT,
                state: STATE_KIT,
                ..Default::default()
            },
        )]),
        HashMap::from([
            (IMPACT_KIT, beam_kit(IMPACT_KIT, 5)),
            (STATE_KIT, beam_kit(STATE_KIT, 6)),
        ]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            BEAM_SPELL,
            SpellDisplay {
                visual: BEAM_VISUAL,
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    let caster = app.world_mut().spawn_empty().id();
    let target = struck_unit(app.world_mut(), 1, &[(0, BEAM_SPELL, 1)]);
    app.world_mut().write_message(cast_event(
        target,
        BEAM_SPELL,
        CastEventKind::Impact {
            on_caster: false,
            at: None,
            caster,
        },
    ));
    app.update();
    assert_eq!(
        beam_plays(&mut app),
        vec![(target, 5, None), (target, 6, Some(caster))]
    );

    // An instant hit plays its impact kit alone, with no guid (`0x801f10`).
    app.world_mut().write_message(SpellGoTargets {
        list: Vec::new(),
        target_mask: 0x2,
        src: None,
        src_deck: None,
        caster,
        spell_id: BEAM_SPELL,
        hits: vec![target],
        misses: Vec::new(),
        dest: None,
        dest_deck: None,
        points: Vec::new(),
        ammo: None,
        seq: 2,
        trajectory: None,
        reflected: 0,
        reflects: Vec::new(),
        caster_guid: 0,
        server_time: 0,
    });
    app.update();
    assert_eq!(beam_plays(&mut app), vec![(target, 5, None)]);
}

/// A held play's replay rebuilds it with the caster guid (`0x72820b`-`0x72820e`) and fade stamp
/// (`0x728211`) zeroed before `0x745230`, so a beam-waited impact state kit's chain beam names no
/// source (`0x726a3b`), not the missile's caster.
#[test]
fn a_beam_waited_state_kit_replays_without_its_caster_guid() {
    const SPELL: u32 = 44776;
    const VISUAL: u32 = 9118;
    const STATE_KIT: u32 = 911;
    let mut app = app();
    app.init_resource::<super::BeamKitWaits>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(
            VISUAL,
            VisualStages {
                state: STATE_KIT,
                ..Default::default()
            },
        )]),
        HashMap::from([(
            STATE_KIT,
            VisualKit {
                flags: benilla_formats::kit_flag::BEAM_WAIT,
                ..beam_kit(STATE_KIT, 6)
            },
        )]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            SPELL,
            SpellDisplay {
                visual: VISUAL,
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    let caster = app.world_mut().spawn_empty().id();
    // `OBJECT_FIELD_TYPE` mask 0x9: object and unit, so the kit player sees a unit and waits.
    let target = app
        .world_mut()
        .spawn((
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            ])),
            crate::units::unit_auras::UnitAuras::of(0, &[(0, SPELL, 1)]),
        ))
        .id();
    app.world_mut().write_message(cast_event(
        target,
        SPELL,
        CastEventKind::Impact {
            on_caster: false,
            at: None,
            caster,
        },
    ));
    app.update();
    assert!(
        beam_plays(&mut app).is_empty(),
        "the state kit waits on the beam"
    );
    app.world_mut()
        .resource_mut::<super::BeamKitWaits>()
        .reach(target, SPELL, super::NO_BEAM_KEY);
    app.update();
    assert_eq!(
        beam_plays(&mut app),
        vec![(target, 6, None)],
        "the replayed state kit's beam has no source (not the caster {caster:?})"
    );
}

/// The aura beam fixture: Aura Beam Test (65444) with a state kit whose one slot is chain row 7.
const AURA_BEAM_SPELL: u32 = 65444;

/// The aura arm alone over [`AURA_BEAM_SPELL`]'s state kit, its state-done kit 913 beside it.
fn aura_arm_app() -> App {
    aura_arm_app_with(beam_kit(912, 7))
}

/// The aura arm alone over [`AURA_BEAM_SPELL`] with `state_kit` as its state kit.
fn aura_arm_app_with(state_kit: VisualKit) -> App {
    const VISUAL: u32 = 13881;
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<SpellKitSound>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(
            VISUAL,
            VisualStages {
                state: state_kit.id,
                ..Default::default()
            },
        )]),
        HashMap::from([(state_kit.id, state_kit)]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            AURA_BEAM_SPELL,
            SpellDisplay {
                visual: VISUAL,
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(Update, super::arm_aura_state_fx);
    app
}

/// A unit holding `slots` as `(slot, spell, creator)`.
fn aura_holder(app: &mut App, slots: &[(u8, u32, u64)]) -> Entity {
    let (store, _) = crate::units::unit_auras::aura_unit_for_test(&[]);
    app.world_mut()
        .spawn((
            store,
            crate::units::unit_auras::UnitAuras::of_casters(slots),
        ))
        .id()
}

/// Every spell clear and state-done kit written since the last drain, as `(entity, spell)`.
#[allow(clippy::type_complexity)]
fn clears_and_done(app: &mut App) -> (Vec<(Entity, u32)>, Vec<(Entity, u32)>) {
    let clears = app
        .world_mut()
        .resource_mut::<Messages<super::SpellEffectClear>>()
        .drain()
        .map(|c| (c.entity, c.spell_id))
        .collect();
    let done = app
        .world_mut()
        .resource_mut::<Messages<StateDoneKit>>()
        .drain()
        .map(|d| (d.entity, d.spell_id))
        .collect();
    (clears, done)
}

/// The aura arm's state-kit play carries the aura's creator (`0x724c77`); a creator not
/// streamed names an entity no store answers.
#[test]
fn an_aura_s_state_kit_beam_names_its_creator() {
    const CREATOR: u64 = 0xF130_0000_0000_0042;
    for streamed in [true, false] {
        let mut app = aura_arm_app();
        let creator = app.world_mut().spawn_empty().id();
        if streamed {
            app.world_mut()
                .resource_mut::<benilla_session::net::GuidIndex>()
                .0
                .insert(CREATOR, creator);
        }
        let holder = aura_holder(&mut app, &[(0, AURA_BEAM_SPELL, CREATOR)]);
        app.update();
        let want = if streamed {
            creator
        } else {
            Entity::PLACEHOLDER
        };
        assert_eq!(
            beam_plays(&mut app),
            vec![(holder, 7, Some(want))],
            "streamed={streamed}"
        );
    }
}

/// The applied core plays per slot with that slot's creator (`0x724c77`), so two casters' auras
/// of one spell draw two beams; a held slot never replays (`0x7248a8`).
#[test]
fn each_aura_slot_plays_its_state_kit_with_its_own_creator() {
    const A: u64 = 0xF130_0000_0000_00A1;
    const B: u64 = 0xF130_0000_0000_00B2;
    let mut app = aura_arm_app();
    let (a, b) = (
        app.world_mut().spawn_empty().id(),
        app.world_mut().spawn_empty().id(),
    );
    app.world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .extend([(A, a), (B, b)]);
    let holder = aura_holder(
        &mut app,
        &[(0, AURA_BEAM_SPELL, A), (3, AURA_BEAM_SPELL, B)],
    );
    app.update();
    assert_eq!(
        beam_plays(&mut app),
        vec![(holder, 7, Some(a)), (holder, 7, Some(b))]
    );
    // A third slot of the spell arriving later plays once more, with its own creator.
    app.world_mut()
        .entity_mut(holder)
        .insert(crate::units::unit_auras::UnitAuras::of_casters(&[
            (0, AURA_BEAM_SPELL, A),
            (3, AURA_BEAM_SPELL, B),
            (5, AURA_BEAM_SPELL, B),
        ]));
    app.update();
    assert_eq!(beam_plays(&mut app), vec![(holder, 7, Some(b))]);
}

/// Losing one of two slots holding a spell clears the spell's effects on the unit, the other
/// slot's too, and plays the state-done kit once; the slot left keeps the spell and does not
/// replay (`0x71e930`, `0x743b40`).
#[test]
fn losing_one_of_two_slots_clears_the_spell_and_replays_nothing() {
    const A: u64 = 0xF130_0000_0000_00A1;
    const B: u64 = 0xF130_0000_0000_00B2;
    let mut app = aura_arm_app();
    let holder = aura_holder(
        &mut app,
        &[(0, AURA_BEAM_SPELL, A), (1, AURA_BEAM_SPELL, B)],
    );
    app.update();
    let _ = beam_plays(&mut app);
    app.world_mut()
        .entity_mut(holder)
        .insert(crate::units::unit_auras::UnitAuras::of_casters(&[(
            1,
            AURA_BEAM_SPELL,
            B,
        )]));
    app.update();
    assert_eq!(
        clears_and_done(&mut app),
        (
            vec![(holder, AURA_BEAM_SPELL)],
            vec![(holder, AURA_BEAM_SPELL)]
        )
    );
    assert!(
        beam_plays(&mut app).is_empty(),
        "the slot left does not replay"
    );
}

/// A channel leaving the spell clears its effects and unstores its aura slots (`0x73eb50`): the
/// aura's later removal plays nothing, and only a new add replays the kit.
#[test]
fn a_channel_leaving_the_spell_unstores_its_aura_slots() {
    const A: u64 = 0xF130_0000_0000_00A1;
    let mut app = aura_arm_app();
    let holder = aura_holder(&mut app, &[(2, AURA_BEAM_SPELL, A)]);
    app.update();
    assert_eq!(beam_plays(&mut app).len(), 1);
    app.world_mut().write_message(super::ChannelSpellLeft {
        entity: holder,
        spell_id: AURA_BEAM_SPELL,
    });
    app.update();
    assert_eq!(
        clears_and_done(&mut app),
        (Vec::new(), Vec::new()),
        "no state-done kit; the router clears the effects"
    );
    assert!(
        beam_plays(&mut app).is_empty(),
        "the held slot is not replayed"
    );
    // The aura leaving its unstored slot runs no removal core.
    app.world_mut()
        .entity_mut(holder)
        .insert(crate::units::unit_auras::UnitAuras::of_casters(&[]));
    app.update();
    assert_eq!(clears_and_done(&mut app), (Vec::new(), Vec::new()));
    // A fresh add plays again.
    app.world_mut()
        .entity_mut(holder)
        .insert(crate::units::unit_auras::UnitAuras::of_casters(&[(
            2,
            AURA_BEAM_SPELL,
            A,
        )]));
    app.update();
    assert_eq!(beam_plays(&mut app).len(), 1);
}

/// `0x72f904`-`0x72f97d`: an `ALL` packet calls the applied core for every live slot whatever its
/// previous state, so it restores a slot the channel leave unstored (`0x73eb50`) and replays the
/// kit, where a single update holding the same spell does not.
#[test]
fn an_all_aura_packet_re_adds_every_live_slot_through_the_applied_core() {
    const A: u64 = 0xF130_0000_0000_00A1;
    let mut app = aura_arm_app();
    let holder = aura_holder(&mut app, &[(2, AURA_BEAM_SPELL, A)]);
    app.update();
    assert_eq!(beam_plays(&mut app).len(), 1, "the first add plays");
    app.world_mut().write_message(super::ChannelSpellLeft {
        entity: holder,
        spell_id: AURA_BEAM_SPELL,
    });
    app.update();
    let _ = clears_and_done(&mut app);
    assert!(beam_plays(&mut app).is_empty(), "the channel clear");

    let packet = |all: bool| benilla_protocol::messages::AuraUpdate {
        unit: 0,
        all,
        slots: vec![(
            2,
            Some(benilla_protocol::messages::AuraRecord {
                spell_id: AURA_BEAM_SPELL,
                flags: 1,
                level: 80,
                stacks: 1,
                caster: Some(A),
                duration_ms: None,
            }),
        )],
    };
    let apply = |app: &mut App, all: bool| {
        app.world_mut()
            .get_mut::<crate::units::unit_auras::UnitAuras>(holder)
            .unwrap()
            .apply(&packet(all), 0.0);
        app.update();
    };
    apply(&mut app, false);
    assert!(
        beam_plays(&mut app).is_empty(),
        "a single update holding the stored spell adds nothing (`0x72f8e4`)"
    );
    apply(&mut app, true);
    assert_eq!(
        beam_plays(&mut app),
        vec![(holder, 7, Some(Entity::PLACEHOLDER))],
        "the ALL packet re-adds the unstored live slot with its creator"
    );
}

/// `0x72f919`-`0x72f939`: an `ALL` packet skips the applied core for a spell with no Spell.dbc
/// row, so the slot stays unstored and its later removal clears nothing (`0x71eb11`).
#[test]
fn an_all_aura_packet_does_not_store_a_spell_without_a_row() {
    const A: u64 = 0xF130_0000_0000_00A1;
    const NO_ROW: u32 = 999_999;
    let mut app = aura_arm_app();
    let holder = aura_holder(&mut app, &[(2, AURA_BEAM_SPELL, A)]);
    app.update();
    assert_eq!(beam_plays(&mut app).len(), 1, "the first add plays");
    let mut table = app
        .world_mut()
        .get_mut::<crate::units::unit_auras::UnitAuras>(holder)
        .unwrap();
    table.apply(
        &benilla_protocol::messages::AuraUpdate {
            unit: 0,
            all: true,
            slots: vec![(
                2,
                Some(benilla_protocol::messages::AuraRecord {
                    spell_id: NO_ROW,
                    flags: 1,
                    level: 80,
                    stacks: 1,
                    caster: Some(A),
                    duration_ms: None,
                }),
            )],
        },
        0.0,
    );
    app.update();
    let (clears, _) = clears_and_done(&mut app);
    assert!(
        !clears.is_empty(),
        "the beam spell leaving its slot is cleared"
    );
    app.world_mut()
        .entity_mut(holder)
        .insert(crate::units::unit_auras::UnitAuras::of_casters(&[]));
    app.update();
    assert_eq!(
        clears_and_done(&mut app),
        (Vec::new(), Vec::new()),
        "the rowless spell was never stored, so its removal clears nothing"
    );
}

/// The channel poll reports the spell a unit's channel leaves, to a new channel or to none
/// (`0x73eb50`), and nothing on a rising edge.
#[test]
fn the_channel_poll_reports_the_spell_it_leaves() {
    let mut app = app();
    let left = |app: &mut App| -> Vec<(Entity, u32)> {
        app.world_mut()
            .resource_mut::<Messages<super::ChannelSpellLeft>>()
            .drain()
            .map(|l| (l.entity, l.spell_id))
            .collect()
    };
    let store = |spell: u32| {
        benilla_session::net::ObjectStore(
            benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_CHANNEL_SPELL,
                spell,
            )])
            .into_created(benilla_protocol::messages::ObjectType::Unit),
        )
    };
    let unit = app.world_mut().spawn(store(SPELL)).id();
    app.update();
    assert!(left(&mut app).is_empty(), "a rising edge leaves nothing");
    update_channel(&mut app, unit, store(RANGED_SPELL));
    app.update();
    assert_eq!(left(&mut app), vec![(unit, SPELL)]);
    update_channel(&mut app, unit, store(0));
    app.update();
    assert_eq!(left(&mut app), vec![(unit, RANGED_SPELL)]);
}

/// A channel that replaces another ends the old spell's loops before its own kit goes out
/// (`0x73ebb4`, then `0x73ecf6`), and one that ends does alone.
#[test]
fn a_new_channel_ends_the_old_ones_loops_before_its_kit() {
    const OLD: u32 = 4;
    const NEW: u32 = 5;
    const CHANNEL: u32 = 9;
    let mut app = app();
    let kit = VisualKit {
        flags: 0,
        ..waiting_kit(CHANNEL, Some(52))
    };
    let stages = VisualStages {
        channel: CHANNEL,
        ..Default::default()
    };
    let (visuals, spells) = beam_tables(NEW, 6, stages, vec![kit]);
    app.insert_resource(visuals).insert_resource(spells);
    let unit = app.world_mut().spawn(unit_with_channel(OLD)).id();
    app.update();
    let heard = |app: &mut App| -> Vec<(bool, u32)> {
        app.world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter_map(|s| match s {
                SpellKitSound::EndSpell { spell_id, .. } => Some((false, spell_id)),
                SpellKitSound::Play { kit_sound, .. } => Some((true, kit_sound)),
                _ => None,
            })
            .collect()
    };
    heard(&mut app);
    update_channel(&mut app, unit, unit_with_channel(NEW));
    app.update();
    assert_eq!(heard(&mut app), [(false, OLD), (true, CHANNEL)]);
    update_channel(&mut app, unit, unit_with_channel(0));
    app.update();
    assert_eq!(heard(&mut app), [(false, NEW)]);
}

/// A missile hit plays the state kit only on a living target holding the spell's aura, an active
/// one when the kit sets `0x80` (`0x702f17`, `0x702f25`, `0x702f2e`).
#[test]
fn a_missile_hit_plays_the_state_kit_only_on_a_living_holder_of_the_aura() {
    const SPELL: u32 = 44776;
    const VISUAL: u32 = 9118;
    const STATE_KIT: u32 = 911;
    // (health, auras as (slot, spell, flags), kit flags, plays)
    type Case<'a> = (u32, &'a [(u8, u32, u8)], u32, bool);
    let cases: [Case; 7] = [
        (1, &[(0, SPELL, 1)], 0, true),
        (0, &[(0, SPELL, 1)], 0, false),
        (1, &[], 0, false),
        (1, &[(0, SPELL + 1, 1)], 0, false),
        (1, &[(0, SPELL, 0)], 0, true),
        (1, &[(0, SPELL, 0)], 0x80, false),
        (1, &[(0, SPELL, 0), (1, SPELL, 4)], 0x80, true),
    ];
    for (i, (health, auras, kit_flags, plays)) in cases.into_iter().enumerate() {
        let mut app = app();
        app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
            HashMap::from([(
                VISUAL,
                VisualStages {
                    state: STATE_KIT,
                    ..Default::default()
                },
            )]),
            HashMap::from([(
                STATE_KIT,
                VisualKit {
                    flags: kit_flags,
                    ..beam_kit(STATE_KIT, 6)
                },
            )]),
        )));
        app.insert_resource(crate::frames::action::Spells {
            catalog: SpellCatalog::from_displays(HashMap::from([(
                SPELL,
                SpellDisplay {
                    visual: VISUAL,
                    ..Default::default()
                },
            )])),
            ..crate::frames::action::Spells::empty_for_tests()
        });
        let caster = app.world_mut().spawn_empty().id();
        let target = struck_unit(app.world_mut(), health, auras);
        app.world_mut().write_message(cast_event(
            target,
            SPELL,
            CastEventKind::Impact {
                on_caster: false,
                at: None,
                caster,
            },
        ));
        app.update();
        let want = if plays {
            vec![(target, 6, Some(caster))]
        } else {
            Vec::new()
        };
        assert_eq!(beam_plays(&mut app), want, "case {i}");
    }
}

/// The aura reader adds only a slot with an effect bit set and removes one losing them all
/// (`0x72f8e1`): an inactive aura arms nothing, turning active plays the kit, and going inactive
/// clears the spell and plays the state-done kit.
#[test]
fn only_an_active_aura_slot_arms_its_state_kit() {
    const A: u64 = 0xF130_0000_0000_00A1;
    let mut app = aura_arm_app();
    let holder = app
        .world_mut()
        .spawn((
            crate::units::unit_auras::aura_unit_for_test(&[]).0,
            crate::units::unit_auras::UnitAuras::of(A, &[(0, AURA_BEAM_SPELL, 0)]),
        ))
        .id();
    app.update();
    assert!(beam_plays(&mut app).is_empty(), "inactive: nothing armed");
    let set = |app: &mut App, flags: u8| {
        app.world_mut()
            .entity_mut(holder)
            .insert(crate::units::unit_auras::UnitAuras::of(
                A,
                &[(0, AURA_BEAM_SPELL, flags)],
            ));
        app.update();
    };
    set(&mut app, 2);
    assert_eq!(
        beam_plays(&mut app).len(),
        1,
        "turning active plays the kit"
    );
    assert_eq!(clears_and_done(&mut app), (Vec::new(), Vec::new()));
    set(&mut app, 0);
    assert_eq!(
        clears_and_done(&mut app),
        (
            vec![(holder, AURA_BEAM_SPELL)],
            vec![(holder, AURA_BEAM_SPELL)]
        ),
        "losing the effect bits removes the slot"
    );
    // An inactive slot leaving runs no removal.
    app.world_mut()
        .entity_mut(holder)
        .insert(crate::units::unit_auras::UnitAuras::of(A, &[]));
    app.update();
    assert_eq!(clears_and_done(&mut app), (Vec::new(), Vec::new()));
}

/// The applied core stores the slot but skips the kit while a missile of the spell still waits on
/// the unit, for a row with a missile (`0x724b92`); the stored slot's removal still clears.
#[test]
fn a_queued_missile_of_the_spell_holds_back_the_aura_s_state_kit() {
    const SHOT: u32 = 75; // the spell `PendingMissiles::queue_a_shot` queues
    const VISUAL: u32 = 2000;
    const STATE_KIT: u32 = 914;
    for (gate, queued, plays) in [(1, true, false), (0, true, true), (1, false, true)] {
        let mut app = aura_arm_app();
        app.init_resource::<crate::units::entities::PendingMissiles>();
        app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
            HashMap::from([(
                VISUAL,
                VisualStages {
                    state: STATE_KIT,
                    missile_gate: gate,
                    ..Default::default()
                },
            )]),
            HashMap::from([(STATE_KIT, beam_kit(STATE_KIT, 8))]),
        )));
        app.insert_resource(crate::frames::action::Spells {
            catalog: SpellCatalog::from_displays(HashMap::from([(
                SHOT,
                SpellDisplay {
                    visual: VISUAL,
                    ..Default::default()
                },
            )])),
            ..crate::frames::action::Spells::empty_for_tests()
        });
        let holder = aura_holder(&mut app, &[(0, SHOT, 0xF130_0000_0000_00A1)]);
        if queued {
            crate::units::entities::PendingMissiles::queue_a_shot(&mut app, holder);
        }
        app.update();
        assert_eq!(
            beam_plays(&mut app).len(),
            usize::from(plays),
            "gate {gate}, queued {queued}"
        );
        app.world_mut()
            .entity_mut(holder)
            .insert(crate::units::unit_auras::UnitAuras::of_casters(&[]));
        app.update();
        assert_eq!(
            clears_and_done(&mut app).0,
            vec![(holder, SHOT)],
            "the stored slot is removed either way"
        );
    }
}

/// A display change re-adds every slot it does not store (`0x728e70`): one a channel unstored
/// replays with its creator, an inactive one is stored and plays, and a stored one is skipped.
#[test]
fn a_display_change_re_adds_the_slots_it_does_not_store() {
    const A: u64 = 0xF130_0000_0000_00A1;
    let mut app = aura_arm_app();
    let a = app.world_mut().spawn_empty().id();
    app.world_mut()
        .resource_mut::<benilla_session::net::GuidIndex>()
        .0
        .insert(A, a);
    let holder = aura_holder(&mut app, &[(2, AURA_BEAM_SPELL, A)]);
    app.update();
    assert_eq!(beam_plays(&mut app), vec![(holder, 7, Some(a))]);
    let swap = |app: &mut App| {
        app.world_mut()
            .write_message(crate::units::entities::DisplaySwapped { entity: holder });
        app.update();
    };
    swap(&mut app);
    assert!(beam_plays(&mut app).is_empty(), "a stored slot is skipped");
    app.world_mut().write_message(super::ChannelSpellLeft {
        entity: holder,
        spell_id: AURA_BEAM_SPELL,
    });
    app.update();
    assert!(beam_plays(&mut app).is_empty());
    swap(&mut app);
    assert_eq!(beam_plays(&mut app), vec![(holder, 7, Some(a))]);
    swap(&mut app);
    assert!(
        beam_plays(&mut app).is_empty(),
        "stored again by the re-add"
    );

    // An inactive slot never arms on its add, but the display change stores and plays it.
    let idle = app
        .world_mut()
        .spawn((
            crate::units::unit_auras::aura_unit_for_test(&[]).0,
            crate::units::unit_auras::UnitAuras::of(A, &[(4, AURA_BEAM_SPELL, 0)]),
        ))
        .id();
    app.update();
    assert!(beam_plays(&mut app).is_empty());
    app.world_mut()
        .write_message(crate::units::entities::DisplaySwapped { entity: idle });
    app.update();
    assert_eq!(beam_plays(&mut app), vec![(idle, 7, Some(a))]);
}

/// A state kit with an anim-rate proc (11) waits for the unit's model (`0x724bf0`): the load plays
/// it with no guid while the unit holds the spell (`0x73eacf`), and plays nothing once it left.
#[test]
fn an_anim_rate_state_kit_waits_for_the_model() {
    use benilla_formats::{char_proc_type, CharProc};
    const A: u64 = 0xF130_0000_0000_00A1;
    let mut kit = beam_kit(915, 7);
    kit.char_proc_slots[1] = Some(CharProc {
        ty: char_proc_type::ANIM_RATE,
        params: [0.0; 4],
    });
    for holds_at_load in [true, false] {
        let mut app = aura_arm_app_with(kit);
        let a = app.world_mut().spawn_empty().id();
        app.world_mut()
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(A, a);
        let holder = aura_holder(&mut app, &[(0, AURA_BEAM_SPELL, A)]);
        app.update();
        app.update();
        assert!(beam_plays(&mut app).is_empty(), "no model, no play");
        assert!(app
            .world_mut()
            .resource_mut::<Messages<crate::spell::aura_visual::AuraProc>>()
            .drain()
            .next()
            .is_none());
        if !holds_at_load {
            app.world_mut()
                .entity_mut(holder)
                .insert(crate::units::unit_auras::UnitAuras::of_casters(&[]));
            app.update();
            let _ = clears_and_done(&mut app);
        }
        app.world_mut()
            .entity_mut(holder)
            .insert(crate::units::entities::VisualAttached);
        app.update();
        let want = if holds_at_load {
            vec![(holder, 7, None)]
        } else {
            Vec::new()
        };
        assert_eq!(beam_plays(&mut app), want, "holds at load: {holds_at_load}");
        app.update();
        assert!(beam_plays(&mut app).is_empty(), "played once");
    }

    // A loaded model plays at once, with the slot's creator.
    let mut app = aura_arm_app_with(kit);
    let holder = aura_holder(&mut app, &[(0, AURA_BEAM_SPELL, 0)]);
    app.world_mut()
        .entity_mut(holder)
        .insert(crate::units::entities::VisualAttached);
    app.update();
    assert_eq!(beam_plays(&mut app), vec![(holder, 7, None)]);
}

/// `0x72af60`: a flag-0x1 impact kit of a beam spell waits for the beam to reach its unit, and is
/// dropped unplayed when nothing reaches it within 10 s (`0x728196`); without a beam it plays.
#[test]
fn a_beam_spells_flag_1_impact_kit_waits_for_the_beam_or_drops_at_the_timeout() {
    use benilla_formats::{char_proc_type, kit_flag, CharProc};

    const BEAM_SPELL: u32 = 57411; // Storm Cloud's shape: an instant pulsing beam
    const PLAIN_SPELL: u32 = 57412;
    const BEAM_VISUAL: u32 = 9813;
    const PLAIN_VISUAL: u32 = 9814;
    const CAST_KIT: u32 = 900;
    const IMPACT_KIT: u32 = 282;
    const IMPACT_SOUND: u32 = 77;

    let mut app = app();
    app.init_resource::<super::BeamKitWaits>();
    // One second a frame, past the virtual clock's 250 ms cap.
    app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
        std::time::Duration::from_secs(1),
    ));
    app.world_mut()
        .resource_mut::<Time<Virtual>>()
        .set_max_delta(std::time::Duration::from_secs(2));
    let impact_only = VisualStages {
        impact: IMPACT_KIT,
        ..Default::default()
    };
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([
            (
                BEAM_VISUAL,
                VisualStages {
                    cast: CAST_KIT,
                    ..impact_only
                },
            ),
            (PLAIN_VISUAL, impact_only),
        ]),
        HashMap::from([
            (
                CAST_KIT,
                VisualKit {
                    char_proc_slots: [
                        Some(CharProc {
                            ty: char_proc_type::CHAIN_CAST,
                            params: [282.0, 0.0, 0.0, 0.0],
                        }),
                        None,
                        None,
                        None,
                    ],
                    ..Default::default()
                },
            ),
            (
                IMPACT_KIT,
                VisualKit {
                    id: IMPACT_KIT,
                    sound: Some(IMPACT_SOUND),
                    flags: kit_flag::BEAM_WAIT,
                    ..Default::default()
                },
            ),
        ]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([
            (
                BEAM_SPELL,
                SpellDisplay {
                    visual: BEAM_VISUAL,
                    ..Default::default()
                },
            ),
            (
                PLAIN_SPELL,
                SpellDisplay {
                    visual: PLAIN_VISUAL,
                    ..Default::default()
                },
            ),
        ])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    // `OBJECT_FIELD_TYPE`'s mask: object and unit, or object and game object.
    let store = |mask: u32| {
        benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_OBJECT_TYPE,
            mask,
        )]))
    };
    let caster = app.world_mut().spawn_empty().id();
    let target = app.world_mut().spawn(store(0x9)).id();
    let object = app.world_mut().spawn(store(0x21)).id();
    let go_at = |app: &mut App, spell_id: u32, hit: Entity| {
        app.world_mut().write_message(SpellGoTargets {
            list: Vec::new(),
            target_mask: 0x2,
            src: None,
            src_deck: None,
            caster,
            spell_id,
            hits: vec![hit],
            misses: Vec::new(),
            dest: None,
            dest_deck: None,
            points: Vec::new(),
            ammo: None,
            seq: 1,
            trajectory: None,
            reflected: 0,
            reflects: Vec::new(),
            caster_guid: 0,
            server_time: 0,
        });
    };
    let go = |app: &mut App, spell_id: u32| go_at(app, spell_id, target);
    let rings_on = |app: &mut App, on: Entity| -> usize {
        app.world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter(|s| {
                matches!(s, SpellKitSound::Play { entity, kit_sound: IMPACT_SOUND, .. } if *entity == on)
            })
            .count()
    };
    let rings = |app: &mut App| rings_on(app, target);
    let reach_key = |app: &mut App, spell_id: u32, key: i32| {
        app.world_mut()
            .resource_mut::<super::BeamKitWaits>()
            .reach(target, spell_id, key);
    };
    let reach = |app: &mut App, spell_id: u32| reach_key(app, spell_id, super::NO_BEAM_KEY);

    // The connect.
    go(&mut app, BEAM_SPELL);
    app.update();
    assert_eq!(rings(&mut app), 0, "held at the GO");
    app.update();
    assert_eq!(rings(&mut app), 0, "still waiting");
    reach(&mut app, PLAIN_SPELL);
    app.update();
    assert_eq!(rings(&mut app), 0, "another spell's beam reaches nothing");
    reach_key(&mut app, BEAM_SPELL, 2);
    app.update();
    assert_eq!(rings(&mut app), 0, "nor a ground bolt's keyed connect");
    reach(&mut app, BEAM_SPELL);
    app.update();
    assert_eq!(rings(&mut app), 1, "played once the beam reaches the unit");
    app.update();
    assert_eq!(rings(&mut app), 0, "and only once");
    assert!(app.world().resource::<super::BeamKitWaits>().is_empty());

    // The timeout.
    go(&mut app, BEAM_SPELL);
    for _ in 0..11 {
        app.update();
    }
    assert!(
        app.world().resource::<super::BeamKitWaits>().is_empty(),
        "dropped past 10 s"
    );
    reach(&mut app, BEAM_SPELL);
    app.update();
    assert_eq!(rings(&mut app), 0, "a late reach plays nothing");

    // The same kit on a spell with no beam.
    go(&mut app, PLAIN_SPELL);
    app.update();
    assert_eq!(rings(&mut app), 1, "no beam: played at the GO");

    // A game object's kit never waits (`0x743570`).
    go_at(&mut app, BEAM_SPELL, object);
    app.update();
    assert_eq!(rings_on(&mut app, object), 1, "an object plays at the GO");
    assert!(app.world().resource::<super::BeamKitWaits>().is_empty());

    // An impact at a point waits whole, its point kept (`0x7280c9`).
    let at = Vec3::new(1.0, 2.0, 3.0);
    app.world_mut().write_message(cast_event(
        target,
        BEAM_SPELL,
        CastEventKind::Impact {
            on_caster: false,
            at: Some(at),
            caster: Entity::PLACEHOLDER,
        },
    ));
    let at_point = |app: &mut App| -> usize {
        app.world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter(|s| {
                matches!(s, SpellKitSound::PlayAt { pos, kit_sound: IMPACT_SOUND, .. } if *pos == at)
            })
            .count()
    };
    app.update();
    assert_eq!(at_point(&mut app), 0, "the point's sound waits too");
    reach(&mut app, BEAM_SPELL);
    app.update();
    assert_eq!(at_point(&mut app), 1, "played at its point on the reach");
}

/// A location beam's area kit held under the beam's sequence plays at its point only on a connect
/// carrying that key (`0x722760`), the first bolt's end (`0x7fb15a`).
#[test]
fn a_held_area_kit_plays_on_its_keyed_connect() {
    const SPELL: u32 = 9;
    const AREA_KIT: u32 = 10;
    const SEQ: i32 = 2;
    let mut app = app();
    app.init_resource::<super::BeamKitWaits>();
    let caster = app.world_mut().spawn_empty().id();
    let pos = Vec3::new(4.0, 0.0, -2.0);
    app.world_mut()
        .resource_mut::<super::BeamKitWaits>()
        .hold_area(caster, SPELL, SEQ, AREA_KIT, pos, 0.0);
    let played = |app: &mut App| -> Vec<super::DelayedAreaKit> {
        app.world_mut()
            .resource_mut::<Messages<super::DelayedAreaKit>>()
            .drain()
            .collect()
    };
    app.update();
    assert!(played(&mut app).is_empty(), "held");
    app.world_mut()
        .resource_mut::<super::BeamKitWaits>()
        .reach(caster, SPELL, super::NO_BEAM_KEY);
    app.update();
    assert!(played(&mut app).is_empty(), "an unkeyed connect leaves it");
    app.world_mut()
        .resource_mut::<super::BeamKitWaits>()
        .reach(caster, SPELL, SEQ);
    app.update();
    assert_eq!(
        played(&mut app),
        vec![super::DelayedAreaKit {
            kit_id: AREA_KIT,
            pos,
            wait: super::AreaKitWait::Secs(0.0),
            deck: None,
            spell_id: SPELL,
            source: Some((caster, SPELL)),
        }]
    );
    assert!(app.world().resource::<super::BeamKitWaits>().is_empty());
}

/// A ground-aim targeting kit held on its caster plants its area-subset models at its point once
/// the beam reaches the caster, held by the caster rather than the flight (`0x702941`, `0x744ac0`).
#[test]
fn a_held_ground_targeting_kit_plants_at_its_point_on_the_casters_reach() {
    const SPELL: u32 = 9;
    const KIT: u32 = 8729;
    const EFFECT: u32 = 3807;
    let mut app = app();
    app.init_resource::<super::BeamKitWaits>();
    let mut slots = [None; 9];
    slots[2] = Some(EFFECT);
    slots[3] = Some(EFFECT + 1);
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables_with_paths(
        HashMap::new(),
        HashMap::from([(
            KIT,
            VisualKit {
                id: KIT,
                effect_slots: slots,
                sound: Some(77),
                ..Default::default()
            },
        )]),
        HashMap::from([
            (EFFECT, "Spells\\Base.m2".to_string()),
            (EFFECT + 1, "Spells\\Hand.m2".to_string()),
        ]),
    )));
    let caster = app.world_mut().spawn_empty().id();
    let at = Vec3::new(24.0, 0.0, 3.0);
    app.world_mut()
        .resource_mut::<super::BeamKitWaits>()
        .hold_targeting(caster, SPELL, KIT, Some((at, None)), 0.0);
    let planted = |app: &mut App| -> Vec<(String, Vec3, Option<Entity>, u32)> {
        app.world_mut()
            .resource_mut::<Messages<crate::units::entities::dest_fx::GroundBurst>>()
            .drain()
            .map(|b| (b.path, b.pos, b.owner.map(|(e, _)| e), b.kit_id))
            .collect()
    };
    let rang_at = |app: &mut App| -> Vec<Vec3> {
        app.world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter_map(|s| match s {
                SpellKitSound::PlayAt {
                    pos,
                    kit_sound: 77,
                    hold: Some((owner, SPELL, KIT, super::LoopHold::Targeting(0))),
                    ..
                } if owner == caster => Some(pos),
                _ => None,
            })
            .collect()
    };
    app.update();
    assert!(planted(&mut app).is_empty(), "held");
    assert!(rang_at(&mut app).is_empty(), "its sound waits too");
    app.world_mut()
        .resource_mut::<super::BeamKitWaits>()
        .reach(caster, SPELL, super::NO_BEAM_KEY);
    app.update();
    assert_eq!(
        planted(&mut app),
        vec![("Spells\\Base.m2".to_string(), at, Some(caster), KIT)],
        "the base slot alone, at the point, held by the caster"
    );
    assert_eq!(rang_at(&mut app), vec![at]);
    assert!(app.world().resource::<super::BeamKitWaits>().is_empty());
}

/// A missile's unit-targeting kit replayed after its beam wait runs the whole type-2 play
/// (`0x702906` -> `0x745230` -> `0x73b140` -> `0x73b43b` -> `0x7265c0`): its sound, the state
/// stage's anim-kit effect (`0x73b30d`) and its base recompute (`0x73b34b`), the dispatcher's node
/// cases, and no beam source or fade: the saved play zeroes the caster guid and fade stamp
/// (`0x72820b`-`0x728211`).
#[test]
fn a_held_targeting_kit_replays_the_whole_type_2_play_on_its_reach() {
    use benilla_formats::{char_proc_type, CharProc};
    const SPELL: u32 = 9;
    const KIT: u32 = 8730;
    const ANIM: u16 = 14;
    let mut app = app();
    app.init_resource::<super::BeamKitWaits>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::new(),
        HashMap::from([(
            KIT,
            VisualKit {
                id: KIT,
                anim_id: Some(ANIM),
                sound: Some(77),
                char_proc_slots: [
                    Some(CharProc {
                        ty: char_proc_type::CHAIN_CHANNEL,
                        params: [9.0, 0.0, 1.0, 0.0],
                    }),
                    Some(CharProc {
                        ty: char_proc_type::ANIM_RATE,
                        params: [0.0; 4],
                    }),
                    None,
                    None,
                ],
                ..Default::default()
            },
        )]),
    )));
    let caster = app.world_mut().spawn_empty().id();
    let target = app.world_mut().spawn_empty().id();
    app.world_mut()
        .resource_mut::<super::BeamKitWaits>()
        .hold_targeting(target, SPELL, KIT, None, 0.0);
    let adds = |app: &mut App| -> Vec<(u32, u32, u16, u32)> {
        app.world_mut()
            .resource_mut::<Messages<super::super::AnimKitEffectAdd>>()
            .drain()
            .map(|a| {
                (
                    a.effect.spell_id,
                    a.effect.kit_id,
                    a.effect.anim.anim_id,
                    a.effect.fade,
                )
            })
            .collect()
    };
    let recomputes = |app: &mut App| -> Vec<(Entity, u16)> {
        app.world_mut()
            .resource_mut::<Messages<super::BaseAnimRecompute>>()
            .drain()
            .map(|r| (r.entity, r.anim_id))
            .collect()
    };
    let rang = |app: &mut App| -> usize {
        app.world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter(|s| matches!(s, SpellKitSound::Play { entity, kit_sound: 77, .. } if *entity == target))
            .count()
    };
    app.update();
    assert!(adds(&mut app).is_empty(), "held on the beam");
    app.world_mut()
        .resource_mut::<super::BeamKitWaits>()
        .reach(target, SPELL, super::NO_BEAM_KEY);
    app.update();
    assert_eq!(
        adds(&mut app),
        vec![(SPELL, KIT, ANIM, 0)],
        "the replay adds the state effect with the saved zero fade stamp"
    );
    assert_eq!(recomputes(&mut app), vec![(target, ANIM)]);
    assert_eq!(rang(&mut app), 1, "and rings the kit sound on the target");
    let chains: Vec<super::ChainProcPlay> = app
        .world_mut()
        .resource_mut::<Messages<super::ChainProcPlay>>()
        .drain()
        .collect();
    assert_eq!(
        chains
            .iter()
            .map(|c| (c.entity, c.from))
            .collect::<Vec<_>>(),
        vec![(target, None)],
        "the zeroed guid names no beam source (not the caster {caster:?})"
    );
    let nodes: Vec<crate::spell::aura_visual::AuraProc> = app
        .world_mut()
        .resource_mut::<Messages<crate::spell::aura_visual::AuraProc>>()
        .drain()
        .collect();
    let [crate::spell::aura_visual::AuraProc::Begin {
        entity,
        kit_id,
        nodes,
        ..
    }] = &nodes[..]
    else {
        panic!("the dispatcher's node case runs, got {nodes:?}");
    };
    assert_eq!((*entity, *kit_id, nodes.len()), (target, KIT, 1));
}

/// An aura's flag-0x1 state kit on a beam spell waits for the beam to reach its unit before it
/// arms (`0x72af60` via `0x724c86`); on a spell with no beam it arms at once.
#[test]
fn a_beam_spells_flag_1_state_kit_arms_when_the_beam_reaches_its_unit() {
    use benilla_formats::{char_proc_type, kit_flag, CharProc};
    const BEAM_SPELL: u32 = 15407; // Mind Flay's shape: a channelled beam with a state kit
    const PLAIN_SPELL: u32 = 15408;
    const BEAM_VISUAL: u32 = 1;
    const PLAIN_VISUAL: u32 = 2;
    const CAST_KIT: u32 = 3;
    const STATE_KIT: u32 = 814;
    const ANIM: u16 = 14;

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<SpellKitSound>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>();
    app.init_resource::<super::BeamKitWaits>();
    let state_only = VisualStages {
        state: STATE_KIT,
        ..Default::default()
    };
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([
            (
                BEAM_VISUAL,
                VisualStages {
                    channel: CAST_KIT,
                    ..state_only
                },
            ),
            (PLAIN_VISUAL, state_only),
        ]),
        HashMap::from([
            (
                CAST_KIT,
                VisualKit {
                    char_proc_slots: [
                        Some(CharProc {
                            ty: char_proc_type::CHAIN_CAST,
                            params: [1.0, 0.0, 0.0, 0.0],
                        }),
                        None,
                        None,
                        None,
                    ],
                    ..Default::default()
                },
            ),
            (
                STATE_KIT,
                VisualKit {
                    id: STATE_KIT,
                    anim_id: Some(ANIM),
                    flags: kit_flag::BEAM_WAIT,
                    ..Default::default()
                },
            ),
        ]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([
            (
                BEAM_SPELL,
                SpellDisplay {
                    visual: BEAM_VISUAL,
                    ..Default::default()
                },
            ),
            (
                PLAIN_SPELL,
                SpellDisplay {
                    visual: PLAIN_VISUAL,
                    ..Default::default()
                },
            ),
        ])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(Update, super::arm_aura_state_fx);
    let armed = |app: &mut App| -> Vec<Entity> {
        app.world_mut()
            .resource_mut::<Messages<super::BaseAnimRecompute>>()
            .drain()
            .map(|r| r.entity)
            .collect()
    };

    let unit = app
        .world_mut()
        .spawn(crate::units::unit_auras::aura_unit_for_test(&[BEAM_SPELL]))
        .id();
    app.update();
    assert!(armed(&mut app).is_empty(), "held at the aura's apply");
    app.update();
    assert!(armed(&mut app).is_empty(), "still waiting");
    app.world_mut().resource_mut::<super::BeamKitWaits>().reach(
        unit,
        BEAM_SPELL,
        super::NO_BEAM_KEY,
    );
    app.update();
    assert_eq!(armed(&mut app), vec![unit], "armed on the reach");
    app.update();
    assert!(armed(&mut app).is_empty(), "and only once");
    assert!(app.world().resource::<super::BeamKitWaits>().is_empty());

    let plain = app
        .world_mut()
        .spawn(crate::units::unit_auras::aura_unit_for_test(&[PLAIN_SPELL]))
        .id();
    app.update();
    assert_eq!(armed(&mut app), vec![plain], "no beam: armed at once");
}

/// A beam visual whose cast kit draws the beam, plus `kits` in its `stages`.
fn beam_tables(
    spell: u32,
    visual: u32,
    stages: VisualStages,
    kits: Vec<VisualKit>,
) -> (SpellVisuals, crate::frames::action::Spells) {
    use benilla_formats::{char_proc_type, CharProc};
    let cast_kit = VisualKit {
        id: stages.cast,
        char_proc_slots: [
            Some(CharProc {
                ty: char_proc_type::CHAIN_CAST,
                params: [1.0, 0.0, 0.0, 0.0],
            }),
            None,
            None,
            None,
        ],
        ..Default::default()
    };
    let kits = kits
        .into_iter()
        .chain([cast_kit])
        .map(|k| (k.id, k))
        .collect();
    let visuals = SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(visual, stages)]),
        kits,
    ));
    let spells = crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            spell,
            SpellDisplay {
                visual,
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    };
    (visuals, spells)
}

/// A flag-0x1 kit that rings its own id as its sound.
fn waiting_kit(id: u32, anim_id: Option<u16>) -> VisualKit {
    VisualKit {
        id,
        anim_id,
        sound: Some(id),
        flags: benilla_formats::kit_flag::BEAM_WAIT,
        ..Default::default()
    }
}

/// A values update of a streamed unit, merged as the drain does.
fn update_channel(app: &mut App, unit: Entity, update: benilla_session::net::ObjectStore) {
    benilla_session::net::apply_fields_for_test(app.world_mut(), unit, update.0);
}

fn unit_with_channel(channel: u32) -> benilla_session::net::ObjectStore {
    benilla_session::net::ObjectStore(
        // `OBJECT_FIELD_TYPE` object and unit, and `UNIT_CHANNEL_SPELL`.
        benilla_protocol::ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
            (benilla_protocol::field::FIELD_UNIT_CHANNEL_SPELL, channel),
        ])
        .into_created(benilla_protocol::messages::ObjectType::Unit),
    )
}

/// Every kit play on a unit passes the beam wait (`0x72af60`): the precast, the channel, the GO's
/// instant area kit (`0x80ee85`) and a landing's area kit (`0x700e20`) each wait on a beam spell,
/// and each plays its own way once the beam reaches the unit.
#[test]
fn a_beam_spells_precast_channel_and_area_kits_wait_for_the_beam() {
    const BEAM_SPELL: u32 = 5;
    const PRECAST: u32 = 8;
    const CHANNEL: u32 = 9;
    const INSTANT_AREA: u32 = 10;
    const IMPACT_AREA: u32 = 11;
    const ANIM: u16 = 52;

    let mut app = app();
    app.init_resource::<super::BeamKitWaits>();
    let (visuals, spells) = beam_tables(
        BEAM_SPELL,
        6,
        VisualStages {
            precast: PRECAST,
            cast: 7,
            channel: CHANNEL,
            instant_area_kit: INSTANT_AREA,
            impact_area_kit: IMPACT_AREA,
            ..Default::default()
        },
        vec![
            waiting_kit(PRECAST, Some(ANIM)),
            waiting_kit(CHANNEL, Some(ANIM)),
            waiting_kit(INSTANT_AREA, None),
            waiting_kit(IMPACT_AREA, None),
        ],
    );
    app.insert_resource(visuals).insert_resource(spells);
    let rung = |app: &mut App| -> Vec<(Entity, u32)> {
        app.world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter_map(|s| match s {
                SpellKitSound::Play {
                    entity, kit_sound, ..
                } => Some((entity, kit_sound)),
                _ => None,
            })
            .collect()
    };
    let areas = |app: &mut App| -> Vec<u32> {
        app.world_mut()
            .resource_mut::<Messages<super::DelayedAreaKit>>()
            .drain()
            .map(|d| d.kit_id)
            .collect()
    };
    let reach = |app: &mut App, unit: Entity| {
        app.world_mut().resource_mut::<super::BeamKitWaits>().reach(
            unit,
            BEAM_SPELL,
            super::NO_BEAM_KEY,
        );
    };
    let hold_of = |app: &App, unit: Entity| {
        app.world()
            .entity(unit)
            .get::<CastHold>()
            .map(|h| h.spell_id)
    };

    // The precast: no hold and no sound until the reach, then both.
    let caster = app.world_mut().spawn(unit_with_channel(0)).id();
    app.world_mut().write_message(cast_event(
        caster,
        BEAM_SPELL,
        CastEventKind::Start { visuals: true },
    ));
    app.update();
    assert!(rung(&mut app).is_empty(), "the precast waits");
    assert_eq!(hold_of(&app, caster), None);
    reach(&mut app, caster);
    app.update();
    assert_eq!(rung(&mut app), vec![(caster, PRECAST)]);
    assert_eq!(hold_of(&app, caster), Some(BEAM_SPELL), "held on the reach");

    // The channel kit, off the field's rising edge.
    let channeller = app.world_mut().spawn(unit_with_channel(BEAM_SPELL)).id();
    app.update();
    assert!(rung(&mut app).is_empty(), "the channel kit waits");
    assert_eq!(hold_of(&app, channeller), None);
    reach(&mut app, channeller);
    app.update();
    assert_eq!(rung(&mut app), vec![(channeller, CHANNEL)]);
    assert_eq!(hold_of(&app, channeller), Some(BEAM_SPELL));

    // The GO's instant area kit at its point, on the caster.
    app.world_mut().write_message(SpellGoTargets {
        list: Vec::new(),
        target_mask: 0x40,
        src: None,
        src_deck: None,
        caster,
        spell_id: BEAM_SPELL,
        hits: Vec::new(),
        misses: Vec::new(),
        dest: Some(Vec3::ONE),
        dest_deck: None,
        points: Vec::new(),
        ammo: None,
        seq: 1,
        trajectory: None,
        reflected: 0,
        reflects: Vec::new(),
        caster_guid: 0,
        server_time: 0,
    });
    app.update();
    let rings_at = |app: &mut App| -> usize {
        app.world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter(|s| matches!(s, SpellKitSound::PlayAt { .. }))
            .count()
    };
    assert_eq!(rings_at(&mut app), 0, "the instant area kit waits");
    assert!(areas(&mut app).is_empty());
    reach(&mut app, caster);
    app.update();
    assert_eq!(areas(&mut app), vec![INSTANT_AREA], "played at its point");

    // A landing's area kit on its caster.
    app.world_mut().write_message(cast_event(
        caster,
        BEAM_SPELL,
        CastEventKind::GroundImpact {
            pos: Vec3::ONE,
            deck: None,
        },
    ));
    app.update();
    assert_eq!(rings_at(&mut app), 0, "the landing's area kit waits");
    assert!(areas(&mut app).is_empty());
    reach(&mut app, caster);
    app.update();
    assert_eq!(areas(&mut app), vec![IMPACT_AREA]);
    assert!(app.world().resource::<super::BeamKitWaits>().is_empty());
}

/// An aura's state-done kit on a beam spell waits for the beam like any unit kit (`0x72af60`).
#[test]
fn a_beam_spells_state_done_kit_waits_for_the_beam() {
    const BEAM_SPELL: u32 = 5;
    const DONE_KIT: u32 = 8;

    let mut app = app();
    app.init_resource::<super::BeamKitWaits>();
    app.init_resource::<super::super::PlaySeq>();
    let (visuals, spells) = beam_tables(
        BEAM_SPELL,
        6,
        VisualStages {
            cast: 7,
            state_done: DONE_KIT,
            ..Default::default()
        },
        vec![waiting_kit(DONE_KIT, None)],
    );
    app.insert_resource(visuals).insert_resource(spells);
    app.add_systems(
        Update,
        super::play_state_done_kits.after(route_cast_visuals),
    );
    let unit = app.world_mut().spawn(unit_with_channel(0)).id();
    let rung = |app: &mut App| -> usize {
        app.world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter(|s| {
                matches!(
                    s,
                    SpellKitSound::Play {
                        kit_sound: DONE_KIT,
                        ..
                    }
                )
            })
            .count()
    };
    app.world_mut().write_message(StateDoneKit {
        entity: unit,
        spell_id: BEAM_SPELL,
    });
    app.update();
    assert_eq!(rung(&mut app), 0, "held at the aura's end");
    app.world_mut().resource_mut::<super::BeamKitWaits>().reach(
        unit,
        BEAM_SPELL,
        super::NO_BEAM_KEY,
    );
    app.update();
    assert_eq!(rung(&mut app), 1, "played on the reach");
}

/// Kit flag `0x80`: a missile replays the state kit only on a target whose aura has an effect
/// applied; without it, holding the spell in any slot is enough. A dead target replays nothing.
#[test]
fn an_active_aura_only_kit_needs_an_applied_aura() {
    use benilla_protocol::messages::{AuraRecord, AuraUpdate};

    const SPELL_ID: u32 = 5570;
    let store = |health| {
        benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_HEALTH,
            health,
        )]))
    };
    let table = |flags| {
        let mut t = crate::units::unit_auras::UnitAuras::default();
        let record = AuraRecord {
            spell_id: SPELL_ID,
            flags,
            level: 1,
            stacks: 1,
            caster: None,
            duration_ms: None,
        };
        t.apply(
            &AuraUpdate {
                unit: 1,
                all: false,
                slots: vec![(0, Some(record))],
            },
            0.0,
        );
        t
    };
    let flagged = benilla_formats::kit_flag::ACTIVE_AURA_ONLY;
    let applied = super::AuraHeld::of(&store(100), Some(&table(1)), SPELL_ID);
    let inactive = super::AuraHeld::of(&store(100), Some(&table(0)), SPELL_ID);
    assert!(applied.replays(flagged) && applied.replays(0));
    assert!(
        !inactive.replays(flagged),
        "an empty-effect slot fails the 0x80 gate"
    );
    assert!(
        inactive.replays(0),
        "but holds the spell for an unflagged kit"
    );
    let dead = super::AuraHeld::of(&store(0), Some(&table(1)), SPELL_ID);
    assert!(!dead.replays(0), "a dead target replays nothing");
    let bare = super::AuraHeld::of(&store(100), None, SPELL_ID);
    assert!(!bare.replays(0), "nor one without the aura");
}

/// Kit flags `0x8` and `0x100` become play flags `0x4` (no tier resolve) and `0x20` (keep the
/// weapons out), beside `0x4` and `0x10` (`0x714ce0`).
#[test]
fn kit_flags_become_the_anim_play_flags() {
    use benilla_formats::kit_flag as k;
    let plain = super::AnimPlayFlags::from_kit(0);
    assert!(plain.tier_resolve() && plain.remap_special() && !plain.keep_weapons());
    let no_tier = super::AnimPlayFlags::from_kit(k::NO_TIER_RESOLVE);
    assert!(!no_tier.tier_resolve() && no_tier.remap_special());
    let raw = super::AnimPlayFlags::from_kit(k::RAW_ANIM);
    assert!(!raw.tier_resolve() && !raw.remap_special());
    let keeps = super::AnimPlayFlags::from_kit(k::KEEP_WEAPONS);
    assert!(keeps.keep_weapons() && keeps.tier_resolve() && keeps.remap_special());
    assert!(!super::AnimPlayFlags::from_kit(k::NO_SPECIAL_REMAP).remap_special());
}

/// Kit flag `0x200` marks every model the kit hangs as keeping its own alpha.
#[test]
fn an_own_alpha_kit_marks_its_models() {
    let visuals = SpellVisualCatalog::from_tables_with_paths(
        HashMap::new(),
        HashMap::new(),
        HashMap::from([(10, "Spells\\Slot.mdx".to_string())]),
    );
    let kit = |flags| VisualKit {
        flags,
        world_effect: Some(10),
        ..Default::default()
    };
    let own = |flags| {
        super::resolve_kit_effects(&visuals, &kit(flags))
            .iter()
            .map(|s| s.own_alpha)
            .collect::<Vec<_>>()
    };
    assert_eq!(own(benilla_formats::kit_flag::OWN_MODEL_ALPHA), vec![true]);
    assert_eq!(own(0), vec![false]);
}

/// A spell whose own first `SpellVisual` row flies missile model -1 or -2 keeps the weapons out
/// at every kit play; the ranged weapon's row filling an empty one does not count, nor does any
/// other model.
#[test]
fn a_weapon_missile_row_keeps_the_weapons_out() {
    const VISUAL: u32 = 900;
    const NO_ROW: u32 = 901;
    let kit = VisualKit {
        anim_id: Some(53),
        ..Default::default()
    };
    let play_for = |missile_model: u32, visual: u32| {
        let visuals = SpellVisualCatalog::from_tables(
            HashMap::from([(
                VISUAL,
                VisualStages {
                    missile_model,
                    ..Default::default()
                },
            )]),
            HashMap::new(),
        );
        let spells = crate::frames::action::Spells {
            catalog: SpellCatalog::from_displays(HashMap::from([(
                1,
                SpellDisplay {
                    visual,
                    ..Default::default()
                },
            )])),
            ..crate::frames::action::Spells::empty_for_tests()
        };
        super::kit_anim_play(&spells, &visuals, 1, &kit).keep_weapons()
    };
    assert!(play_for(-1i32 as u32, VISUAL), "model -1");
    assert!(play_for(-2i32 as u32, VISUAL), "model -2");
    assert!(!play_for(-3i32 as u32, VISUAL), "model -3 is no such case");
    assert!(!play_for(0, VISUAL), "no model");
    assert!(!play_for(77, VISUAL), "a real model");
    assert!(
        !play_for(-1i32 as u32, NO_ROW),
        "only the spell's own row is read"
    );
}

/// A state kit's anim joins the unit's effect list for as long as the aura holds the spell, with
/// its own kit flags as play flags (`0x73b30d`, `0x73e79d`); its add edge's recompute carries the
/// kit play's flags, which a dead or dying id is played with (`0x73b33e`). The spell-keyed clear
/// drops the effect when the aura goes (`0x743b40`).
#[test]
fn a_state_kits_anim_rides_the_effect_list_while_its_aura_holds() {
    use super::super::{anim_kit_flag, AnimKitEffect, AnimKitEffects, AnimPlayFlags, KitAnim};
    use benilla_formats::kit_flag;
    const SPELL: u32 = 71372; // Harvest Soul
    const SPELL_MOUNT: u32 = 71373;
    const VISUAL: u32 = 15103;
    const STATE_KIT: u32 = 13959; // anim 132, kit flag 0x8 alone still sets the raw bit
    const DROWNED: u16 = 132;

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<SpellKitFx>()
        .add_message::<StateDoneKit>()
        .add_message::<benilla_session::net::FieldChanged>()
        .add_message::<benilla_session::net::ChannelChanged>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::ChainProcPlay>()
        .add_message::<super::ChannelSpellLeft>()
        .add_message::<crate::units::entities::DisplaySwapped>()
        .add_message::<SpellKitShake>()
        .add_message::<crate::units::weapon_trail::TrailArm>()
        .add_message::<super::SpellEffectClear>()
        .add_message::<super::KitEffectClear>()
        .add_message::<crate::spell::aura_visual::AuraProc>()
        .add_message::<super::UnitEffectClear>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .init_resource::<benilla_session::net::GuidIndex>()
        .add_message::<crate::spell::aura_visual::BodyProcPlay>()
        .add_message::<SpellKitSound>()
        .add_message::<super::BaseAnimRecompute>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::PrecastAnim>();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(
            VISUAL,
            VisualStages {
                state: STATE_KIT,
                ..Default::default()
            },
        )]),
        HashMap::from([(
            STATE_KIT,
            VisualKit {
                id: STATE_KIT,
                anim_id: Some(DROWNED),
                flags: kit_flag::NO_TIER_RESOLVE,
                ..Default::default()
            },
        )]),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([
            (
                SPELL,
                SpellDisplay {
                    visual: VISUAL,
                    attributes: 0x40000,
                    ..Default::default()
                },
            ),
            (
                SPELL_MOUNT,
                SpellDisplay {
                    visual: VISUAL,
                    effect_apply_aura: [0, benilla_formats::SPELL_AURA_MOUNTED, 0],
                    ..Default::default()
                },
            ),
        ])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.add_systems(
        Update,
        (super::arm_aura_state_fx, super::apply_anim_kit_effects).chain(),
    );

    let unit = app
        .world_mut()
        .spawn(crate::units::unit_auras::aura_unit_for_test(&[SPELL]))
        .id();
    app.update();
    let raw = AnimPlayFlags::NO_TIER;
    assert_eq!(
        app.world().entity(unit).get::<AnimKitEffects>().unwrap().0,
        vec![AnimKitEffect {
            spell_id: SPELL,
            kit_id: STATE_KIT,
            anim: KitAnim {
                anim_id: DROWNED,
                play: AnimPlayFlags(raw),
            },
            fade: 0,
            flags: anim_kit_flag::STATE_STAGE | anim_kit_flag::RAW_ANIM | anim_kit_flag::ADDED,
        }],
        "the kit's own flags, without the spell's keep-weapons"
    );
    let plays: Vec<u8> = app
        .world_mut()
        .resource_mut::<Messages<super::BaseAnimRecompute>>()
        .drain()
        .map(|r| r.play.0)
        .collect();
    assert_eq!(
        plays,
        vec![raw | AnimPlayFlags::KEEP_WEAPONS],
        "the play's flags take the spell's Attributes 0x40000"
    );

    crate::units::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    assert!(
        app.world()
            .entity(unit)
            .get::<AnimKitEffects>()
            .unwrap()
            .0
            .is_empty(),
        "the aura's end takes the anim out"
    );
    assert!(
        app.world()
            .entity(unit)
            .get::<AnimKitEffects>()
            .unwrap()
            .override_anim()
            .is_none(),
        "no override survives the aura"
    );

    // A spell with a mount aura in any effect slot carries 0x800000 (`0x74542a`-`0x74544c`),
    // which the override skips.
    let mount = app
        .world_mut()
        .spawn(crate::units::unit_auras::aura_unit_for_test(&[SPELL_MOUNT]))
        .id();
    app.update();
    let effects = app.world().entity(mount).get::<AnimKitEffects>().unwrap();
    assert_eq!(effects.0.len(), 1);
    assert_eq!(
        effects.0[0].flags & anim_kit_flag::MOUNT_AURA,
        anim_kit_flag::MOUNT_AURA
    );
    assert!(effects.override_anim().is_none());
    assert!(
        effects.0[0].flags & 0x20000 == 0x20000,
        "the spell's other bits stay"
    );
}

/// A GO's targets as the router reads them: `hits`, `misses` with their codes, the wire list in
/// that order with a guid per entity's index, and the mask and points.
fn listed_go(
    hits: &[Entity],
    misses: &[(Entity, u8)],
    target_mask: u32,
    dest: Option<Vec3>,
) -> SpellGoTargets {
    let guid = |e: Entity| 0xF130_0000_0000_0000 | u64::from(e.index_u32());
    SpellGoTargets {
        caster: Entity::PLACEHOLDER,
        spell_id: SPELL,
        hits: hits.to_vec(),
        misses: misses.to_vec(),
        list: hits
            .iter()
            .map(|&e| (guid(e), 0, 0))
            .chain(misses.iter().map(|&(e, c)| (guid(e), c, 0)))
            .collect(),
        target_mask,
        src: None,
        src_deck: None,
        dest,
        dest_deck: None,
        points: Vec::new(),
        ammo: None,
        seq: 1,
        trajectory: None,
        reflected: 0,
        reflects: Vec::new(),
        caster_guid: 0,
        server_time: 0,
    }
}

/// A spawn as `(per-target count, ground aim, listed results, outcomes came, hops)`.
type SpawnShape = (usize, Option<Vec3>, Option<(Vec<u8>, bool, bool)>);

fn spawn_shapes(go: &SpellGoTargets, display: &SpellDisplay, flags: u32) -> Vec<SpawnShape> {
    let base = MissileSpawn {
        caster: Entity::PLACEHOLDER,
        spell_id: SPELL,
        path: None,
        item: None,
        dest_tag: None,
        speed: 20.0,
        targets: Vec::new(),
        reflects: Vec::new(),
        reflect_glances: false,
        scale: 1.0,
        ground_aim: None,
        missile_sound: None,
        awaits_release: false,
        trajectory: None,
        shape: crate::units::entities::MissileShape::default(),
        from: None,
        list: None,
        aim_deck: None,
        seq: 1,
    };
    super::go_missiles(go, display, flags, base)
        .into_iter()
        .map(|s| {
            let list = s.list.map(|l| {
                let results = l.units.iter().map(|u| u.result).collect();
                (results, l.results, l.bounce)
            });
            (s.targets.len(), s.ground_aim, list)
        })
        .collect()
}

/// The GO's missiles by its targets' kind (`0x7fffb0`): a unit or object cast flies one per target,
/// a located cast one at its point carrying the hits and another the misses with their outcomes,
/// visual flag `0x1` keeps a located cast per unit, flag `0x100` drops an empty located missile,
/// and a cast naming neither flies none.
#[test]
fn a_go_s_targets_pick_per_unit_missiles_or_one_at_the_point_carrying_them() {
    let mut world = World::new();
    let (a, b, c) = (
        world.spawn_empty().id(),
        world.spawn_empty().id(),
        world.spawn_empty().id(),
    );
    let at = Vec3::new(5.0, 0.0, 5.0);
    let plain = SpellDisplay::default();
    let unit = listed_go(&[a, b], &[(c, 2)], 0x2, None);
    assert_eq!(
        spawn_shapes(&unit, &plain, 0),
        vec![(2, None, None), (1, None, None)],
        "per unit, hits and misses apart"
    );
    let located = listed_go(&[a, b], &[(c, 2)], 0x42, Some(at));
    assert_eq!(
        spawn_shapes(&located, &plain, 0),
        vec![
            (0, Some(at), Some((vec![0, 0], false, false))),
            (0, Some(at), Some((vec![2], true, false))),
        ],
        "one at the point per group, only the misses' with outcomes"
    );
    assert_eq!(
        spawn_shapes(&located, &plain, 0x1),
        vec![(2, None, None), (1, None, None)],
        "visual flag 0x1 keeps a located cast per unit"
    );
    let missed_only = listed_go(&[], &[(c, 2)], 0x40, Some(at));
    assert_eq!(
        spawn_shapes(&missed_only, &plain, 0),
        vec![
            (0, Some(at), None),
            (0, Some(at), Some((vec![2], true, false)))
        ],
        "an empty hit group still flies at the point"
    );
    assert_eq!(
        spawn_shapes(&missed_only, &plain, 0x100),
        vec![(0, Some(at), Some((vec![2], true, false)))],
        "unless visual flag 0x100 drops it"
    );
    let source_only = SpellGoTargets {
        src: Some(at),
        src_deck: None,
        ..listed_go(&[a], &[], 0x20, None)
    };
    assert_eq!(
        spawn_shapes(&source_only, &plain, 0),
        vec![(0, Some(at), Some((vec![0], false, false)))],
        "a source-only cast aims at its source"
    );
    let self_cast = listed_go(&[a], &[], 0, None);
    assert!(
        spawn_shapes(&self_cast, &plain, 0).is_empty(),
        "no unit, object or point bit: no missile"
    );
}

/// A multi-target spell (`AttributesEx4 & 0x40000`) flies one missile with every target and its
/// outcome: hopping them from the first, or at the point when located; with neither it flies
/// none (`0x800180`, `0x733600`, `0x7337e9`).
#[test]
fn a_multi_target_spell_flies_one_missile_with_every_target() {
    let mut world = World::new();
    let (a, b) = (world.spawn_empty().id(), world.spawn_empty().id());
    let at = Vec3::new(5.0, 0.0, 5.0);
    let multi = SpellDisplay {
        attributes_ex4: 0x4_0000,
        ..Default::default()
    };
    let unit = listed_go(&[a], &[(b, 3)], 0x2, None);
    assert_eq!(
        spawn_shapes(&unit, &multi, 0x1),
        vec![(0, None, Some((vec![0, 3], true, true)))]
    );
    let located = listed_go(&[a], &[(b, 3)], 0x40, Some(at));
    assert_eq!(
        spawn_shapes(&located, &multi, 0),
        vec![(0, Some(at), Some((vec![0, 3], true, true)))]
    );
    let empty = listed_go(&[], &[], 0x2, None);
    assert!(spawn_shapes(&empty, &multi, 0).is_empty());
}

/// The extra points: a multi-target spell flies one more missile carrying them all, at the first
/// (`0x80f50e`); any other flies one per point carrying none (`0x80f5a0`).
#[test]
fn extra_points_fly_one_missile_each_or_one_carrying_them() {
    let mut world = World::new();
    let a = world.spawn_empty().id();
    let deck = world.spawn_empty().id();
    let (p, q) = (Vec3::new(5.0, 0.0, 5.0), Vec3::new(1.0, 0.0, 1.0));
    let qw = Vec3::new(1.0, 0.0, 11.0);
    let point = |at, deck, world| crate::units::entities::DeckPoint { at, deck, world };
    let go = SpellGoTargets {
        points: vec![point(p, None, p), point(q, Some(deck), qw)],
        ..listed_go(&[a], &[], 0x80002, None)
    };
    type Shape = (usize, Option<Vec3>, Option<(Entity, Vec3)>, usize);
    let shapes = |display: &SpellDisplay| -> Vec<Shape> {
        let base = MissileSpawn {
            caster: Entity::PLACEHOLDER,
            spell_id: SPELL,
            path: None,
            item: None,
            dest_tag: None,
            speed: 20.0,
            targets: Vec::new(),
            reflects: Vec::new(),
            reflect_glances: false,
            scale: 1.0,
            ground_aim: None,
            missile_sound: None,
            awaits_release: false,
            trajectory: None,
            shape: crate::units::entities::MissileShape::default(),
            from: None,
            list: None,
            aim_deck: None,
            seq: 1,
        };
        super::go_missiles(&go, display, 0, base)
            .into_iter()
            .map(|s| {
                let points = s.list.map_or(0, |l| l.points.len());
                (s.targets.len(), s.ground_aim, s.aim_deck, points)
            })
            .collect()
    };
    assert_eq!(
        shapes(&SpellDisplay::default()),
        vec![
            (1, None, None, 0),
            (0, Some(p), None, 0),
            (0, Some(qw), Some((deck, q)), 0)
        ]
    );
    let multi = SpellDisplay {
        attributes_ex4: 0x4_0000,
        ..Default::default()
    };
    assert_eq!(
        shapes(&multi),
        vec![(0, None, None, 0), (0, Some(p), None, 2)]
    );
}

/// An area landing's listed unit plays the impact kit its role picks and, under the hit's own aura
/// gate, the state kit, both carrying the caster, and never flinches (`0x70105d`, `0x7010df`).
#[test]
fn an_area_landing_plays_a_listed_unit_s_kits_under_the_hit_s_gate_with_no_wound() {
    const AREA_SPELL: u32 = 31250;
    const AREA_VISUAL: u32 = 8782;
    const CASTER_KIT: u32 = 920;
    const TARGET_KIT: u32 = 921;
    const STATE_KIT: u32 = 922;
    // (health, auras as (slot, spell, flags), kit flags, plays)
    type Case<'a> = (u32, &'a [(u8, u32, u8)], u32, bool);
    let cases: [Case; 4] = [
        (1, &[(0, AREA_SPELL, 1)], 0, true),
        (0, &[(0, AREA_SPELL, 1)], 0, false),
        (1, &[(0, AREA_SPELL, 0)], 0x80, false),
        (1, &[(0, AREA_SPELL, 4)], 0x80, true),
    ];
    for (i, (health, auras, kit_flags, plays)) in cases.into_iter().enumerate() {
        let mut app = app();
        app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
            HashMap::from([(
                AREA_VISUAL,
                VisualStages {
                    caster_impact: CASTER_KIT,
                    target_impact: TARGET_KIT,
                    state: STATE_KIT,
                    ..Default::default()
                },
            )]),
            HashMap::from([
                (CASTER_KIT, beam_kit(CASTER_KIT, 4)),
                (TARGET_KIT, beam_kit(TARGET_KIT, 5)),
                (
                    STATE_KIT,
                    VisualKit {
                        flags: kit_flags,
                        ..beam_kit(STATE_KIT, 6)
                    },
                ),
            ]),
        )));
        app.insert_resource(crate::frames::action::Spells {
            catalog: SpellCatalog::from_displays(HashMap::from([(
                AREA_SPELL,
                SpellDisplay {
                    visual: AREA_VISUAL,
                    ..Default::default()
                },
            )])),
            ..crate::frames::action::Spells::empty_for_tests()
        });
        let caster = struck_unit(app.world_mut(), 1, &[]);
        let target = struck_unit(app.world_mut(), health, auras);
        for unit in [target, caster] {
            app.world_mut().write_message(cast_event(
                unit,
                AREA_SPELL,
                CastEventKind::AreaImpact { caster },
            ));
        }
        app.update();
        let mut want = vec![(target, 5, None)];
        if plays {
            want.push((target, 6, Some(caster)));
        }
        want.push((caster, 4, None));
        assert_eq!(beam_plays(&mut app), want, "case {i}");
        let wounds = app
            .world_mut()
            .resource_mut::<Messages<WoundAnim>>()
            .drain()
            .count();
        assert_eq!(wounds, 0, "case {i}: an area landing flinches nobody");
    }
}

/// An instant trajectory cast no animation holds plays its cast kit and flies its missile at the
/// press (`0x809f80`'s instant arm); its server GO plays no cast kit and makes no missile
/// (`0x80e1b0`'s trajectory arm). Run through the real send and the real router.
#[test]
fn an_unheld_trajectory_press_plays_its_cast_kit_and_its_go_does_not() {
    const SHOT: u32 = 62306;
    const SHOT_VISUAL: u32 = 70;
    const SHOT_KIT: u32 = 40;
    const MISSILE_ROW: u32 = 5;
    const SHOT_ANIM: u16 = 107;
    const PET: u64 = 0xF150_0000_0000_0001;

    let mut app = app();
    app.add_plugins((
        bevy::transform::TransformPlugin,
        bevy::asset::AssetPlugin::default(),
    ));
    app.init_asset::<Mesh>()
        .init_resource::<super::super::PlaySeq>();
    app.finish();
    app.cleanup();
    crate::units::vehicle::add_send_for_tests(&mut app);
    let (net, sent) = crossbeam_channel::unbounded();
    app.insert_resource(benilla_session::net::NetCommands(net));
    // The visual's `0x4` flag: the cast kit animates, and nothing holds the cast for it.
    app.insert_resource(SpellVisuals(
        SpellVisualCatalog::from_tables(
            HashMap::from([(
                SHOT_VISUAL,
                VisualStages {
                    cast: SHOT_KIT,
                    missile_gate: 1,
                    flags: 0x4,
                    ..Default::default()
                },
            )]),
            HashMap::from([(
                SHOT_KIT,
                VisualKit {
                    anim_id: Some(SHOT_ANIM),
                    ..Default::default()
                },
            )]),
        )
        .with_missile(
            MISSILE_ROW,
            benilla_formats::SpellMissileRec {
                flags: 0x1,
                pitch_min: 0.4,
                pitch_max: 0.6,
                speed_min: 10.0,
                speed_max: 50.0,
                gravity: 20.0,
                ..Default::default()
            },
        ),
    ));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            SHOT,
            SpellDisplay {
                visual: SHOT_VISUAL,
                missile: MISSILE_ROW,
                speed: 24.0,
                attributes_ex7: 0x80,
                ..Default::default()
            },
        )])),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    app.insert_resource(crate::units::vehicle::MoverGlobal(PET));
    app.init_resource::<crate::player::Player>();
    let mover = app
        .world_mut()
        .spawn((
            Transform::default(),
            benilla_session::net::Guid(PET),
            benilla_session::net::ActiveMover,
        ))
        .id();
    let played = |app: &mut App| -> (usize, usize) {
        let anims = app
            .world_mut()
            .resource_mut::<Messages<EmoteAnim>>()
            .drain()
            .filter(|a| a.entity == mover)
            .count();
        let missiles = app
            .world_mut()
            .resource_mut::<Messages<MissileSpawn>>()
            .drain()
            .filter(|m| m.caster == mover)
            .count();
        (anims, missiles)
    };
    app.world_mut()
        .resource_mut::<crate::units::vehicle::TrajectoryCasts>()
        .0
        .push(crate::units::vehicle::TrajectoryCast {
            caster: PET,
            spell_id: SHOT,
            count: 1,
        });
    // The send runs after the router, which reads the press the next frame.
    app.update();
    assert!(
        matches!(
            sent.try_recv(),
            Ok(benilla_session::net::ClientCommand::PetCastTrajectory { spell_id: SHOT, .. })
        ),
        "the press is sent at once"
    );
    // `0x80b4de`: the send's `AttributesEx7` `0x80` queues the mover's stop.
    assert!(app
        .world()
        .resource::<crate::player::Player>()
        .driven
        .queue
        .events()
        .eq([crate::player::move_queue::MoveEvent::Stop]));
    app.update();
    assert_eq!(
        played(&mut app),
        (1, 1),
        "the press: its kit and its missile"
    );

    let seq = app
        .world_mut()
        .resource_mut::<super::super::PlaySeq>()
        .next();
    app.world_mut().write_message(CastEvent {
        entity: mover,
        spell_id: SHOT,
        kind: CastEventKind::Go { ends_cast: false },
        cast_count: 1,
        seq,
    });
    app.world_mut().write_message(SpellGoTargets {
        list: Vec::new(),
        target_mask: 0x60,
        src: None,
        src_deck: None,
        caster: mover,
        spell_id: SHOT,
        hits: Vec::new(),
        misses: Vec::new(),
        dest: None,
        dest_deck: None,
        points: Vec::new(),
        ammo: None,
        seq,
        trajectory: Some(super::super::Trajectory {
            pitch: 0.5,
            speed: 30.0,
            delay: 1.5,
            caster: PET,
            cast_id: 1,
        }),
        reflected: 0,
        reflects: Vec::new(),
        caster_guid: PET,
        server_time: 0,
    });
    app.update();
    assert_eq!(played(&mut app), (0, 0), "the server's GO adds neither");
    let retimed: Vec<_> = app
        .world_mut()
        .resource_mut::<Messages<super::MissileRelease>>()
        .drain()
        .filter_map(|r| match r.kind {
            super::ReleaseKind::Retime { cast_id, delay } => Some((r.caster, cast_id, delay)),
            _ => None,
        })
        .collect();
    assert_eq!(
        retimed,
        [(mover, 1, 1.5)],
        "it re-times the flying one instead"
    );
}

/// The anim-kit effect list hooks the three effect clears the reference ports: the kit clear
/// (`0x744bd0`), the spell clear (`0x743b40`) and the effect-list clear (`0x744ac0`, a death
/// sparing a death-persistent spell's entry `0x744b54`), and adds link newest first (`0x6f76c0`).
#[test]
fn the_anim_kit_effect_list_follows_the_three_clears_and_links_newest_first() {
    use super::super::{anim_kit_flag, AnimKitEffect, AnimKitEffects, AnimPlayFlags, KitAnim};
    use crate::units::creature_anim::{
        EffectListClear, KitEffectClear, SpellEffectClear, UnitEffectClear,
    };

    fn entry(spell_id: u32, kit_id: u32) -> AnimKitEffect {
        AnimKitEffect {
            spell_id,
            kit_id,
            anim: KitAnim {
                anim_id: 14,
                play: AnimPlayFlags(0),
            },
            fade: 0,
            flags: anim_kit_flag::STATE_STAGE | anim_kit_flag::ADDED,
        }
    }

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<SpellEffectClear>()
        .add_message::<KitEffectClear>()
        .add_message::<UnitEffectClear>();
    app.add_systems(Update, super::apply_anim_kit_effects);
    let unit = app
        .world_mut()
        .spawn(AnimKitEffects::of(vec![entry(1, 10), entry(2, 20)]))
        .id();

    app.world_mut().write_message(KitEffectClear {
        entity: unit,
        kit_id: 10,
        spell_id: None,
        fade: None,
    });
    app.update();
    assert_eq!(
        app.world().entity(unit).get::<AnimKitEffects>().unwrap().0,
        vec![entry(2, 20)]
    );

    app.world_mut().write_message(SpellEffectClear {
        entity: unit,
        spell_id: 2,
    });
    app.update();
    assert!(app
        .world()
        .entity(unit)
        .get::<AnimKitEffects>()
        .unwrap()
        .0
        .is_empty());

    app.world_mut()
        .write_message(super::super::AnimKitEffectAdd {
            entity: unit,
            effect: entry(7, 70),
            repick: Default::default(),
        });
    app.world_mut()
        .write_message(super::super::AnimKitEffectAdd {
            entity: unit,
            effect: entry(8, 80),
            repick: Default::default(),
        });
    app.update();
    assert_eq!(
        app.world().entity(unit).get::<AnimKitEffects>().unwrap().0,
        vec![entry(8, 80), entry(7, 70)],
        "the newer add is linked at the head"
    );

    app.insert_resource(EffectListClear::death_persistent_for_tests(7));
    app.world_mut().write_message(UnitEffectClear {
        entity: unit,
        mode: EffectListClear::Death,
    });
    app.update();
    assert_eq!(
        app.world().entity(unit).get::<AnimKitEffects>().unwrap().0,
        vec![entry(7, 70)],
        "a death spares the death-persistent spell's effect"
    );
    app.world_mut().write_message(UnitEffectClear {
        entity: unit,
        mode: EffectListClear::Release,
    });
    app.update();
    assert!(app
        .world()
        .entity(unit)
        .get::<AnimKitEffects>()
        .unwrap()
        .0
        .is_empty());
}

/// The kit clear (`0x744bd0`) on its production path: a cast's end clears the precast kit
/// (`0x7fecc0`) through `KitEffectClear`, which drops that kit's anim-kit effect and leaves
/// another kit's entry on the unit's effect list.
#[test]
fn the_cast_ends_kit_clear_drops_the_precast_kits_anim_kit_effects() {
    use crate::units::creature_anim::{
        anim_kit_flag, AnimKitEffect, AnimKitEffects, AnimPlayFlags, KitAnim,
    };
    let entry = |kit_id| AnimKitEffect {
        spell_id: SPELL,
        kit_id,
        anim: KitAnim {
            anim_id: 14,
            play: AnimPlayFlags(0),
        },
        fade: 0,
        flags: anim_kit_flag::STATE_STAGE | anim_kit_flag::ADDED,
    };
    let mut app = app();
    app.add_systems(
        Update,
        super::apply_anim_kit_effects.after(route_cast_visuals),
    );
    let unit = app
        .world_mut()
        .spawn(AnimKitEffects::of(vec![entry(PRECAST_KIT), entry(999)]))
        .id();
    app.world_mut().write_message(cast_event(
        unit,
        SPELL,
        CastEventKind::Go { ends_cast: true },
    ));
    app.update();
    assert_eq!(
        app.world().entity(unit).get::<AnimKitEffects>().unwrap().0,
        vec![entry(999)],
        "the cast's end clears the precast kit's effect"
    );
}

/// `0x7fec68` tests the kit's raw columns 1 and 2, not the parsed anims: a precast kit whose
/// columns are -1 (`rearms_base`) names no anim and inserts no [`CastHold`], yet its cast's end
/// still re-picks the base (`0x7fec7a`).
#[test]
fn a_precast_kit_with_no_anim_but_nonzero_columns_still_rearms() {
    let mut app = app();
    let unit = app.world_mut().spawn_empty().id();
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(
            VISUAL,
            VisualStages {
                precast: PRECAST_KIT,
                ..Default::default()
            },
        )]),
        HashMap::from([(
            PRECAST_KIT,
            VisualKit {
                id: PRECAST_KIT,
                start_anim: None,
                anim_id: None,
                rearms_base: true,
                ..Default::default()
            },
        )]),
    )));
    app.world_mut().write_message(cast_event(
        unit,
        SPELL,
        CastEventKind::Start { visuals: true },
    ));
    app.world_mut().write_message(CastEvent {
        seq: 1,
        ..cast_event(unit, SPELL, CastEventKind::Go { ends_cast: true })
    });
    app.update();
    assert!(
        app.world().entity(unit).get::<CastHold>().is_none(),
        "no anim and no start: no CastHold"
    );
    assert_eq!(
        rearms(&mut app),
        vec![(unit, 1)],
        "the clear still re-picks"
    );
}

/// Each looping kit sound ends with its own effect (`0x6f87c0`): Mind Flay's channel kit and the
/// state kit of the aura its caster holds both loop through a tick's GO (`0x7fec2f` clears a
/// precast kit alone) and stop as the channel ends (`0x73ebb4`) or the aura leaves (`0x71ebda`); an
/// unrelated aura's loop stays. A cast's precast loop goes with its own GO or failure, and a cast
/// kit's looping sound plays once (`0x7453f2`).
#[test]
fn a_looping_kit_sound_ends_with_its_own_effect() {
    use super::LoopHold;
    const MIND_FLAY: u32 = 48156;
    const TICK: u32 = 58381;
    const AURA: u32 = 324;
    const BOLT: u32 = 686;
    let (channel, state, other, precast, cast) = (3012, 3014, 3256, 740, 5058);
    let kit = |sound| VisualKit {
        id: sound,
        sound: Some(sound),
        ..Default::default()
    };
    let mut app = app();
    app.init_resource::<benilla_session::net::GuidIndex>()
        .add_systems(Update, super::arm_aura_state_fx.after(route_cast_visuals));
    let stages = [
        (
            MIND_FLAY,
            VisualStages {
                channel,
                state,
                ..Default::default()
            },
        ),
        (
            AURA,
            VisualStages {
                state: other,
                ..Default::default()
            },
        ),
        (
            BOLT,
            VisualStages {
                precast,
                cast,
                ..Default::default()
            },
        ),
    ];
    // Each spell's visual id is its own.
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from(stages),
        [channel, state, other, precast, cast]
            .map(|s| (s, kit(s)))
            .into(),
    )));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(
            [MIND_FLAY, TICK, AURA, BOLT]
                .map(|visual| {
                    let display = SpellDisplay {
                        visual,
                        ..Default::default()
                    };
                    (visual, display)
                })
                .into(),
        ),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    let caster = app
        .world_mut()
        .spawn(crate::units::unit_auras::aura_unit_for_test(&[AURA]))
        .id();
    let mut rig = crate::sound::LoopRig::new();
    // One frame: the casts, the channel field and the auras, then the caster's live loops.
    let mut frame = |app: &mut App, casts: &[(u32, CastEventKind)], field: u32, auras: &[u32]| {
        for &(spell, kind) in casts {
            app.world_mut()
                .write_message(cast_event(caster, spell, kind));
        }
        update_channel(app, caster, unit_with_channel(field));
        crate::units::unit_auras::set_auras_for_test(app.world_mut(), caster, auras);
        app.update();
        rig.take(
            app.world_mut()
                .resource_mut::<Messages<SpellKitSound>>()
                .drain(),
        );
        let mut live: Vec<u32> = rig.live().into_iter().map(|(_, kit, _)| kit).collect();
        live.sort_unstable();
        live
    };
    let start = CastEventKind::Start { visuals: true };
    let go = CastEventKind::Go { ends_cast: true };
    let tick = (TICK, CastEventKind::Go { ends_cast: false });
    let both = [AURA, MIND_FLAY];

    assert_eq!(frame(&mut app, &[], 0, &[AURA]), [other]);
    let instant = [(MIND_FLAY, start), (MIND_FLAY, go)];
    assert_eq!(
        frame(&mut app, &instant, MIND_FLAY, &[AURA]),
        [channel, other]
    );
    let flaying = [channel, state, other];
    assert_eq!(frame(&mut app, &[], MIND_FLAY, &both), flaying);
    assert_eq!(
        frame(&mut app, &[tick], MIND_FLAY, &both),
        flaying,
        "a tick's GO ends neither"
    );
    assert_eq!(frame(&mut app, &[], 0, &both), [other], "the channel's end");
    assert_eq!(frame(&mut app, &[], 0, &[AURA]), [other]);

    // Again, cut by another cast in the channel's last frame.
    frame(&mut app, &instant, MIND_FLAY, &both);
    assert_eq!(
        frame(&mut app, &[(BOLT, start)], 0, &[AURA]),
        [precast, other]
    );
    assert_eq!(
        frame(&mut app, &[tick], 0, &[AURA]),
        [precast, other],
        "a proc's GO keeps the cast's loop"
    );
    let fail = CastEventKind::Fail {
        interrupt: true,
        wire_reason: 0,
        ends_cast: true,
    };
    assert_eq!(frame(&mut app, &[(BOLT, fail)], 0, &[AURA]), [other]);
    // The GO and the next cast in one frame: the first loop ends, the second stays.
    frame(&mut app, &[(BOLT, start)], 0, &[AURA]);
    assert_eq!(
        frame(&mut app, &[(BOLT, go), (BOLT, start)], 0, &[AURA]),
        [precast, other]
    );
    assert_eq!(
        frame(&mut app, &[(BOLT, go)], 0, &[AURA]),
        [other],
        "the cast kit's sound is no loop"
    );

    let held = |app: &mut App, kind| -> Vec<(u32, Option<LoopHold>)> {
        app.world_mut()
            .write_message(cast_event(caster, BOLT, kind));
        app.update();
        app.world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain()
            .filter_map(|s| match s {
                SpellKitSound::Play {
                    kit_sound, hold, ..
                } => Some((kit_sound, hold)),
                _ => None,
            })
            .collect()
    };
    assert_eq!(held(&mut app, start), [(precast, Some(LoopHold::Precast))]);
    assert_eq!(
        held(&mut app, go),
        [(cast, None)],
        "the cast kit plays once"
    );
}

/// A cast that replaces another clears the last one's precast kit, with an anim or without (`0x805392` -> `0x7fec2f`).
#[test]
fn a_replacing_cast_clears_the_last_ones_precast_kit() {
    const KIT: u32 = 3;
    for anim_id in [Some(123), None] {
        let mut app = app();
        let stages = VisualStages {
            precast: KIT,
            ..default()
        };
        let kit = VisualKit {
            id: KIT,
            anim_id,
            ..default()
        };
        app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
            HashMap::from([(VISUAL, stages)]),
            HashMap::from([(KIT, kit)]),
        )));
        let store = benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::default());
        let caster = app.world_mut().spawn(store).id();
        let mut route = |kinds: &[CastEventKind]| {
            for &kind in kinds {
                app.world_mut()
                    .write_message(cast_event(caster, SPELL, kind));
            }
            app.update();
            let clears = app
                .world_mut()
                .resource_mut::<Messages<super::KitEffectClear>>()
                .drain()
                .collect::<Vec<_>>();
            let ends = app
                .world_mut()
                .resource_mut::<Messages<SpellKitSound>>()
                .drain()
                .filter(|s| {
                    matches!(
                        s,
                        SpellKitSound::EndPrecast {
                            spell_id: SPELL,
                            ..
                        }
                    )
                })
                .count();
            (
                clears,
                ends,
                app.world().entity(caster).contains::<CastHold>(),
            )
        };
        let start = CastEventKind::Start { visuals: true };
        assert_eq!(route(&[start]), (vec![], 0, anim_id.is_some()));
        let clear = super::KitEffectClear {
            entity: caster,
            kit_id: KIT,
            spell_id: None,
            fade: None,
        };
        let replaced = route(&[CastEventKind::Replaced]);
        assert_eq!(replaced, (vec![clear], 1, false), "{anim_id:?}");
        route(&[start]);
        let both = route(&[CastEventKind::Replaced, start]);
        assert_eq!(both, (vec![clear], 1, anim_id.is_some()), "{anim_id:?}");
    }
}

/// A changed channel object, or an ended channel, clears the old spell's state, impact, caster-impact
/// and target-impact kits off the old object alone; no old object or spell clears nothing (`0x73a520`).
#[test]
fn channel_object_change_clears_only_the_previous_objects_four_kits() {
    use benilla_protocol::field::{FIELD_UNIT_CHANNEL_OBJECT, FIELD_UNIT_CHANNEL_SPELL};
    use benilla_session::net::{GuidIndex, ObjectStore};
    let store = |object, spell| {
        ObjectStore(
            benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                (FIELD_UNIT_CHANNEL_OBJECT, object),
                (FIELD_UNIT_CHANNEL_OBJECT + 1, 0),
                (FIELD_UNIT_CHANNEL_SPELL, spell),
            ])
            .into_created(benilla_protocol::messages::ObjectType::Unit),
        )
    };
    let mut app = app();
    let stages = VisualStages {
        impact: 1,
        state: 2,
        caster_impact: 5,
        target_impact: 6,
        cast: 7,
        ..default()
    };
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(VISUAL, stages)]),
        [1, 2, 5, 6, 7]
            .map(|id| (id, VisualKit { id, ..default() }))
            .into(),
    )));
    let old = app.world_mut().spawn(store(0, 0)).id();
    let new = app.world_mut().spawn(store(0, 0)).id();
    let mut index = GuidIndex::default();
    index.0.extend([(11, old), (12, new)]);
    app.insert_resource(index);
    let caster = app.world_mut().spawn(store(0, SPELL)).id();
    app.update();
    let mut change = |object, spell| {
        update_channel(&mut app, caster, store(object, spell));
        app.update();
        app.world_mut()
            .resource_mut::<Messages<super::KitEffectClear>>()
            .drain()
            .collect::<Vec<_>>()
    };
    assert!(change(11, SPELL).is_empty());
    assert!(change(11, SPELL).is_empty());
    let expected = [2, 1, 5, 6].map(|kit_id| super::KitEffectClear {
        entity: old,
        kit_id,
        spell_id: None,
        fade: None,
    });
    assert_eq!(change(12, SPELL), expected);
    assert_eq!(
        change(12, 0),
        expected.map(|clear| super::KitEffectClear {
            entity: new,
            ..clear
        })
    );
    assert!(change(99, SPELL).is_empty());
    assert!(change(11, SPELL).is_empty());
    assert_eq!(change(0, 0), expected);
}

/// A changed channel object stops the looping sound the old spell's state kit holds on the old
/// object, whatever spell plays it, with its aura still up (`0x73a557`, `0x6f885d`); the new
/// object's loop and another kit's stay.
#[test]
fn channel_object_change_stops_the_old_objects_kit_loop() {
    use benilla_protocol::field::{
        FIELD_OBJECT_TYPE, FIELD_UNIT_CHANNEL_OBJECT, FIELD_UNIT_CHANNEL_SPELL,
    };
    use benilla_session::net::{GuidIndex, ObjectStore};
    const STATE: u32 = 949;
    const OTHER: u32 = 950;
    let channel = |object| {
        ObjectStore(
            benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, 0x9),
                (FIELD_UNIT_CHANNEL_OBJECT, object),
                (FIELD_UNIT_CHANNEL_SPELL, SPELL),
            ])
            .into_created(benilla_protocol::messages::ObjectType::Unit),
        )
    };
    let mut app = app();
    let stages = VisualStages {
        state: STATE,
        ..default()
    };
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(
        HashMap::from([(VISUAL, stages)]),
        [STATE, OTHER]
            .map(|id| (id, VisualKit { id, ..default() }))
            .into(),
    )));
    let old = app.world_mut().spawn(unit_with_channel(0)).id();
    let new = app.world_mut().spawn(unit_with_channel(0)).id();
    let mut index = GuidIndex::default();
    index.0.extend([(11, old), (12, new)]);
    app.insert_resource(index);
    let caster = app.world_mut().spawn(channel(11)).id();
    app.update();
    let mut rig = crate::sound::LoopRig::new();
    let play = |entity, kit_sound, spell_id, kit_id| SpellKitSound::Play {
        entity,
        kit_sound,
        spell_id,
        kit_id,
        hold: Some(super::LoopHold::State),
    };
    rig.take([
        play(old, 1, SPELL, STATE),
        play(old, 2, SPELL + 1, STATE),
        play(old, 3, SPELL, OTHER),
        play(new, 1, SPELL, STATE),
    ]);
    app.world_mut()
        .resource_mut::<Messages<SpellKitSound>>()
        .clear();
    update_channel(&mut app, caster, channel(12));
    app.update();
    rig.take(
        app.world_mut()
            .resource_mut::<Messages<SpellKitSound>>()
            .drain(),
    );
    assert_eq!(rig.live(), [(old, 3, SPELL), (new, 1, SPELL)]);
}

/// A state kit's play adds its effect whatever the torso plays; it re-picks behind the add when that is
/// another anim (`0x73b30d`, `0x73b34b`), ahead of it over its spell's cast anim (`0x73b2bc`, `0x73b3fa`),
/// and not at all over its own (`0x73b328`).
#[test]
fn a_state_kits_play_says_where_it_re_picks() {
    use super::super::KitRepick;
    use bevy::ecs::system::RunSystemOnce;
    const SPELL: u32 = 9;
    const VISUAL: u32 = 90;
    const CAST_KIT: u32 = 91;
    const CAST_ANIM: u16 = 53;
    const ANIM: u16 = 14;
    for (torso, repick) in [
        (None, KitRepick::After),
        (Some(60), KitRepick::After),
        (Some(CAST_ANIM), KitRepick::Before),
        (Some(ANIM), KitRepick::None),
    ] {
        let mut w = World::new();
        w.init_resource::<Messages<super::BaseAnimRecompute>>();
        w.init_resource::<Messages<super::super::AnimKitEffectAdd>>();
        let entity = w.spawn_empty().id();
        w.run_system_once(
            move |mut recomputes: MessageWriter<super::BaseAnimRecompute>,
                  mut adds: MessageWriter<super::super::AnimKitEffectAdd>| {
                let cast = VisualStages {
                    cast: CAST_KIT,
                    ..Default::default()
                };
                let kit = |id, anim| VisualKit {
                    id,
                    anim_id: Some(anim),
                    ..Default::default()
                };
                let visuals = SpellVisualCatalog::from_tables(
                    HashMap::from([(VISUAL, cast)]),
                    HashMap::from([(CAST_KIT, kit(CAST_KIT, CAST_ANIM))]),
                );
                let spells = crate::frames::action::Spells {
                    catalog: SpellCatalog::from_displays(HashMap::from([(
                        SPELL,
                        SpellDisplay {
                            visual: VISUAL,
                            ..Default::default()
                        },
                    )])),
                    ..crate::frames::action::Spells::empty_for_tests()
                };
                super::play_state_kit_anim(
                    entity,
                    SPELL,
                    &kit(8, ANIM),
                    torso,
                    0,
                    &spells,
                    &visuals,
                    &mut recomputes,
                    &mut adds,
                );
            },
        )
        .unwrap();
        let adds: Vec<_> = w
            .resource_mut::<Messages<super::super::AnimKitEffectAdd>>()
            .drain()
            .map(|a| (a.effect.kit_id, a.repick))
            .collect();
        assert_eq!(adds, [(8, repick)], "torso {torso:?}");
        let recomputes = w.resource::<Messages<super::BaseAnimRecompute>>().len();
        assert_eq!(recomputes, usize::from(repick != KitRepick::None));
    }
}

/// Spells A, B and C, each with its own channel kit (sound and beam) and state kit; units 11 and 12
/// as channel objects and a caster channelling A at 11.
fn channel_edge_rig() -> (App, Entity, [Entity; 2]) {
    let mut app = app();
    let mut visuals = HashMap::new();
    let mut kits = HashMap::new();
    let mut displays = HashMap::new();
    for spell in [CHANNEL_A, CHANNEL_B, CHANNEL_C] {
        let (channel, state) = (spell + 100, spell + 200);
        visuals.insert(
            spell,
            VisualStages {
                channel,
                state,
                ..Default::default()
            },
        );
        let kit = VisualKit {
            sound: Some(channel),
            anim_id: Some(HOLD_ANIM),
            ..beam_kit(channel, 6)
        };
        kits.insert(channel, kit);
        kits.insert(
            state,
            VisualKit {
                id: state,
                ..Default::default()
            },
        );
        let display = SpellDisplay {
            visual: spell,
            ..Default::default()
        };
        displays.insert(spell, display);
    }
    app.insert_resource(SpellVisuals(SpellVisualCatalog::from_tables(visuals, kits)));
    app.insert_resource(crate::frames::action::Spells {
        catalog: SpellCatalog::from_displays(displays),
        ..crate::frames::action::Spells::empty_for_tests()
    });
    let objects = [0; 2].map(|_| app.world_mut().spawn(channel_store(0, 0)).id());
    let mut index = benilla_session::net::GuidIndex::default();
    index.0.extend([(11, objects[0]), (12, objects[1])]);
    app.insert_resource(index);
    let caster = app.world_mut().spawn(channel_store(11, CHANNEL_A)).id();
    app.update();
    channel_frame(&mut app);
    (app, caster, objects)
}

const CHANNEL_A: u32 = 1;
const CHANNEL_B: u32 = 2;
const CHANNEL_C: u32 = 3;

fn channel_store(object: u32, spell: u32) -> benilla_session::net::ObjectStore {
    use benilla_protocol::field::*;
    benilla_session::net::ObjectStore(
        benilla_protocol::ObjectFields::from_pairs(&[
            (FIELD_OBJECT_TYPE, 0x9),
            (FIELD_UNIT_CHANNEL_OBJECT, object),
            (FIELD_UNIT_CHANNEL_OBJECT + 1, 0),
            (FIELD_UNIT_CHANNEL_SPELL, spell),
        ])
        .into_created(benilla_protocol::messages::ObjectType::Unit),
    )
}

#[derive(Debug, Default, PartialEq)]
struct ChannelFrame {
    /// `(true, kit sound)` for a play, `(false, spell)` for a spell's end.
    sounds: Vec<(bool, u32)>,
    /// Each beam's spell.
    beams: Vec<u32>,
    /// Each kit cleared off a channel object, `(object, kit)`.
    object_clears: Vec<(Entity, u32)>,
}

/// What was written since the last call.
fn channel_frame(app: &mut App) -> ChannelFrame {
    let world = app.world_mut();
    let sounds = world
        .resource_mut::<Messages<SpellKitSound>>()
        .drain()
        .filter_map(|s| match s {
            SpellKitSound::Play { kit_sound, .. } => Some((true, kit_sound)),
            SpellKitSound::EndSpell { spell_id, .. } => Some((false, spell_id)),
            _ => None,
        })
        .collect();
    let beams = world
        .resource_mut::<Messages<super::ChainProcPlay>>()
        .drain()
        .map(|p| p.spell_id)
        .collect();
    let object_clears = world
        .resource_mut::<Messages<super::KitEffectClear>>()
        .drain()
        .map(|c| (c.entity, c.kit_id))
        .collect();
    ChannelFrame {
        sounds,
        beams,
        object_clears,
    }
}

const ENDS_A: (bool, u32) = (false, CHANNEL_A);
const PLAYS_A: (bool, u32) = (true, CHANNEL_A + 100);

/// An end and a start of the same channel in one frame run one after the other (`0x73f4f0`), and
/// the restart's models come after the end's clears.
#[test]
fn an_end_and_a_start_of_one_channel_in_a_frame_restart_its_kit() {
    let (mut app, caster, [old, _]) = channel_edge_rig();
    update_channel(&mut app, caster, channel_store(0, 0));
    update_channel(&mut app, caster, channel_store(11, CHANNEL_A));
    app.update();
    let frame = channel_frame(&mut app);
    assert_eq!(frame.sounds, [ENDS_A, PLAYS_A]);
    assert_eq!(frame.beams, [CHANNEL_A]);
    assert_eq!(frame.object_clears, [(old, CHANNEL_A + 200)]);
    assert_eq!(hold(&app, caster), Some(CHANNEL_A));
}

/// A to B to C in one frame clears B's kits from B's object, and B, over before the frame is
/// drawn, leaves no beam.
#[test]
fn a_channel_passed_over_within_a_frame_is_cleared_off_its_own_object() {
    let (mut app, caster, [first, second]) = channel_edge_rig();
    update_channel(&mut app, caster, channel_store(12, CHANNEL_B));
    update_channel(&mut app, caster, channel_store(11, CHANNEL_C));
    app.update();
    let frame = channel_frame(&mut app);
    assert_eq!(
        frame.object_clears,
        [(first, CHANNEL_A + 200), (second, CHANNEL_B + 200)]
    );
    assert_eq!(
        frame.sounds,
        [
            ENDS_A,
            (true, CHANNEL_B + 100),
            (false, CHANNEL_B),
            (true, CHANNEL_C + 100)
        ]
    );
    assert_eq!(frame.beams, [CHANNEL_C]);
}

/// A change of the object alone ends the spell on the caster and plays its kit again
/// (`0x73eb50`); a change of both in one update runs once, and in two updates twice.
#[test]
fn each_update_of_the_channel_fields_runs_the_handler_once() {
    let (mut app, caster, [first, _]) = channel_edge_rig();
    update_channel(&mut app, caster, channel_store(12, CHANNEL_A));
    app.update();
    let frame = channel_frame(&mut app);
    assert_eq!(frame.sounds, [ENDS_A, PLAYS_A]);
    assert_eq!(frame.beams, [CHANNEL_A]);
    assert_eq!(frame.object_clears, [(first, CHANNEL_A + 200)]);

    update_channel(&mut app, caster, channel_store(11, CHANNEL_B));
    app.update();
    assert_eq!(
        channel_frame(&mut app).sounds,
        [ENDS_A, (true, CHANNEL_B + 100)],
        "object and spell in one update"
    );

    let (mut app, caster, _) = channel_edge_rig();
    update_channel(&mut app, caster, channel_store(12, CHANNEL_A));
    update_channel(&mut app, caster, channel_store(12, CHANNEL_B));
    app.update();
    assert_eq!(
        channel_frame(&mut app).sounds,
        [ENDS_A, PLAYS_A, ENDS_A, (true, CHANNEL_B + 100)],
        "the object, then the spell"
    );
}

/// A create fires no field handler; a unit that comes into view channelling still shows it, once.
#[test]
fn a_new_unit_channelling_plays_its_kit_once() {
    let (mut app, ..) = channel_edge_rig();
    let unit = app.world_mut().spawn(channel_store(11, CHANNEL_A)).id();
    app.update();
    let frame = channel_frame(&mut app);
    assert_eq!(
        (frame.sounds, frame.beams),
        (vec![PLAYS_A], vec![CHANNEL_A])
    );
    assert_eq!(hold(&app, unit), Some(CHANNEL_A));
    app.update();
    assert_eq!(channel_frame(&mut app), ChannelFrame::default());

    // Created idle and set in the same frame.
    let unit = app.world_mut().spawn(channel_store(0, 0)).id();
    update_channel(&mut app, unit, channel_store(11, CHANNEL_A));
    app.update();
    assert_eq!(channel_frame(&mut app).sounds, [PLAYS_A]);
}
