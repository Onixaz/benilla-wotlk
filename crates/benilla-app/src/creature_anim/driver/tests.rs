//! Headless tests of [`super::drive_animations`] on synthetic units, across frames.

use crate::creature_anim::move_flags::MoveFlags;
use bevy::animation::graph::AnimationNodeIndex;
use bevy::animation::transition::AnimationTransitions;
use bevy::prelude::*;

use benilla_assets::{AnimClip, ModelAnimations};
use benilla_formats::{AnimDataCatalog, AnimEntry};

mod base_refusals;
mod move_events;

use super::super::{
    move_flags, AnimData, AnimDriver, CastHold, EmoteAnim, Engaged, FallStart, MovementState,
    SheathRequest, SheathSwapMessage, SwingMessage, Wielded, WoundAnim,
};
use super::drive_animations;
use crate::names::type_flags::{DO_NOT_PLAY_WOUND_ANIM, MORE_AUDIBLE, NO_FACTION_TOOLTIP};
use crate::net::NetCommands;
use benilla_protocol::ObjectFields;

/// A held non-weapon keeps Special1H(57): the substitution keys on an empty hand.
fn holding_a_non_weapon() -> Wielded {
    Wielded {
        main: Some((15, 0)), // ItemClass 15 = miscellaneous
        ..Default::default()
    }
}

fn clip(anim_id: u16, node: u32, looping: bool) -> AnimClip {
    AnimClip {
        anim_id,
        seq_index: 0,
        node: AnimationNodeIndex::new(node as usize),
        looping,
        duration: 1.0,
        move_speed: 0.0,
        blend_time: 0.15,
        bounds_center: Vec3::ZERO,
        bounds_radius: 0.0,
        bounds_min: Vec3::ZERO,
        bounds_max: Vec3::ZERO,
        events: Vec::new().into(),
        arm_nodes: None,
        upper_node: None,
        frequency: 0,
        replay: (0, 0),
        poses_bones: true,
    }
}

/// A spell hit's flinch with no kit.
fn flinch(entity: Entity) -> WoundAnim {
    WoundAnim {
        entity,
        seq: 0,
        after_kit: false,
    }
}

/// A staff caster: Stand, Run, the staff Ready idle and the precast hold, with a masked variant.
fn caster_model() -> ModelAnimations {
    let mut hold = clip(51, 3, true); // ReadySpellDirected, the precast hold
    hold.upper_node = Some(AnimationNodeIndex::new(5));
    ModelAnimations {
        graph: Handle::default(),
        clips: vec![
            clip(0, 1, true),  // Stand
            clip(28, 2, true), // Ready2HL, the staff Ready idle
            hold,
            clip(5, 4, true), // Run
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    }
}

/// The real 5875 rows: ReadySpellDirected's WeaponFlags force-stow (`&4`), Ready2HL's and
/// Attack1H's force-draw (`&0x20`).
fn catalog() -> AnimData {
    AnimData(AnimDataCatalog::from_rows([
        (
            0,
            AnimEntry {
                weapon_flags: 0,
                fallback: 0,
                flags: 0,
                behavior: 0,
                tier: 0,
            },
        ),
        (
            17,
            AnimEntry {
                weapon_flags: 0x20,
                fallback: 0,
                flags: 0,
                behavior: 0,
                tier: 0,
            },
        ),
        (
            28,
            AnimEntry {
                weapon_flags: 0x20,
                fallback: 0,
                flags: 0,
                behavior: 0,
                tier: 0,
            },
        ),
        (
            51,
            AnimEntry {
                weapon_flags: 4,
                fallback: 52,
                flags: 0,
                behavior: 0,
                tier: 0,
            },
        ),
    ]))
}

/// A timed cast's start: the hold it offers, and its precast's own play.
fn starts(app: &mut App, unit: Entity, hold: CastHold) {
    app.world_mut().entity_mut(unit).insert(hold);
    let id = hold.start_anim.unwrap_or(hold.anim_id);
    let mut play = precast_of(unit, id, hold.seq);
    play.play = hold.play;
    if hold.start_anim.is_some() {
        play.kind = super::super::PrecastKind::Start;
    }
    app.world_mut().write_message(play);
}

/// The play of a timed precast's anim (`0x73b389`).
fn precast_of(entity: Entity, anim_id: u16, seq: u64) -> super::super::PrecastAnim {
    super::super::PrecastAnim {
        entity,
        anim_id,
        seq,
        play: Default::default(),
        kind: super::super::PrecastKind::Hold { cast_kit: None },
    }
}

/// A bare `app.update()`'s clock step: nonzero, since a zero delta never ticks a transition.
const FRAME_STEP: std::time::Duration = std::time::Duration::from_millis(1);

/// The next frame's delta when a test asks for one; a resource, because `Time::advance_by` sets
/// the delta rather than adding to it.
#[derive(Resource, Default)]
struct NextStep(Option<std::time::Duration>);

fn step_clock(mut time: ResMut<Time>, mut next: ResMut<NextStep>) {
    time.advance_by(next.0.take().unwrap_or(FRAME_STEP));
}

/// Runs one frame whose delta is exactly `ms`.
fn advance(app: &mut App, ms: u64) {
    app.world_mut().resource_mut::<NextStep>().0 = Some(std::time::Duration::from_millis(ms));
    app.update();
}

fn app() -> App {
    let mut app = App::new();
    // The client's one `rand()` stream: the variation and replay rolls.
    app.init_resource::<benilla_assets::AnimRng>();
    // Completions tick only for units with a real graph asset. `TimePlugin` is off and the clock
    // is `step_clock`: a real-time delta lets a stalled frame run a whole fade out.
    app.add_plugins((
        MinimalPlugins.build().disable::<bevy::time::TimePlugin>(),
        AssetPlugin::default(),
        bevy::animation::AnimationPlugin,
    ));
    app.init_resource::<Time>();
    app.init_resource::<NextStep>();
    app.add_systems(bevy::app::First, step_clock);
    app.add_message::<crate::ui_session::InteractCue>();
    app.add_message::<SwingMessage>()
        .add_message::<crate::creature_anim::SwingImpact>()
        .add_message::<crate::creature_anim::DefenseAnim>()
        .add_message::<crate::creature_anim::SwingSlowdown>()
        .add_message::<EmoteAnim>()
        .add_message::<super::super::BaseAnimRecompute>()
        .add_message::<super::super::PrecastAnim>()
        .add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<WoundAnim>()
        .add_message::<SheathRequest>()
        .add_message::<SheathSwapMessage>();
    // A dead-letter net channel; the driver tolerates the dropped receiver.
    let (tx, _rx) = crossbeam_channel::unbounded();
    app.insert_resource(NetCommands(tx));
    app.init_resource::<crate::names::NameCache>();
    app.insert_resource(catalog());
    app.init_resource::<Mover>();
    app.add_systems(Update, (raise_move_events, drive_animations).chain());
    app
}

/// Whether [`raise_move_events`] stands in for the mover: off, a test stamps its own events.
#[derive(Resource)]
struct Mover(bool);

impl Default for Mover {
    fn default() -> Self {
        Self(true)
    }
}

/// A body with its movement word, its own or relayed, and its event stamp.
type Moved = (
    Entity,
    Option<&'static MovementState>,
    Option<&'static crate::net::RemoteMotion>,
    Option<&'static mut crate::net::MoveEventCue>,
);

/// The mover's side of a word a test writes: the event 12340 raises for a flag's change
/// (`0x73ed10`), and the landing of a fall that ended (`0x73d2b0`), one a new jump follows in the
/// same frame too.
fn raise_move_events(
    mover: Res<Mover>,
    mut last: Local<bevy::platform::collections::HashMap<Entity, (MoveFlags, Option<FallStart>)>>,
    mut q: Query<Moved>,
    mut commands: Commands,
) {
    use crate::creature_anim::move_event::{Found, Landed};
    // Both the start and the stop of these are events; of a root only the start is (`0x73ef06`).
    let both = move_flags::DIRECTIONS
        | move_flags::LEFT
        | move_flags::RIGHT
        | move_flags::SWIMMING
        | move_flags::ASCENDING
        | move_flags::DESCENDING
        | move_flags::FLYING
        | move_flags::DISABLE_GRAVITY;
    for (e, own, relayed, cue) in &mut q {
        let own = own.map(|m| (m.flags, m.fall, m.base_speed.unwrap_or(m.speed)));
        let relayed = relayed.map(|r| (r.flags, r.fall, r.base_speed.unwrap_or(r.speed)));
        let (now, fall, speed) = own.or(relayed).unwrap_or_default();
        let Some((was, fell)) = last.insert(e, (now, fall)) else {
            continue;
        };
        let changed = MoveFlags::from_bits(now.bits() ^ was.bits());
        let walks = changed.intersects(move_flags::WALKING)
            && super::super::move_event::run_mode_repicks(now.bits());
        let roots = changed.intersects(move_flags::ROOT) && now.intersects(move_flags::ROOT);
        let ends = !now.intersects(move_flags::FALLING) || (fell.is_some() && fall != fell);
        let loud = fell.is_some() || was.intersects(move_flags::FALLING_FAR);
        let landed = (was.intersects(move_flags::FALLING) && ends).then(|| Landed {
            stamp: crate::net::MoveEventCue::stamp(),
            flags: MoveFlags::from_bits(now.bits() & !move_flags::FALLING.bits()),
            speed,
            loud,
            repicks: !loud && changed.bits() & 0x40f != 0,
        });
        let event = changed.intersects(both) || walks || roots;
        if mover.0 && (event || landed.is_some()) {
            let found = Found {
                landed,
                ..Default::default()
            };
            let told = if event {
                crate::net::MoveEventCue::finding(found)
            } else {
                crate::net::MoveEventCue(0, found)
            };
            match cue {
                Some(mut cue) => cue.tell(told),
                None => {
                    commands.entity(e).insert(told);
                }
            }
        }
    }
}

/// vmangos sets every creature's sheath to melee at spawn (`Creature.cpp:605`), so the hold clip's
/// force-stow is what stows a caster's staff.
#[test]
fn stationary_cast_hold_stows_an_engaged_casters_weapon() {
    let mut app = app();
    let unit = app
        .world_mut()
        .spawn((
            caster_model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            Engaged(0),
            Wielded {
                main: Some((2, 0xa)), // class 2 subclass 10: a staff
                off: None,
                ranged: None,
                main_sheath: 2,
                off_sheath: 0,
                ..Default::default()
            },
        ))
        .id();
    let sheath = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .sheath_state()
    };

    app.update();
    assert_eq!(sheath(&app), Some(1), "engaged Ready idle draws");

    starts(
        &mut app,
        unit,
        CastHold {
            ranged: false,
            start_anim: None,
            seq: 0,
            play: Default::default(),
            anim_id: 51,
            spell_id: 20793,
        },
    );
    app.update();
    assert_eq!(sheath(&app), Some(0), "the cast hold stows the staff");

    app.world_mut().entity_mut(unit).remove::<CastHold>();
    app.update();
    assert_eq!(sheath(&app), Some(1), "drawn again once the cast resolves");
}

/// A drained emote queue's restore waits for the body clip's own end, then snaps PREV back.
#[test]
fn a_drained_emote_queue_restores_the_sheath_at_the_body_clips_end() {
    let mut app = app();
    // No clips: Gait holds no window, and a one-shot counts as finished the frame it plays.
    let mut model = caster_model();
    model.clips.clear();
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            crate::net::SelfPlayer,
            MovementState::default(),
        ))
        .id();
    app.update(); // settle: Stand, stowed
    {
        let mut drv = app.world_mut().get_mut::<AnimDriver>(unit).unwrap();
        drv.commit_sheath(1);
        drv.commit_sheath(0);
        drv.sheath_restore = true;
    }
    let drv = |app: &App| {
        let d = app.world().entity(unit).get::<AnimDriver>().unwrap();
        (d.sheath_state(), d.sheath_prev, d.sheath_restore)
    };
    app.update();
    assert_eq!(drv(&app), (Some(0), 1, true), "no clip end, no restore");

    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 60,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    assert_eq!(drv(&app), (Some(1), 0, false), "PREV back, the flag spent");
}

/// The reconcile runs only inside the animation play call, so a playless frame keeps the stow.
#[test]
fn moving_cast_hold_keeps_its_stow_between_plays() {
    let mut app = app();
    let unit = app
        .world_mut()
        .spawn((
            caster_model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            Engaged(0),
            Wielded {
                main: Some((2, 0xa)),
                off: None,
                ranged: None,
                main_sheath: 2,
                off_sheath: 0,
                ..Default::default()
            },
            MovementState {
                speed: 7.0,
                flags: move_flags::FORWARD,
                ..Default::default()
            },
        ))
        .id();
    let sheath = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .sheath_state()
    };

    app.update();
    assert_eq!(sheath(&app), Some(1), "engaged runner draws");

    starts(
        &mut app,
        unit,
        CastHold {
            ranged: false,
            start_anim: None,
            seq: 0,
            play: Default::default(),
            anim_id: 51,
            spell_id: 20793,
        },
    );
    app.update();
    assert_eq!(sheath(&app), Some(0), "the masked hold's retake stows");

    for _ in 0..3 {
        app.update();
        assert_eq!(sheath(&app), Some(0), "no play — the stow persists");
    }

    app.world_mut().entity_mut(unit).remove::<CastHold>();
    app.update();
    assert_eq!(sheath(&app), Some(0), "released mid-run — no play yet");

    app.world_mut().entity_mut(unit).remove::<MovementState>();
    app.update();
    assert_eq!(sheath(&app), Some(1), "the stop's Ready play re-draws");
}

/// A fidgeter on real clip assets: Stand's zero-frequency head and max-frequency look-around (the
/// LCG's first roll, 38, lands on it) and a short ShuffleLeft. Nodes: head, look, shuffle.
fn spawn_fidgeter(app: &mut App) -> (Entity, Vec<AnimationNodeIndex>) {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    const STAND_SPAN: f32 = 4.0;
    const SHUFFLE_SPAN: f32 = 0.1;
    let handles: Vec<_> = [STAND_SPAN, STAND_SPAN, SHUFFLE_SPAN]
        .iter()
        .map(|d| {
            let mut c = AnimationClip::default();
            c.set_duration(*d);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let seq = |id: u16, node, duration: f32, frequency: u16| AnimClip {
        node,
        duration,
        blend_time: 0.0,
        frequency,
        replay: (0, 0),
        ..clip(id, 0, true)
    };
    let anims = ModelAnimations {
        graph: graph_handle.clone(),
        clips: vec![
            seq(0, nodes[0], STAND_SPAN, 0),     // Stand, the head
            seq(0, nodes[1], STAND_SPAN, 32767), // Stand, the rare look-around
            seq(11, nodes[2], SHUFFLE_SPAN, 0),  // ShuffleLeft
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            anims,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
        ))
        .id();
    (unit, nodes)
}

/// A relaxed arm rolls its variation (`variationIdx = −1`), and the shuffle, released at its own
/// window's end since the reference's per-frame turn tail cannot stop it, re-rolls Stand.
#[test]
fn relaxed_base_arms_roll_variations_and_the_shuffle_drives_them() {
    let mut app = app();
    let (unit, nodes) = spawn_fidgeter(&mut app);
    let active = |app: &App, node: AnimationNodeIndex| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(node)
            .is_some()
    };
    let gait = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().gait;

    app.update();
    assert_eq!(gait(&app), Some(0));
    assert!(active(&app, nodes[1]), "the rolled variation is what armed");
    assert!(!active(&app, nodes[0]), "not the head");

    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::FacingStep(0.3));
    app.update();
    assert_eq!(gait(&app), Some(11), "stepping yaw → ShuffleLeft");

    app.world_mut()
        .entity_mut(unit)
        .remove::<crate::net::FacingStep>();
    advance(&mut app, 25);
    assert_eq!(
        gait(&app),
        Some(11),
        "the settle does not release the shuffle"
    );

    for _ in 0..6 {
        advance(&mut app, 25);
    }
    assert_eq!(gait(&app), Some(0), "the completed window → back to Stand");
    assert!(
        active(&app, nodes[0]) || active(&app, nodes[1]),
        "some Stand variation re-armed"
    );
}

/// An engaged unit's base arms keep the head: the reference's arm helper re-zeroes the variation.
#[test]
fn engaged_base_arms_keep_the_head_variation() {
    let mut app = app();
    let (unit, nodes) = spawn_fidgeter(&mut app);
    app.world_mut().entity_mut(unit).insert(Engaged(0));
    app.update();
    let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
    // No weapon: the Ready pick resolves down to Stand.
    assert!(player.animation(nodes[0]).is_some(), "the head variation");
    assert!(
        player.animation(nodes[1]).is_none(),
        "no roll while engaged"
    );
}

/// The sheath reconcile tests the requested id, so a model that plays Stand for the hold stows.
#[test]
fn cast_hold_stows_even_when_the_model_lacks_the_spell_anims() {
    let mut app = app();
    // A gnoll's shape: Stand and a Ready idle, no 51, and a baked lookup sending 51 to Stand.
    let mut lookup = vec![
        benilla_formats::PlayableAnim {
            resolved_id: 0,
            dir_flags: 0,
        };
        64
    ];
    lookup[26].resolved_id = 26;
    let model = ModelAnimations {
        graph: Handle::default(),
        clips: vec![clip(0, 1, true), clip(26, 2, true)],
        hand_close: [None, None],
        playable_animation_lookup: lookup,
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            Engaged(0),
            Wielded {
                main: Some((2, 0xa)),
                off: None,
                ranged: None,
                main_sheath: 2,
                off_sheath: 0,
                ..Default::default()
            },
        ))
        .id();
    let sheath = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .sheath_state()
    };

    app.update();
    assert_eq!(sheath(&app), Some(1), "engaged Ready draws");

    starts(
        &mut app,
        unit,
        CastHold {
            ranged: false,
            start_anim: None,
            seq: 0,
            play: Default::default(),
            anim_id: 51,
            spell_id: 20792,
        },
    );
    app.update();
    assert_eq!(
        sheath(&app),
        Some(0),
        "the requested hold id stows regardless of the playback fallback"
    );

    app.world_mut().entity_mut(unit).remove::<CastHold>();
    app.update();
    assert_eq!(sheath(&app), Some(1), "re-drawn once the cast resolves");
}

/// A spell flinch is the wound play at severity 0: a decaying overlay, the base left untouched.
#[test]
fn spell_impact_wound_rides_the_secondary_slot() {
    let mut app = app();
    let model = ModelAnimations {
        graph: Handle::default(),
        clips: vec![
            clip(0, 1, true),  // Stand
            clip(8, 2, false), // StandWound, the unengaged severity-0 pick
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
        ))
        .id();

    app.update(); // settle: Stand holds the gait slot
    fn drv(app: &App, unit: Entity) -> &AnimDriver {
        app.world().entity(unit).get::<AnimDriver>().unwrap()
    }
    assert!(drv(&app, unit).wound.is_none());
    let gait_before = drv(&app, unit).gait;

    app.world_mut().write_message(flinch(unit));
    app.update();
    assert!(
        drv(&app, unit).wound.is_some(),
        "the spell flinch armed the secondary slot"
    );
    assert_eq!(
        drv(&app, unit).gait,
        gait_before,
        "the base track is untouched — a decaying overlay, not a replace"
    );
}

/// A spell flinch is severity 0, so the wound pick takes CombatWound(9) engaged, StandWound(8) not.
#[test]
fn spell_flinch_picks_the_wound_by_engagement() {
    fn model() -> ModelAnimations {
        ModelAnimations {
            graph: Handle::default(),
            clips: vec![
                clip(0, 1, true),   // Stand
                clip(8, 2, false),  // StandWound
                clip(9, 3, false),  // CombatWound
                clip(10, 4, false), // CombatCritical, never a spell flinch
            ],
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }
    let mut app = app();
    let engaged = app
        .world_mut()
        .spawn((
            model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            Engaged(0),
        ))
        .id();
    let idle = app
        .world_mut()
        .spawn((
            model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
        ))
        .id();
    app.update(); // settle both bases
    app.world_mut().write_message(flinch(engaged));
    app.world_mut().write_message(flinch(idle));
    app.update();
    let node = |e: Entity| {
        app.world()
            .entity(e)
            .get::<AnimDriver>()
            .unwrap()
            .wound
            .map(|w| w.node.index())
    };
    assert_eq!(node(engaged), Some(3), "engaged: CombatWound(9)");
    assert_eq!(node(idle), Some(2), "unengaged: StandWound(8)");
}

/// A wound flinch is a secondary blend on its bone (`0x82b280` reads the bone state's primary
/// sequence word at `+0x44`), so the driver's `SecondaryAnimNodes` write leaves the attachment
/// record byte sampling the base sequence, not the wound's masked node.
#[test]
fn the_attachment_byte_ignores_the_wound_nodes_masked_secondary_sequence() {
    use benilla_world::rig_anim::{AnimParked, SecondaryAnimNodes};
    use benilla_world::scene_list::{AttachedSlot, AttachmentVisibility, SceneAnimLinked};
    use bevy::animation::graph::AnimationNodeIndex;

    let mut app = app();
    app.init_asset::<benilla_assets::WmoModel>();
    app.init_resource::<benilla_world::view::ViewDistance>();
    app.add_message::<crate::creature_anim::AnimSoundEvent>();
    crate::scene_keys::plugin(&mut app);

    let base_node = AnimationNodeIndex::new(1);
    let wound_node = AnimationNodeIndex::new(2);
    let mut pose = benilla_assets::PoseSource {
        bone_masks: vec![0, 0],
        ..Default::default()
    };
    pose.set_node(base_node, 0, 0);
    pose.set_node(wound_node, 1, 1 << 2);
    pose.set_node_seq(base_node, 0);
    let mut stand = clip(0, 1, true);
    stand.seq_index = 0;
    let mut wound = clip(8, 2, false);
    wound.seq_index = 1;
    let model = ModelAnimations {
        graph: Handle::default(),
        clips: vec![stand, wound],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: std::sync::Arc::new(pose),
    };
    let constant = |v: f32| benilla_formats::KeyAnim {
        period: 0.0,
        step: true,
        wrap: true,
        gseq: false,
        keys: vec![(0.0, v)],
    };
    let loops = benilla_formats::SeqLoops::new(vec![Some(constant(1.0)), Some(constant(0.0))])
        .expect("a loop");
    let track = AttachmentVisibility(std::sync::Arc::new(
        benilla_formats::AttachmentVisibility::with_bones(vec![Some((1, loops))]),
    ));
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            SecondaryAnimNodes::default(),
            SceneAnimLinked(true),
            track,
        ))
        .id();
    let child = app
        .world_mut()
        .spawn((
            Transform::default(),
            GlobalTransform::default(),
            Visibility::default(),
            benilla_world::model_fade::ParentModel(unit),
            AttachedSlot(0),
            AnimationPlayer::default(),
        ))
        .id();
    let parked = |app: &App| app.world().entity(child).contains::<AnimParked>();
    let hidden =
        |app: &App| app.world().entity(child).get::<Visibility>() == Some(&Visibility::Hidden);
    app.update();
    assert!(!parked(&app) && !hidden(&app), "the base sequence shows");
    app.world_mut().write_message(flinch(unit));
    app.update();
    assert_eq!(
        app.world()
            .get::<SecondaryAnimNodes>(unit)
            .expect("the driver writes the secondaries")
            .nodes[0],
        Some(wound_node),
        "the real driver write armed the wound node as the bone's secondary"
    );
    assert!(
        !parked(&app) && !hidden(&app),
        "the record byte samples the base sequence, not the wound's masked secondary"
    );
}

/// A CharProc-11 rate-override node refuses every flinch, by its presence: kit 3071 at rate 1.0
/// closes the gate like a freeze at 0.0.
#[test]
fn a_rate_override_node_refuses_the_wound() {
    fn model() -> ModelAnimations {
        ModelAnimations {
            graph: Handle::default(),
            clips: vec![clip(0, 1, true), clip(8, 2, false)],
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }
    let mut app = app();
    let spawn = |app: &mut App, nodes: Option<crate::aura_visual::AuraNodes>| {
        let mut e = app.world_mut().spawn((
            model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
        ));
        if let Some(n) = nodes {
            e.insert(n);
        }
        e.id()
    };
    let frozen = spawn(
        &mut app,
        Some(crate::aura_visual::AuraNodes::with_rate_node_for_tests(
            11958, 0.0,
        )),
    );
    let held_at_one = spawn(
        &mut app,
        Some(crate::aura_visual::AuraNodes::with_rate_node_for_tests(
            3071, 1.0,
        )),
    );
    let free = spawn(&mut app, None);
    app.update();
    for e in [frozen, held_at_one, free] {
        app.world_mut().write_message(flinch(e));
    }
    app.update();
    let wounded = |e: Entity| {
        app.world()
            .entity(e)
            .get::<AnimDriver>()
            .unwrap()
            .wound
            .is_some()
    };
    assert!(
        !wounded(frozen),
        "Ice Block's rate-0 node refuses the flinch"
    );
    assert!(
        !wounded(held_at_one),
        "the gate is the node, not the rate: a 1.0 node refuses too"
    );
    assert!(wounded(free), "no node: the flinch lays as before");
}

/// A `$HIT` key's wound (`0x736640` at `0x6f7b5e`) is posed at its first frame in the frame the key
/// fires, behind the scene's clock (`0x81c9cd`), and once; a dead unit, a template that refuses it
/// and a rate node (`0x736672`, `0x736690`) take none.
#[test]
fn a_keys_wound_is_posed_at_its_start_the_frame_the_key_fires() {
    use super::wound::{play_key_wounds, KeyWound};
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    const ENTRY: u16 = 3;
    const STOIC: u32 = 1783;
    const PLAIN: u32 = 69;
    let mut app = app();
    app.add_message::<KeyWound>().add_systems(
        PostUpdate,
        play_key_wounds.after(bevy::app::AnimationSystems),
    );
    app.world_mut()
        .resource_mut::<crate::names::NameCache>()
        .insert_creature(
            STOIC,
            Some(crate::names::CreatureRecord {
                type_flags: DO_NOT_PLAY_WOUND_ANIM,
                ..Default::default()
            }),
        );
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let mut c = AnimationClip::default();
            c.set_duration(1.0);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let spawn = |app: &mut App, entry: u32, health: u32| {
        let clips = [(0, true), (1, false), (6, true), (8, false)]
            .iter()
            .zip(&nodes)
            .map(|(&(id, looping), &node)| AnimClip {
                node,
                ..clip(id, 0, looping)
            })
            .collect();
        app.world_mut()
            .spawn((
                ModelAnimations {
                    graph: graph.clone(),
                    clips,
                    hand_close: [None, None],
                    playable_animation_lookup: Vec::new(),
                    animation_lookup: Vec::new(),
                    global_bones: Vec::new(),
                    first_seq: None,
                    pose: Default::default(),
                },
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimationGraphHandle(graph.clone()),
                AnimDriver::default(),
                benilla_world::rig_anim::SecondaryAnimNodes::default(),
                crate::net::ObjectStore(ObjectFields::from_pairs(&[
                    (ENTRY, entry),
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, health),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                ])),
            ))
            .id()
    };
    let free = spawn(&mut app, PLAIN, 100);
    let dead = spawn(&mut app, PLAIN, 0);
    let stoic = spawn(&mut app, STOIC, 100);
    let iced = spawn(&mut app, PLAIN, 100);
    app.world_mut().entity_mut(iced).insert(
        crate::aura_visual::AuraNodes::with_rate_node_for_tests(11958, 0.0),
    );
    advance(&mut app, 16);

    // The key fires in the frame's effect walk, behind the unit's own pass.
    app.add_systems(
        PostUpdate,
        (move |mut out: MessageWriter<KeyWound>, mut fired: Local<bool>| {
            if !std::mem::replace(&mut *fired, true) {
                out.write_batch([free, dead, stoic, iced].map(|entity| KeyWound { entity }));
            }
        })
        .before(play_key_wounds),
    );
    advance(&mut app, 16);
    let at = |app: &App, e: Entity| {
        let node = app.world().get::<AnimDriver>(e).unwrap().wound?.node;
        let player = app.world().get::<AnimationPlayer>(e).unwrap();
        Some(player.animation(node).unwrap().seek_time())
    };
    assert_eq!(at(&app, free), Some(0.0), "laid this frame, at its start");
    let secondary = app
        .world()
        .get::<benilla_world::rig_anim::SecondaryAnimNodes>(free);
    assert!(
        secondary.unwrap().nodes[0].is_some(),
        "noted a secondary blend before the pose is read"
    );
    assert_eq!([dead, stoic, iced].map(|e| at(&app, e)), [None; 3]);
    advance(&mut app, 16);
    assert_eq!(at(&app, free), Some(0.016), "played once, and on its way");
}

/// The whiff's 0.5× touches swings only, not a kit special in the same `Mode::Swing` slot.
#[test]
fn whiff_slowdown_spares_a_non_swing_oneshot() {
    let mut app = app();
    let model = || ModelAnimations {
        graph: Handle::default(),
        clips: vec![
            clip(0, 1, true),   // Stand
            clip(57, 2, false), // Special1H, Eviscerate's kit anim
            clip(16, 3, false), // AttackUnarmed
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let spinner = app
        .world_mut()
        .spawn((
            model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            holding_a_non_weapon(),
        ))
        .id();
    let swinger = app
        .world_mut()
        .spawn((
            model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            holding_a_non_weapon(),
        ))
        .id();
    app.update(); // settle: Stand holds both gait slots

    app.world_mut().write_message(EmoteAnim {
        entity: spinner,
        anim_id: 57,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.world_mut().write_message(SwingMessage {
        attacker: swinger,
        victim: None,
        hit_info: 0,
        victim_state: 2, // dodge, a whiff
        damage: 0,
        displayed: true,
        school: 1,
        seq: 2,
    });
    app.update();
    app.world_mut()
        .write_message(crate::creature_anim::SwingSlowdown(spinner));
    app.world_mut()
        .write_message(crate::creature_anim::SwingSlowdown(swinger));
    app.update();

    let speed = |app: &App, unit: Entity, node: u32| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(AnimationNodeIndex::new(node as usize))
            .expect("one-shot in flight")
            .speed()
    };
    assert_eq!(
        speed(&app, spinner, 2),
        1.0,
        "the special is not a swing — the whiff must not drag it"
    );
    assert_eq!(
        speed(&app, swinger, 3),
        0.5,
        "the real swing keeps the verified half-speed follow-through"
    );
}

/// The combat fast path: the first in wire order doubles, the second parks.
#[test]
fn same_frame_collision_fast_paths_the_second_combat_clip() {
    let mut app = app();
    let model = || ModelAnimations {
        graph: Handle::default(),
        clips: vec![
            clip(0, 1, true),   // Stand
            clip(57, 2, false), // Special1H, Eviscerate's kit anim
            clip(16, 3, false), // the bare-hands swing
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let mut unit = || {
        app.world_mut()
            .spawn((
                model(),
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                holding_a_non_weapon(),
            ))
            .id()
    };
    let spin_last = unit();
    let swing_last = unit();
    app.update(); // settle: Stand holds both gait slots

    // spin_last: the swing arrives first on the wire.
    app.world_mut().write_message(SwingMessage {
        attacker: spin_last,
        victim: None,
        hit_info: 0x2,
        victim_state: 1,
        damage: 21,
        displayed: true,
        school: 1,
        seq: 1,
    });
    app.world_mut().write_message(EmoteAnim {
        entity: spin_last,
        anim_id: 57,
        seq: 2,
        via_player: false,
        play: Default::default(),
    });
    // swing_last: the spin arrives first.
    app.world_mut().write_message(EmoteAnim {
        entity: swing_last,
        anim_id: 57,
        seq: 3,
        via_player: false,
        play: Default::default(),
    });
    app.world_mut().write_message(SwingMessage {
        attacker: swing_last,
        victim: None,
        hit_info: 0x2,
        victim_state: 1,
        damage: 21,
        displayed: true,
        school: 1,
        seq: 4,
    });
    app.update();

    fn drv(app: &App, unit: Entity) -> &AnimDriver {
        app.world().entity(unit).get::<AnimDriver>().unwrap()
    }
    let speed = |app: &App, unit: Entity, node: u32| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(AnimationNodeIndex::new(node as usize))
            .expect("armed clip in flight")
            .speed()
    };
    assert_eq!(
        drv(&app, spin_last).mode,
        super::super::select::Mode::Swing {
            id: 16,
            under: None,
        },
        "the first arrival holds the body"
    );
    assert_eq!(drv(&app, spin_last).deferred, Some(57), "the spin parks");
    assert_eq!(speed(&app, spin_last, 3), 2.0, "the armed swing doubles");
    assert_eq!(
        drv(&app, swing_last).mode,
        super::super::select::Mode::Swing {
            id: 57,
            under: None,
        },
        "the spin holds the body through the later swing"
    );
    assert_eq!(drv(&app, swing_last).deferred, Some(16), "the swing parks");
    assert_eq!(speed(&app, swing_last, 2), 2.0, "the spin doubles");
}

/// The base recompute's `+0xb88` read plays a parked clip, at normal rate, once no one-shot is
/// live. The cache is set by hand: these stand-in clips never complete.
#[test]
fn deferred_combat_clip_plays_once_the_body_frees() {
    let mut app = app();
    let model = ModelAnimations {
        graph: Handle::default(),
        clips: vec![
            clip(0, 1, true),   // Stand
            clip(16, 3, false), // the bare-hands swing
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
        ))
        .id();
    app.update(); // settle: Stand holds the gait slot
    app.world_mut()
        .entity_mut(unit)
        .get_mut::<AnimDriver>()
        .unwrap()
        .deferred = Some(16);
    app.update();
    let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
    assert_eq!(
        drv.mode,
        super::super::select::Mode::Swing {
            id: 16,
            under: None,
        },
        "the parked swing armed"
    );
    assert_eq!(drv.deferred, None, "the cache is consumed");
    let speed = app
        .world()
        .entity(unit)
        .get::<AnimationPlayer>()
        .unwrap()
        .animation(AnimationNodeIndex::new(3))
        .expect("swing in flight")
        .speed();
    assert_eq!(speed, 1.0, "a consumed clip plays at normal rate");
}

/// A move event re-arms the base over a full-body one-shot; none lets it finish.
#[test]
fn a_movement_flag_change_cuts_a_full_body_oneshot_immediately() {
    let mut app = app();
    let model = || ModelAnimations {
        graph: Handle::default(),
        clips: vec![
            clip(0, 1, true),   // Stand
            clip(5, 2, true),   // Run
            clip(16, 3, false), // the bare-hands swing, 1.0 s
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            MovementState::default(),
        ))
        .id();
    app.update(); // settle: Stand
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;

    app.world_mut().write_message(SwingMessage {
        attacker: unit,
        victim: None,
        hit_info: 0x2,
        victim_state: 1,
        damage: 21,
        displayed: true,
        school: 1,
        seq: 1,
    });
    app.update();
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Swing {
            id: 16,
            under: None,
        },
        "standing swing holds the base track"
    );

    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        ..Default::default()
    });
    app.update();
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Gait,
        "the movement-flag change cuts the swing to the gait immediately"
    );

    app.world_mut()
        .entity_mut(unit)
        .insert(MovementState::default());
    app.update(); // the return to standing re-picks the idle
    app.world_mut().write_message(SwingMessage {
        attacker: unit,
        victim: None,
        hit_info: 0x2,
        victim_state: 1,
        damage: 21,
        displayed: true,
        school: 1,
        seq: 2,
    });
    app.update();
    app.update();
    assert!(
        matches!(mode(&app), super::super::select::Mode::Swing { id: 16, .. }),
        "steady flags let the clip play out"
    );
}

/// The cast pin's split test is `0x2e0000f` (`0x723fe0`), never the turn bits.
#[test]
fn turning_in_place_never_unpins_the_stationary_cast_hold() {
    let mut app = app();
    let mut model = caster_model();
    model.clips.push(clip(11, 7, true)); // ShuffleLeft
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            MovementState::default(),
            CastHold {
                ranged: false,
                start_anim: None,
                seq: 0,
                play: Default::default(),
                anim_id: 51,
                spell_id: 116,
            },
        ))
        .id();
    let playing = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .playing()
    };

    app.update();
    assert_eq!(playing(&app), (Some(51), None), "stationary: the hold pins");

    for frame in 0..6u32 {
        let flags = if frame % 2 == 0 {
            move_flags::LEFT
        } else {
            MoveFlags::empty()
        };
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags,
            ..Default::default()
        });
        app.update();
        assert_eq!(
            playing(&app),
            (Some(51), None),
            "turn flap frame {frame}: pinned full-body, no overlay"
        );
    }

    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 7.0,
        ..Default::default()
    });
    app.update();
    let (base, overlay) = playing(&app);
    assert_ne!(base, Some(51), "a translating caster leaves the pin");
    assert_eq!(overlay, Some(51), "…and loops the hold masked on the torso");
}

/// JumpStart plays out over a swim re-latch; a ground landing still cuts it, stilled.
#[test]
fn the_swim_relatch_holds_the_kick_but_a_ground_cut_freezes_it() {
    let mut app = app();
    let model = || ModelAnimations {
        graph: Handle::default(),
        clips: vec![
            clip(0, 1, true),   // Stand
            clip(41, 2, true),  // SwimIdle
            clip(42, 3, true),  // Swim
            clip(37, 4, false), // JumpStart, the kick
            clip(38, 5, true),  // Jump hang
            clip(39, 6, false), // JumpEnd
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            MovementState::default(),
        ))
        .id();
    app.update(); // settle: Stand
    let drv = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;

    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING | move_flags::FORWARD,
        vertical_speed: 9.0,
        fall: Some(FallStart::Jump(1)),
        speed: 4.7,
        ..Default::default()
    });
    app.update();
    assert_eq!(
        drv(&app),
        super::super::select::Mode::Entering(super::super::select::Special::Jump),
        "the upward launch enters the JumpStart bracket"
    );

    // Swim re-latches mid-kick.
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::SWIMMING | move_flags::FORWARD,
        speed: 4.7,
        ..Default::default()
    });
    app.update();
    app.update();
    assert_eq!(
        drv(&app),
        super::super::select::Mode::Entering(super::super::select::Special::Jump),
        "the re-latch holds the kick — the swim gait waits for its end"
    );
    let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
    let kick = player
        .animation(AnimationNodeIndex::new(4))
        .expect("the held JumpStart is still the armed clip");
    assert_eq!(
        kick.speed(),
        1.0,
        "held, not frozen — the kick keeps playing"
    );

    // Landing on a bank instead.
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: MoveFlags::empty(),
        ..Default::default()
    });
    app.update();
    assert_eq!(
        drv(&app),
        super::super::select::Mode::Land {
            id: 39,
            flags: MoveFlags::empty()
        },
        "a stopped ground landing picks JumpEnd"
    );
    let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
    let kick = player
        .animation(AnimationNodeIndex::new(4))
        .expect("the cut JumpStart still fades under the transition");
    assert_eq!(
        kick.speed(),
        0.0,
        "the ground cut is FROZEN mid-pose: its speed is 0"
    );
}

/// A remote unit kneels on `UNIT_FLAG_LOOTING`; moving outranks it.
#[test]
fn unit_flag_looting_kneels_stationary_units_only() {
    use benilla_protocol::messages::ObjectFields;

    let mut app = app();
    let model = ModelAnimations {
        graph: Handle::default(),
        clips: vec![clip(0, 1, true), clip(50, 2, false), clip(5, 3, true)],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            crate::net::ObjectStore(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                0x400,
            )])),
        ))
        .id();
    let gait = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().gait;

    app.update();
    assert_eq!(gait(&app), Some(50), "looting kneels");

    app.world_mut().entity_mut(unit).insert(MovementState {
        speed: 7.0,
        flags: move_flags::FORWARD,
        ..Default::default()
    });
    app.update();
    assert_eq!(gait(&app), Some(5), "a moving looter runs");

    app.world_mut().entity_mut(unit).remove::<MovementState>();
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::ObjectStore(ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_FLAGS,
            0,
        )])));
    app.update();
    assert_eq!(gait(&app), Some(0), "released — back to Stand");
}

/// The self unit kneels off its loot latch (`[player+0x1d28]`), not the flag.
#[test]
fn the_self_kneel_rides_the_loot_latch_not_the_flag() {
    use benilla_protocol::messages::ObjectFields;

    let mut app = app();
    app.init_resource::<crate::ui_loot::LootKneel>();
    let model = ModelAnimations {
        graph: Handle::default(),
        clips: vec![clip(0, 1, true), clip(50, 2, false), clip(5, 3, true)],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    // The descriptor flag is set, the latch empty.
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            crate::net::SelfPlayer,
            crate::net::ObjectStore(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_FLAGS,
                0x400,
            )])),
            MovementState::default(),
        ))
        .id();
    let gait = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().gait;

    app.update();
    assert_eq!(
        gait(&app),
        Some(0),
        "the self unit ignores its own descriptor flag"
    );

    app.world_mut()
        .resource_mut::<crate::ui_loot::LootKneel>()
        .0 = true;
    crate::creature_anim::repick_ours(app.world_mut());
    app.update();
    assert_eq!(gait(&app), Some(50), "the armed latch kneels the self unit");

    app.world_mut()
        .resource_mut::<crate::ui_loot::LootKneel>()
        .0 = false;
    crate::creature_anim::repick_ours(app.world_mut());
    app.update();
    assert_eq!(
        gait(&app),
        Some(0),
        "the dropped latch stands the self unit"
    );
}

/// The CREEP vis flag (`UNIT_FIELD_BYTES_1` byte 2 bit 1) alone flips the prowl pose,
/// read off the self unit's own descriptor too.
#[test]
fn the_creep_vis_flag_prowls_the_body() {
    use benilla_protocol::messages::ObjectFields;

    const CREEP: u32 = 0x0002_0000;
    let mut app = app();
    let model = ModelAnimations {
        graph: Handle::default(),
        clips: vec![
            clip(0, 1, true),   // Stand
            clip(5, 2, true),   // Run
            clip(119, 3, true), // StealthWalk
            clip(120, 4, true), // StealthStand
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            crate::net::SelfPlayer,
            crate::net::ObjectStore(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_BYTES_1,
                0,
            )])),
            MovementState::default(),
        ))
        .id();
    let gait = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().gait;
    let set_flag = |app: &mut App, v: u32| {
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::net::ObjectStore(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_BYTES_1,
                v,
            )])));
    };

    app.update();
    assert_eq!(gait(&app), Some(0), "unstealthed idle stands");

    set_flag(&mut app, CREEP);
    app.update();
    assert_eq!(gait(&app), Some(120), "the CREEP bit crouches the idle");

    app.world_mut().entity_mut(unit).insert(MovementState {
        speed: 7.0,
        flags: move_flags::FORWARD,
        ..Default::default()
    });
    app.update();
    assert_eq!(gait(&app), Some(119), "the prowl outranks the speed tail");

    set_flag(&mut app, 0);
    app.update();
    assert_eq!(gait(&app), Some(5), "broken stealth runs again");
}

/// The watchdog re-arms a loop at each window's end through the variation walk.
#[test]
fn a_looping_arm_advances_through_its_variations_at_window_end() {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    let mut app = app();
    const DUR: f32 = 0.1;
    let clip_handles: Vec<_> = (0..2)
        .map(|_| {
            let mut c = AnimationClip::default();
            c.set_duration(DUR);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(clip_handles);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    // Two Stand variations, equal weight, replay (1,1): every window is exactly one pass.
    let variation = |node| {
        let mut c = clip(0, 0, true);
        c.node = node;
        c.duration = DUR;
        c.blend_time = 0.0;
        c.frequency = 0x4000;
        c.replay = (1, 1);
        c
    };
    let anims = ModelAnimations {
        graph: graph_handle.clone(),
        clips: vec![variation(nodes[0]), variation(nodes[1])],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            anims,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
        ))
        .id();

    let mut seen = std::collections::HashSet::new();
    for _ in 0..60 {
        advance(&mut app, 25);
        let tr = app
            .world()
            .entity(unit)
            .get::<AnimationTransitions>()
            .unwrap();
        if let Some(n) = tr.get_main_animation() {
            seen.insert(n);
        }
    }
    assert!(
        seen.contains(&nodes[0]) && seen.contains(&nodes[1]),
        "over ~15 one-pass windows the memoryless weighted walk must visit BOTH variations \
         (saw {seen:?}) — an arm-once-wrap-forever driver never leaves the first"
    );
}

/// A jumper: the airborne clips, Stand and Run, a kit cast with a masked variant, a combat pair.
fn jumper_model() -> ModelAnimations {
    let mut cast = clip(54, 7, false); // SpellCastOmni, a kit's release anim
    cast.upper_node = Some(AnimationNodeIndex::new(8));
    ModelAnimations {
        graph: Handle::default(),
        clips: vec![
            clip(0, 1, true),   // Stand
            clip(5, 2, true),   // Run
            clip(37, 3, false), // JumpStart
            clip(38, 4, true),  // Jump hang
            clip(39, 5, false), // JumpEnd
            clip(40, 6, true),  // Fall
            cast,
            clip(57, 9, false),  // Special1H, a kit's combat one-shot
            clip(16, 10, false), // AttackUnarmed
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    }
}

fn jumper(app: &mut App) -> Entity {
    app.world_mut()
        .spawn((
            jumper_model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            MovementState::default(),
            holding_a_non_weapon(),
        ))
        .id()
}

/// A jump that relaunches inside a one-frame detachment, FALLING never dropping, is a jump.
#[test]
fn a_jump_out_of_a_micro_detachment_still_enters_the_jump_bracket() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update(); // settle: Stand
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    // A one-frame detachment: FALLING with a downward speed is a step-off arc.
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING | move_flags::FORWARD,
        speed: 7.0,
        vertical_speed: -0.65,
        ..Default::default()
    });
    app.update();
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Gait,
        "a downward launch is a step-off: the gait holds"
    );
    // The jump lands and relaunches within the frame, so FALLING never toggles.
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING | move_flags::FORWARD,
        speed: 7.0,
        vertical_speed: 7.96,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update();
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Entering(super::super::select::Special::Jump),
        "the jump bracket enters even though FALLING never dropped"
    );
}

/// Only the jump event plays JumpStart (`0x73ed7b`), so a fall without one keeps its gait whatever
/// its vertical speed.
#[test]
fn a_fall_with_no_jump_event_never_becomes_a_jump() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update();
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    for vz in [7.96_f32, 0.6, -0.65, -3.0, -7.4, -12.0] {
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FALLING | move_flags::FORWARD,
            speed: 7.0,
            vertical_speed: vz,
            ..Default::default()
        });
        app.update();
        assert_eq!(
            mode(&app),
            super::super::select::Mode::Gait,
            "a step-off fall keeps its gait at vz={vz}"
        );
    }
}

/// A jump that lands and leaves the ground again between two frames plays JumpStart from its start:
/// the jump event plays it whatever plays (`0x73ed7b`).
#[test]
fn a_new_jump_between_two_frames_plays_a_new_jump_start() {
    use super::super::select::{Mode, Special};
    let mut app = app();
    let unit = jumper(&mut app);
    app.update(); // settle: Stand
    let jump = |event| MovementState {
        flags: move_flags::FALLING | move_flags::FORWARD,
        speed: 7.0,
        vertical_speed: 7.96,
        fall: Some(FallStart::Jump(event)),
        ..Default::default()
    };
    let clip = |app: &mut App| {
        let transitions = app.world().entity(unit).get::<AnimationTransitions>();
        let node = transitions.unwrap().get_main_animation().unwrap();
        let mut e = app.world_mut().entity_mut(unit);
        let mut player = e.get_mut::<AnimationPlayer>().unwrap();
        let active = player.animation_mut(node).unwrap();
        let was = active.seek_time();
        active.seek_to(0.1);
        was
    };
    app.world_mut().entity_mut(unit).insert(jump(1));
    app.update();
    clip(&mut app);
    app.world_mut().entity_mut(unit).insert(jump(1));
    app.update();
    assert_eq!(clip(&mut app), 0.1, "the same jump plays on");
    app.world_mut().entity_mut(unit).insert(jump(2));
    app.update();
    assert_eq!(clip(&mut app), 0.0, "the new jump starts it again");
    assert_eq!(
        app.world().entity(unit).get::<AnimDriver>().unwrap().mode,
        Mode::Entering(Special::Jump)
    );
}

/// A fall with a speed but no jump event, as on a unit first seen in mid-jump, plays no JumpStart and
/// still lands in the pick (`0x73d320`); our own knockback plays Fall 40 at once (`0x73eda7`).
#[test]
fn a_rise_with_no_jump_event_plays_no_jump_start_and_lands() {
    use super::super::select::{Mode, Special};
    for (fall, flown) in [
        (FallStart::Speed, Mode::Gait),
        (FallStart::Knockback(1), Mode::Looping(Special::Fall)),
    ] {
        let mut app = app();
        let unit = jumper(&mut app);
        app.update(); // settle: Stand
        let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FALLING,
            vertical_speed: 7.96,
            fall: Some(fall),
            ..Default::default()
        });
        app.update();
        app.update();
        assert_eq!(mode(&app), flown, "{fall:?}");
        app.world_mut()
            .entity_mut(unit)
            .insert(MovementState::default());
        app.update();
        assert!(matches!(mode(&app), Mode::Land { id: 39, .. }), "{fall:?}");
    }
}

/// A model first loaded in mid-jump saw no jump event: its load's re-pick (`0x73e9a0`) takes Fall 40
/// (`0x724266`), which plays on to the landing.
#[test]
fn a_model_loaded_in_mid_jump_falls() {
    use super::super::select::{Mode, Special};
    for fall in [
        FallStart::Jump(3),
        FallStart::Knockback(3),
        FallStart::Speed,
    ] {
        let mut app = app();
        let unit = jumper(&mut app);
        let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FALLING,
            vertical_speed: 7.96,
            fall: Some(fall),
            ..Default::default()
        });
        for _ in 0..4 {
            app.update();
            assert_eq!(mode(&app), Mode::Looping(Special::Fall), "{fall:?}");
        }
        // A jump begun after the load plays its own.
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FALLING,
            vertical_speed: 7.96,
            fall: Some(FallStart::Jump(4)),
            ..Default::default()
        });
        app.update();
        assert_eq!(mode(&app), Mode::Entering(Special::Jump), "after {fall:?}");
    }
}

/// A second knockback in the air plays Fall 40 again (`0x73edab`): over a kit's one-shot of the first
/// one's fall, and over a Fall that plays on (`0x738000`).
#[test]
fn a_second_knockback_in_the_air_takes_the_base_again() {
    use super::super::select::{Mode, Special};
    // In the air, or behind a landing of the same update.
    for (second, falls, lands) in [(2, true, false), (2, true, true), (1, false, false)] {
        let mut app = app();
        app.insert_resource(Mover(lands));
        let unit = jumper(&mut app);
        app.update(); // settle: Stand
        let knocked = |id| MovementState {
            flags: move_flags::FALLING,
            vertical_speed: 7.96,
            fall: Some(FallStart::Knockback(id)),
            ..Default::default()
        };
        let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
        app.world_mut().entity_mut(unit).insert(knocked(1));
        app.update();
        assert_eq!(mode(&app), Mode::Looping(Special::Fall));
        app.world_mut().write_message(EmoteAnim {
            entity: unit,
            anim_id: 57,
            seq: 1,
            via_player: false,
            play: Default::default(),
        });
        app.update();
        assert!(matches!(mode(&app), Mode::Swing { id: 57, .. }));
        app.world_mut().entity_mut(unit).insert(knocked(second));
        app.update();
        let now = mode(&app);
        assert_eq!(
            now == Mode::Looping(Special::Fall),
            falls,
            "{second} {lands}: {now:?}"
        );
    }
}

/// A jump that lands on a slope and slides off again within one frame still lands: 12340 runs its
/// landing pick per move (`0x73d2b0`), so JumpLandRun plays though the frame ends airborne.
#[test]
fn a_landing_inside_the_frame_ends_the_jump() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update(); // settle: Stand
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING | move_flags::FORWARD,
        speed: 7.0,
        vertical_speed: 7.96,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update();
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Entering(super::super::select::Special::Jump)
    );
    // The frame's moves land, then step off the slope: FALLING again, at rest vertically.
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING | move_flags::FORWARD,
        speed: 7.0,
        vertical_speed: -0.0,
        ..Default::default()
    });
    app.update();
    assert!(
        matches!(mode(&app), super::super::select::Mode::Land { id: 187, .. }),
        "the landing plays JumpLandRun: {:?}",
        mode(&app)
    );
}

/// A slope's fall flicker leaves a playing landing alone: a fall start with no FALLING_FAR plays
/// nothing (`0x73ad00`) and its quiet landing re-picks only on a `0x40F` flag change (`0x73d2b0`),
/// so a `FALLING` or `SPLINE_ELEVATION` flicker keeps JumpLandRun (187). JumpLandRun sets no hold
/// bit, so any other re-pick event cuts it: a walk-mode toggle (`0x740e77` -> `0x741096`), a root
/// (`0x740ec9` -> `0x741096`), gravity off or a direction bit.
#[test]
fn a_fall_flicker_does_not_cut_the_landing() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update();
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    let land = |app: &mut App| {
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FALLING | move_flags::FORWARD,
            speed: 7.0,
            vertical_speed: 7.96,
            fall: Some(FallStart::Jump(1)),
            ..Default::default()
        });
        app.update();
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FORWARD,
            speed: 7.0,
            vertical_speed: -0.5,
            ..Default::default()
        });
        app.update();
        assert!(
            matches!(mode(app), super::super::select::Mode::Land { id: 187, .. }),
            "the forward landing plays JumpLandRun: {:?}",
            mode(app)
        );
    };
    land(&mut app);
    for flags in [
        move_flags::FALLING | move_flags::FORWARD,
        move_flags::FORWARD,
        move_flags::FORWARD | move_flags::SPLINE_ELEVATION,
    ] {
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags,
            speed: 7.0,
            vertical_speed: -0.5,
            ..Default::default()
        });
        app.update();
        assert!(
            matches!(mode(&app), super::super::select::Mode::Land { id: 187, .. }),
            "flags {flags:?} keep the landing: {:?}",
            mode(&app)
        );
    }
    for flags in [
        move_flags::FORWARD | move_flags::WALKING,
        move_flags::FORWARD | move_flags::ROOT,
        move_flags::FORWARD | move_flags::DISABLE_GRAVITY,
        move_flags::FORWARD | move_flags::STRAFE_LEFT,
    ] {
        land(&mut app);
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags,
            speed: 7.0,
            vertical_speed: -0.5,
            ..Default::default()
        });
        app.update();
        assert_eq!(
            mode(&app),
            super::super::select::Mode::Gait,
            "flags {flags:?} are a re-pick event that cuts JumpLandRun"
        );
    }
}

/// JumpEnd (39) survives flag changes outside `0x40F` as the approximation of its hold bit `0x4`
/// (`0x7380c2`, `0x71e36a`, `0x71df13`; #2060): a walk-mode toggle or root alone picks an idle and
/// leaves it playing, while a direction bit re-picks the gait over it.
#[test]
fn jump_end_holds_through_flag_changes_as_the_hold_bit_approximation() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update();
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    // A jump in place, then touchdown at rest: JumpEnd 39.
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING,
        vertical_speed: 7.96,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update();
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: MoveFlags::empty(),
        ..Default::default()
    });
    app.update();
    assert!(matches!(
        mode(&app),
        super::super::select::Mode::Land { id: 39, .. }
    ));
    for flags in [move_flags::WALKING, move_flags::ROOT] {
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags,
            ..Default::default()
        });
        app.update();
        assert!(
            matches!(mode(&app), super::super::select::Mode::Land { id: 39, .. }),
            "flags {flags:?} keep JumpEnd (hold bit 0x4 approximation): {:?}",
            mode(&app)
        );
    }
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        ..Default::default()
    });
    app.update();
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Gait,
        "a direction bit re-picks the locomotion over JumpEnd"
    );
}

/// The local player's movement events follow `0x73ed10`: pitch start, stop and set reach
/// `0x73ef11`, and a run/walk toggle re-picks only while `[movement+0x44] & 0xc0100f` is set
/// (`0x73edfb`-`0x73ee08`), so neither cuts an unheld Emerge (224).
#[test]
fn the_local_players_pitch_and_standing_walk_toggles_hold_an_unheld_one_shot() {
    let mut app = app();
    let (unit, nodes) = spawn_submerger(&mut app, false, true);
    app.world_mut().entity_mut(unit).insert((
        crate::net::SelfPlayer,
        MovementState::default(),
        crate::net::UnitSpeeds(benilla_protocol::MoveSpeeds {
            walk: 2.5,
            ..Default::default()
        }),
    ));
    let state = |app: &mut App, flags: MoveFlags, stand_state: u8| {
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags,
            stand_state,
            ..Default::default()
        });
    };
    app.update();
    state(&mut app, MoveFlags::empty(), 9);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(201), "entering 9: Submerge");
    advance(&mut app, 2500);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(202), "Submerged");
    state(&mut app, MoveFlags::empty(), 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(224), "leaving 9: Emerge");
    for flags in [
        move_flags::WALKING,
        move_flags::WALKING | move_flags::PITCH_UP,
        move_flags::PITCH_UP | move_flags::PITCH_DOWN,
        MoveFlags::empty(),
    ] {
        state(&mut app, flags, 0);
        app.update();
        assert_eq!(
            gait_of(&app, unit),
            Some(224),
            "flags {flags:?} are no local re-pick event"
        );
        assert!(plays_node(&app, unit, nodes[&224]), "Emerge keeps playing");
    }
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::UnitSpeeds(benilla_protocol::MoveSpeeds {
            walk: 4.0,
            ..Default::default()
        }));
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(224),
        "a standing walk-speed change is gated by 0xc0100f"
    );
    assert!(plays_node(&app, unit, nodes[&224]), "Emerge keeps playing");
}

/// The local player's `ROOT` rise re-picks (`0x73ef06`), while clearing it is the
/// unroot ack `0xeb` or move-event unroot `0xed` at `0x73ef11` and re-picks nothing.
#[test]
fn the_local_players_root_rise_cuts_an_unheld_one_shot_and_its_clear_does_not() {
    let mut app = app();
    let (unit, nodes) = spawn_submerger(&mut app, false, true);
    app.world_mut()
        .entity_mut(unit)
        .insert((crate::net::SelfPlayer, MovementState::default()));
    let state = |app: &mut App, flags: MoveFlags, stand_state: u8| {
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags,
            stand_state,
            ..Default::default()
        });
    };
    state(&mut app, move_flags::ROOT, 0);
    app.update();
    state(&mut app, move_flags::ROOT, 9);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(201), "entering 9: Submerge");
    advance(&mut app, 2500);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(202), "Submerged");
    state(&mut app, move_flags::ROOT, 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(224), "leaving 9: Emerge");
    state(&mut app, MoveFlags::empty(), 0);
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(224),
        "the unroot is no re-pick event"
    );
    assert!(plays_node(&app, unit, nodes[&224]), "Emerge keeps playing");
    state(&mut app, move_flags::ROOT, 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "a root rise re-picks Stand");
    assert!(plays_node(&app, unit, nodes[&0]));
}

/// The local player's landing follows `0x73ed10`: a pitch flag change is no event and holds
/// JumpLandRun (187), while a walk-mode toggle with the direction bit set is a re-pick event
/// (`0x73edfb`-`0x73ee08`) and cuts it to the gait.
#[test]
fn the_local_players_landing_cuts_on_a_walk_toggle_while_moving_not_on_a_pitch_change() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::SelfPlayer);
    app.update();
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING | move_flags::FORWARD,
        speed: 7.0,
        vertical_speed: 7.96,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update();
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 7.0,
        vertical_speed: -0.5,
        ..Default::default()
    });
    app.update();
    assert!(
        matches!(mode(&app), super::super::select::Mode::Land { id: 187, .. }),
        "the forward landing plays JumpLandRun: {:?}",
        mode(&app)
    );
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD | move_flags::PITCH_UP,
        speed: 7.0,
        vertical_speed: -0.5,
        ..Default::default()
    });
    app.update();
    assert!(
        matches!(mode(&app), super::super::select::Mode::Land { id: 187, .. }),
        "a pitch flag is no local re-pick event: {:?}",
        mode(&app)
    );
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD | move_flags::PITCH_UP | move_flags::WALKING,
        speed: 7.0,
        vertical_speed: -0.5,
        ..Default::default()
    });
    app.update();
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Gait,
        "a walk toggle while moving re-picks and cuts JumpLandRun"
    );
}

/// The local player's achieved speed is no re-pick input: `0x7406a0`'s active-mover branch
/// returns before its `0x7409e8` re-pick, and the force-change ack is gated on `0xc0100f`
/// (`0x73edfb`-`0x73ee08`). A running jump landing whose achieved speed drops 7.0 to 0.0 with
/// the flags unchanged leaves JumpLandRun (187) playing.
#[test]
fn the_local_players_achieved_speed_drop_does_not_cut_jump_land_run() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::SelfPlayer);
    app.update();
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING | move_flags::FORWARD,
        speed: 7.0,
        vertical_speed: 7.96,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update();
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 7.0,
        vertical_speed: -0.5,
        ..Default::default()
    });
    app.update();
    assert!(
        matches!(mode(&app), super::super::select::Mode::Land { id: 187, .. }),
        "the forward landing plays JumpLandRun: {:?}",
        mode(&app)
    );
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 0.0,
        vertical_speed: 0.0,
        ..Default::default()
    });
    app.update();
    assert!(
        matches!(mode(&app), super::super::select::Mode::Land { id: 187, .. }),
        "the achieved-speed drop with unchanged flags is no re-pick event: {:?}",
        mode(&app)
    );
}

/// The steered body's achieved speed is no re-pick input either, whatever the body (a possessed
/// unit or a mount child): `0x7406a0` keys on the active mover, so the same 7.0 to 0.0 drop with
/// the flags unchanged leaves JumpLandRun (187) playing.
#[test]
fn a_steered_bodys_achieved_speed_drop_does_not_cut_jump_land_run() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::ActiveMover);
    app.update();
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING | move_flags::FORWARD,
        speed: 7.0,
        vertical_speed: 7.96,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update();
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 7.0,
        vertical_speed: -0.5,
        ..Default::default()
    });
    app.update();
    assert!(
        matches!(mode(&app), super::super::select::Mode::Land { id: 187, .. }),
        "the forward landing plays JumpLandRun: {:?}",
        mode(&app)
    );
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 0.0,
        vertical_speed: 0.0,
        ..Default::default()
    });
    app.update();
    assert!(
        matches!(mode(&app), super::super::select::Mode::Land { id: 187, .. }),
        "the steered body's achieved-speed drop is no re-pick event: {:?}",
        mode(&app)
    );
}

/// The local player's achieved speed is no event for an unheld Gait one-shot either: Emerge
/// (224) keeps playing through a 7.0 to 0.0 achieved-speed drop with the flags unchanged.
#[test]
fn the_local_players_achieved_speed_drop_does_not_cut_emerge() {
    let mut app = app();
    let (unit, nodes) = spawn_submerger(&mut app, false, true);
    app.world_mut().entity_mut(unit).insert((
        crate::net::SelfPlayer,
        MovementState {
            flags: move_flags::FORWARD,
            speed: 7.0,
            stand_state: 0,
            ..Default::default()
        },
    ));
    app.update();
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 7.0,
        stand_state: 9,
        ..Default::default()
    });
    app.update();
    assert_eq!(gait_of(&app, unit), Some(201));
    advance(&mut app, 2500);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(202));
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 7.0,
        stand_state: 0,
        ..Default::default()
    });
    app.update();
    assert_eq!(gait_of(&app, unit), Some(224), "leaving 9: Emerge");
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 0.0,
        stand_state: 0,
        ..Default::default()
    });
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(224),
        "the achieved-speed drop is no re-pick event"
    );
    assert!(plays_node(&app, unit, nodes[&224]), "Emerge keeps playing");
}

/// An applied `SMSG_MONSTER_MOVE` re-picks the base (`0x73c8e0` ends in `0x73ac30` at `0x73d28c`):
/// a flag-neutral move changes no flag, speed or flying bit and still cuts an unheld Emerge (224).
#[test]
fn a_flag_neutral_monster_move_cuts_an_unheld_emerge() {
    let mut app = app();
    let (unit, nodes) = spawn_submerger(&mut app, false, true);
    let playing = |app: &App, id: u16| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .is_playing_animation(nodes[&id])
    };
    app.update();
    set_stand_state(&mut app, unit, 9);
    app.update();
    advance(&mut app, 2500);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(202));
    set_stand_state(&mut app, unit, 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(224), "leaving 9: Emerge");
    assert!(playing(&app, 224));
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::MonsterMoveCue::next());
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(0),
        "the monster move re-picks Stand"
    );
    assert!(playing(&app, 0));
    assert!(!playing(&app, 224), "Emerge cut");
}

/// An applied relayed move packet re-picks the base (`0x740d30` reaches `0x73ac30` at
/// `0x741096`): a flag-neutral heartbeat's cue cuts JumpLandRun (187), which sets no hold bit.
#[test]
fn an_applied_move_packet_cue_cuts_jump_land_run() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update();
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING | move_flags::FORWARD,
        speed: 7.0,
        vertical_speed: 7.96,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update();
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 7.0,
        vertical_speed: -0.5,
        ..Default::default()
    });
    app.update();
    assert!(matches!(
        mode(&app),
        super::super::select::Mode::Land { id: 187, .. }
    ));
    app.update();
    assert!(
        matches!(mode(&app), super::super::select::Mode::Land { id: 187, .. }),
        "idle frames hold the landing"
    );
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::MoveEventCue::next());
    app.update();
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Gait,
        "the applied move packet cuts JumpLandRun"
    );
}

/// A cast id is in the upper set, so a jump in place splits it: the key bone plays it and the legs
/// keep the jump.
#[test]
fn a_jump_in_place_cast_plays_on_the_key_bone_over_the_jump() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update(); // settle: Stand
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING,
        vertical_speed: 7.9, // an upward launch: a jump arc, in place
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update();
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Entering(super::super::select::Special::Jump),
        "airborne: the jump bracket enters"
    );
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 54,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    fn drv(app: &App, unit: Entity) -> &AnimDriver {
        app.world().entity(unit).get::<AnimDriver>().unwrap()
    }
    assert_eq!(
        drv(&app, unit).mode,
        super::super::select::Mode::Entering(super::super::select::Special::Jump),
        "the legs keep the jump"
    );
    assert_eq!(
        drv(&app, unit).overlay.map(|o| o.id),
        Some(54),
        "a fall splits an upper-set id onto the key bone"
    );
}

/// At touchdown the land pick replaces a mid-air one-shot like any plain play.
#[test]
fn landing_mid_cast_plays_the_land_pick() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update();
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING,
        vertical_speed: 7.9,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update();
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 54,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    app.world_mut()
        .entity_mut(unit)
        .insert(MovementState::default()); // touchdown, stationary
    app.update();
    let mode = app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    assert_eq!(
        mode,
        super::super::select::Mode::Land {
            id: 39,
            flags: MoveFlags::empty()
        },
        "the land pick cuts the held cast at touchdown"
    );
}

/// Fall(40) plays once, on the substep FALLING_FAR latches, and a cast armed in the fall splits: the
/// key bone plays it and bone 0 keeps the loop until the landing pick.
#[test]
fn a_cast_over_the_fall_loop_takes_the_key_bone() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update();
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING,
        vertical_speed: 7.9,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update();
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 54,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING | move_flags::FALLING_FAR,
        vertical_speed: -5.0,
        ..Default::default()
    });
    app.update();
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Looping(super::super::select::Special::Fall),
        "the latch's Fall play takes bone 0"
    );
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 54,
        seq: 2,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Looping(super::super::select::Special::Fall),
        "the legs keep the Fall loop"
    );
    assert_eq!(
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .overlay
            .map(|o| o.id),
        Some(54),
        "the cast takes the key bone"
    );
    app.world_mut()
        .entity_mut(unit)
        .insert(MovementState::default());
    app.update();
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Land {
            id: 39,
            flags: MoveFlags::empty()
        },
        "the landing pick ends the fall"
    );
}

/// A moving jump's takeoff-frozen FORWARD bit routes a cast to the masked overlay.
#[test]
fn a_moving_jump_cast_masks_onto_the_overlay() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update();
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD | move_flags::FALLING,
        vertical_speed: 7.9,
        fall: Some(FallStart::Jump(1)),
        speed: 7.0,
        ..Default::default()
    });
    app.update();
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 54,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
    assert!(
        drv.overlay.is_some_and(|ov| ov.id == 54),
        "frozen-in move bits: the cast masks onto the overlay"
    );
    assert_eq!(
        drv.mode,
        super::super::select::Mode::Entering(super::super::select::Special::Jump),
        "the base machine keeps the bracket untouched"
    );
}

/// A jump is a locomotion request, so a live full-body cast moves to the key-bone with its id, rate
/// and play position and bone 0 takes the jump.
#[test]
fn a_jump_over_a_live_cast_transplants_it_to_the_torso() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update(); // settle: Stand
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 54,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    {
        let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
        assert!(
            matches!(drv.mode, super::super::select::Mode::Swing { id: 54, .. }),
            "standing: the cast takes the FULL BODY on bone 0"
        );
        assert!(drv.overlay.is_none(), "nothing on the key-bone yet");
    }
    // Jump in place, mid-cast.
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING,
        vertical_speed: 7.9,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update();
    let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
    assert_eq!(
        drv.overlay.map(|ov| (ov.id, ov.node)),
        Some((54, AnimationNodeIndex::new(8))),
        "the cast transplants onto the SpineLow overlay instead of being replaced"
    );
    assert_eq!(
        drv.mode,
        super::super::select::Mode::Entering(super::super::select::Special::Jump),
        "…and the legs get the jump"
    );
    assert!(
        drv.overlay_fade.is_none(),
        "a transplant carries blendFlag = 0: it resumes mid-clip, it does not cross-fade"
    );
}

/// With the key-bone armed, a locomotion request goes to bone 0, so a moving caster's jump leaves
/// the torso's hold running.
#[test]
fn a_jump_does_not_cut_the_moving_cast_hold() {
    let mut app = app();
    let unit = app
        .world_mut()
        .spawn((
            caster_model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            MovementState {
                flags: move_flags::FORWARD,
                speed: 7.0,
                ..Default::default()
            },
            CastHold {
                anim_id: 51,
                spell_id: 1,
                ranged: false,
                start_anim: None,
                seq: 0,
                play: Default::default(),
            },
        ))
        .id();
    app.world_mut().write_message(precast_of(unit, 51, 1));
    app.update();
    assert!(
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .overlay
            .is_some_and(|ov| ov.id == 51 && ov.looping),
        "a moving caster holds on the torso"
    );
    // Take off, still running, still casting.
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD | move_flags::FALLING,
        vertical_speed: 7.9,
        fall: Some(FallStart::Jump(1)),
        speed: 7.0,
        ..Default::default()
    });
    app.update();
    assert!(
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .overlay
            .is_some_and(|ov| ov.id == 51 && ov.looping),
        "the jump takes bone 0 — the hold keeps the torso"
    );
}

/// A finished key-bone one-shot is not stopped: op4 `param_3 = -1` holds its last frame in the
/// secondary slot and fades it to the base over 150 ms.
#[test]
fn a_finished_masked_cast_fades_out_instead_of_snapping() {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    let mut app = app();
    const CAST: f32 = 0.3;
    let run_handle = {
        let mut c = AnimationClip::default();
        c.set_duration(1.0);
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    let cast_handle = {
        let mut c = AnimationClip::default();
        c.set_duration(CAST);
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    // Three nodes: the run base, the cast's full-body node, and the cast's masked twin.
    let (graph, nodes) = AnimationGraph::from_clips([run_handle, cast_handle.clone(), cast_handle]);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut run = clip(5, 0, true);
    run.node = nodes[0];
    let mut cast = clip(54, 0, false);
    cast.node = nodes[1];
    cast.duration = CAST;
    cast.blend_time = 0.05;
    cast.upper_node = Some(nodes[2]);
    let unit = app
        .world_mut()
        .spawn((
            ModelAnimations {
                graph: graph_handle.clone(),
                clips: vec![run, cast],
                hand_close: [None, None],
                playable_animation_lookup: Vec::new(),
                animation_lookup: Vec::new(),
                global_bones: Vec::new(),
                first_seq: None,
                pose: Default::default(),
            },
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            MovementState {
                flags: move_flags::FORWARD,
                speed: 7.0,
                ..Default::default()
            },
        ))
        .id();
    app.update(); // settle: Run
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 54,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    {
        let e = app.world().entity(unit);
        let drv = e.get::<AnimDriver>().unwrap();
        assert!(
            drv.overlay.is_some_and(|ov| ov.node == nodes[2]),
            "moving: the cast masks onto the torso"
        );
        assert!(
            drv.overlay_fade.is_some_and(|f| f.out.is_none()),
            "the arm is blended: it rises over its own blendTime, from the base pose"
        );
        let w = e.get::<AnimationPlayer>().unwrap().animation(nodes[2]);
        assert!(
            w.is_some_and(|a| a.weight() < super::ONESHOT_OVERLAY_WEIGHT),
            "…so it starts below full weight, not snapped on"
        );
    }
    // Small frames, so the 150 ms fade is still running when the clip completes.
    for _ in 0..60 {
        advance(&mut app, 20);
        if app
            .world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .overlay
            .is_none()
        {
            break;
        }
    }
    {
        let e = app.world().entity(unit);
        let drv = e.get::<AnimDriver>().unwrap();
        assert!(drv.overlay.is_none(), "the cast finished");
        assert_eq!(
            drv.overlay_fade.and_then(|f| f.out),
            Some(nodes[2]),
            "…and retired into the fade slot rather than being dropped"
        );
        let active = e
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(nodes[2])
            .expect("the finished clip is still driving the torso, holding its last frame");
        assert_eq!(
            active.speed(),
            0.0,
            "held on the final frame, not replaying"
        );
        assert!(active.weight() > 0.0, "still blended in as λ decays");
    }
    // Past 150 ms the slot self-releases, the kernel's `+0xd0 = -1`.
    advance(&mut app, 200);
    let e = app.world().entity(unit);
    assert!(
        e.get::<AnimDriver>().unwrap().overlay_fade.is_none(),
        "the fade window expired"
    );
    assert!(
        e.get::<AnimationPlayer>()
            .unwrap()
            .animation(nodes[2])
            .is_none(),
        "…and the node is released"
    );
}

/// A moving unit with a masked cast on its torso: the run base, the cast's full-body node, its
/// masked twin and Death, in that node order. The unit is alive until its health is cleared.
fn masked_cast_unit(app: &mut App) -> (Entity, Vec<AnimationNodeIndex>) {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    // DeathStart, which this model lacks, plays as Death.
    app.insert_resource(death_catalog());

    let mut handle = |secs: f32| {
        let mut c = AnimationClip::default();
        c.set_duration(secs);
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    let (run_h, cast_h, death_h) = (handle(1.0), handle(0.3), handle(2.7));
    let (graph, nodes) = AnimationGraph::from_clips([run_h, cast_h.clone(), cast_h, death_h]);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut run = clip(5, 0, true);
    run.node = nodes[0];
    let mut cast = clip(54, 0, false);
    cast.node = nodes[1];
    cast.duration = 0.3;
    cast.blend_time = 0.05;
    cast.upper_node = Some(nodes[2]);
    let mut death = clip(1, 0, false);
    death.node = nodes[3];
    death.duration = 2.7;
    let unit = app
        .world_mut()
        .spawn((
            ModelAnimations {
                graph: graph_handle.clone(),
                clips: vec![run, cast, death],
                hand_close: [None, None],
                playable_animation_lookup: Vec::new(),
                animation_lookup: Vec::new(),
                global_bones: Vec::new(),
                first_seq: None,
                pose: Default::default(),
            },
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            MovementState {
                flags: move_flags::FORWARD,
                speed: 7.0,
                ..Default::default()
            },
            crate::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            ])),
        ))
        .id();
    app.update(); // settle: Run
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 54,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
    assert!(
        drv.overlay.is_some_and(|ov| ov.node == nodes[2]),
        "moving: the cast masks onto the torso"
    );
    (unit, nodes)
}

/// Clears the unit's health: the next pass reads it dead and arms Death.
fn kill(app: &mut App, unit: Entity) {
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 0),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
        ])));
}

/// A dead or dying play unsets the torso key bone's primary and secondary (`0x7391f0`,
/// `0x739312`): a unit killed mid-cast, or while the cast fades out, keeps only Death, never the
/// torso pose over its corpse.
#[test]
fn death_unsets_the_torso_overlay_and_its_fade() {
    for fading in [false, true] {
        let mut app = app();
        let (unit, nodes) = masked_cast_unit(&mut app);
        if fading {
            // Small frames, so the 150 ms fade is still running when the cast completes.
            for _ in 0..60 {
                advance(&mut app, 20);
                if app
                    .world()
                    .entity(unit)
                    .get::<AnimDriver>()
                    .unwrap()
                    .overlay
                    .is_none()
                {
                    break;
                }
            }
            let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
            assert_eq!(
                drv.overlay_fade.and_then(|f| f.out),
                Some(nodes[2]),
                "the cast retired into the fade slot"
            );
        }
        kill(&mut app, unit);
        advance(&mut app, 20);
        let e = app.world().entity(unit);
        let drv = e.get::<AnimDriver>().unwrap();
        assert_eq!(drv.gait, Some(466), "fading {fading}: DeathStart is armed");
        assert!(drv.overlay.is_none(), "fading {fading}: no torso primary");
        assert!(
            drv.overlay_fade.is_none(),
            "fading {fading}: no torso secondary"
        );
        let player = e.get::<AnimationPlayer>().unwrap();
        assert!(
            player.animation(nodes[2]).is_none(),
            "fading {fading}: the masked cast no longer drives the corpse"
        );
        // Long past Death's end, still nothing on the torso.
        for _ in 0..10 {
            advance(&mut app, 500);
        }
        let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
        assert!(player.animation(nodes[2]).is_none(), "fading {fading}");
        assert!(
            player.animation(nodes[3]).is_some(),
            "fading {fading}: Death holds"
        );
    }
}

/// A step-off starts its fall with no vertical speed (`0x98b720`), so it is none to the chooser
/// (`0x723350`) until it is far, whatever its speed by then: with no event the gait holds, and an
/// event picks the ordinary gait or pin at once.
#[test]
fn a_step_off_re_picks_as_on_the_ground_until_its_fall_is_far() {
    let mut app = app();
    let unit = app
        .world_mut()
        .spawn((
            caster_model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            MovementState::default(),
        ))
        .id();
    app.update(); // settle: Stand
    let gait = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().gait;
    assert_eq!(gait(&app), Some(0));
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING,
        vertical_speed: -3.0,
        ..Default::default()
    });
    app.update();
    app.update();
    assert_eq!(gait(&app), Some(0), "the fall's start is no event");
    starts(
        &mut app,
        unit,
        CastHold {
            ranged: false,
            start_anim: None,
            seq: 0,
            play: Default::default(),
            anim_id: 51,
            spell_id: 20793,
        },
    );
    app.update();
    app.update();
    assert_eq!(gait(&app), Some(51), "the cast's own play");
    app.world_mut()
        .entity_mut(unit)
        .insert(MovementState::default());
    app.update();
    assert_eq!(gait(&app), Some(51), "a quiet landing re-picks nothing");
}

/// The client clears the deferred cache only at plays, so a mid-air park lives until the land pick.
#[test]
fn a_midair_deferred_park_survives_the_level_and_dies_at_the_landing_play() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update();
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING,
        vertical_speed: 7.9,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update(); // Entering(Jump)
                  // A kit combat clip (57) replaces the bracket; a swing in the same batch parks.
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 57,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.world_mut().write_message(SwingMessage {
        attacker: unit,
        victim: None,
        hit_info: 0x2,
        victim_state: 1,
        damage: 21,
        displayed: true,
        school: 1,
        seq: 2,
    });
    app.update();
    fn drv(app: &App, unit: Entity) -> &AnimDriver {
        app.world().entity(unit).get::<AnimDriver>().unwrap()
    }
    assert_eq!(
        drv(&app, unit).deferred,
        Some(16),
        "the swing parks behind the kit clip"
    );
    app.update();
    app.update();
    assert_eq!(
        drv(&app, unit).deferred,
        Some(16),
        "no play mid-arc — the park survives"
    );
    // Touchdown's land pick is a play, which clears the park.
    app.world_mut()
        .entity_mut(unit)
        .insert(MovementState::default());
    app.update();
    assert_eq!(
        drv(&app, unit).deferred,
        None,
        "the landing play clears the cache"
    );
}

/// The cache's consuming read waits for the fall's end, so a mid-air park never plays
/// mid-air, and the landing's play clears it.
#[test]
fn a_midair_park_is_not_consumed_before_landing() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update();
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING,
        vertical_speed: 7.9,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update(); // Entering(Jump), body otherwise free
    app.world_mut()
        .entity_mut(unit)
        .get_mut::<AnimDriver>()
        .unwrap()
        .deferred = Some(16);
    app.update();
    app.update();
    fn drv(app: &App, unit: Entity) -> &AnimDriver {
        app.world().entity(unit).get::<AnimDriver>().unwrap()
    }
    assert_eq!(
        drv(&app, unit).deferred,
        Some(16),
        "the fall blocks the consuming read — the park waits mid-air"
    );
    assert!(
        drv(&app, unit).overlay.is_none(),
        "the parked swing never played mid-air"
    );
    // Touchdown's play clears the cache unplayed.
    app.world_mut()
        .entity_mut(unit)
        .insert(MovementState::default());
    app.update();
    assert_eq!(
        drv(&app, unit).deferred,
        None,
        "the landing play clears the cache"
    );
}

/// A swing's clip carries `& 0x20`, which draws melee over the ranged weapon too (`0x7382c7`,
/// `0x7382d7`), so it leaves the ranged stance with no packet's snap.
#[test]
fn a_landed_swing_snaps_its_attacker_out_of_the_ranged_stance() {
    let mut app = app();
    let model = ModelAnimations {
        graph: Handle::default(),
        clips: vec![clip(0, 1, true), clip(17, 2, false)], // Stand + Attack1H
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            crate::net::SelfPlayer,
            Wielded {
                main: Some((2, 0x7)), // 1H sword -> Attack1H (17)
                off: None,
                ranged: Some((2, 0x2)), // bow
                main_sheath: 3,
                off_sheath: 0,
                ..Default::default()
            },
        ))
        .id();
    let sheath = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .sheath_state()
    };
    let swing = |app: &mut App| {
        app.world_mut().write_message(SwingMessage {
            attacker: unit,
            victim: None,
            hit_info: 0,
            victim_state: 1,
            damage: 7,
            displayed: true,
            school: 1,
            seq: 0,
        });
        app.update();
    };

    // The shot's draw: the sheath state set to 2, snapped.
    app.world_mut().write_message(SheathRequest {
        entity: unit,
        state: 2,
    });
    app.update();
    assert_eq!(sheath(&app), Some(2), "the shot draws the bow");

    swing(&mut app);
    assert_eq!(sheath(&app), Some(1), "the swing draws melee");

    swing(&mut app);
    assert_eq!(sheath(&app), Some(1), "melee holds across the volley");
}

/// The Z toggle stows both hands with the setter's play, and only then does the finish drawer reach
/// for the bow.
#[test]
fn a_melee_to_ranged_toggle_stows_both_hands_before_it_reaches_for_the_bow() {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    let mut app = app();
    const DUR: f32 = 0.1;
    let handles: Vec<_> = (0..5)
        .map(|_| {
            let mut c = AnimationClip::default();
            c.set_duration(DUR);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    // Per-arm masked pairs; with no `$SHL`/`$SHR` a weapon moves at the halfway fallback.
    let family = |id: u16, right: usize, left: usize| {
        let mut c = clip(id, 0, false);
        c.node = nodes[right];
        c.duration = DUR;
        c.blend_time = 0.0;
        c.arm_nodes = Some((nodes[right], nodes[left]));
        c
    };
    let mut stand = clip(0, 0, true);
    stand.node = nodes[0];
    stand.duration = DUR;
    let anims = ModelAnimations {
        graph: graph_handle.clone(),
        clips: vec![stand, family(90, 1, 2), family(89, 3, 4)],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    // Hip sword (3: HipSheath 90), back shield (4: Sheath 89), back bow (1: 89, and
    // INVTYPE_RANGED puts it on the left arm).
    let unit = app
        .world_mut()
        .spawn((
            anims,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            // The Z toggle is the local player's alone.
            crate::net::SelfPlayer,
            Wielded {
                main: Some((2, 0x7)),
                off: Some((4, 6)),
                ranged: Some((2, 0x2)),
                main_sheath: 3,
                off_sheath: 4,
                off_inv: 0,
                ranged_sheath: 1,
                ranged_inv: 0x0f,
                materials: [1, 6, 2],
                disarmed: false,
                disarm_offhand: false,
                disarm_ranged: false,
            },
        ))
        .id();
    let visual = |app: &App| {
        app.world()
            .entity(unit)
            .get::<crate::creature_anim::VisualSheath>()
            .map(|v| v.0)
    };

    // Snap to melee-drawn, then press Z: the toggle sets inside its call.
    app.world_mut().write_message(SheathRequest {
        entity: unit,
        state: 1,
    });
    app.update();
    app.world_mut()
        .get_mut::<AnimDriver>(unit)
        .unwrap()
        .toggle_sheath_to(2);
    app.update();
    assert_eq!(
        visual(&app),
        Some([1, 1]),
        "phase 1: both hands still hold their weapons while the stow clips play"
    );

    let mut seen = vec![[1u8, 1]];
    let mut settled = false;
    for _ in 0..60 {
        advance(&mut app, 20);
        match visual(&app) {
            Some(v) if seen.last() != Some(&v) => seen.push(v),
            None => {
                settled = true;
                break;
            }
            _ => {}
        }
    }

    // [2, 0], the right arm settled and the left still empty, exists only if a second clip
    // started after the stows finished.
    assert!(
        seen.contains(&[2, 0]),
        "phase 2 never ran: the bow must be drawn by a SECOND clip, after both stows finished \
         (saw {seen:?})"
    );
    let stow = seen.iter().position(|v| *v == [1, 1]).unwrap();
    let reach = seen.iter().position(|v| *v == [2, 0]).unwrap();
    assert!(
        reach > stow,
        "the reach must follow the stow, not blend with it (saw {seen:?})"
    );
    assert!(
        settled,
        "the ceremony must end with the pin dropped, leaving the committed state (saw {seen:?})"
    );
}

/// A root that wipes the direction bits the frame a cast arrives: against the base's flags the edge
/// re-arms Stand(0), not locomotion, so Stand overwrites the cast with no transplant.
#[test]
fn a_root_landing_with_the_cast_returns_the_body_to_neutral() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 7.0,
        ..Default::default()
    });
    app.update();
    let gait = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().gait;
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    let overlay = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .overlay
            .map(|o| o.id)
    };
    assert_eq!(gait(&app), Some(5), "running");

    // One frame: the root lands and the cast arrives.
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::ROOT,
        ..Default::default()
    });
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 54,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Gait,
        "the base request wins bone 0 back"
    );
    assert!(
        overlay(&app).is_none(),
        "no torso transplant: Stand(0) is not a locomotion request"
    );
    app.update();
    assert_eq!(gait(&app), Some(0), "fully neutral standing");
    assert!(overlay(&app).is_none(), "and nothing left on the torso");
}

/// The control: a locomotion re-arm still transplants the cast to the torso.
#[test]
fn a_run_starting_under_a_cast_still_transplants_it_up() {
    let mut app = app();
    let unit = jumper(&mut app);
    app.update(); // settle: Stand
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 54,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    let overlay = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .overlay
            .map(|o| o.id)
    };
    assert!(matches!(
        mode(&app),
        super::super::select::Mode::Swing { id: 54, .. }
    ));

    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 7.0,
        ..Default::default()
    });
    app.update();
    assert_eq!(
        overlay(&app),
        Some(54),
        "a locomotion re-arm moves the cast to the torso instead of cutting it"
    );
}

/// Stand and a Walk(4) at the 2.5 yd/s design speed of `ogremage.m2` and `humanmale.m2`.
fn walker_model() -> ModelAnimations {
    let mut walk = clip(4, 2, true);
    walk.move_speed = 2.5;
    ModelAnimations {
        graph: Handle::default(),
        clips: vec![clip(0, 1, true), walk],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    }
}

/// A mount shaped like Horse.m2: it authors neither Sprint 143 nor JumpLandRun 187 and its baked
/// lookup sends both to Run(5); Tiger.m2 and Cat.m2 carry the same 187 row.
fn mount_model() -> ModelAnimations {
    let mut run = clip(5, 2, true);
    run.move_speed = 9.028; // Horse.m2 sequence 16's ModelAnimation::move_speed
    let mut table = vec![
        benilla_formats::PlayableAnim {
            resolved_id: 0,
            dir_flags: 0,
        };
        203
    ];
    for id in [0u16, 5, 37, 38, 39] {
        table[id as usize].resolved_id = id;
    }
    table[143].resolved_id = 5;
    table[187].resolved_id = 5;
    ModelAnimations {
        graph: Handle::default(),
        clips: vec![
            clip(0, 1, true),
            run,
            clip(37, 3, false), // JumpStart
            clip(38, 4, true),  // Jump hang
            clip(39, 5, false), // JumpEnd
        ],
        hand_close: [None, None],
        playable_animation_lookup: table,
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    }
}

fn walk_rate(app: &App, unit: Entity) -> f32 {
    app.world()
        .entity(unit)
        .get::<AnimationPlayer>()
        .unwrap()
        .animation(AnimationNodeIndex::new(2))
        .expect("the walk node is playing")
        .speed()
}

/// `0x7823e6`: a torn-down walker's detached model keeps animating its sequence, driven by no one.
#[test]
fn a_fading_walker_keeps_its_walk() {
    use benilla_world::model_fade::DespawnFade;
    let walking = MovementState {
        flags: move_flags::FORWARD,
        speed: 2.5,
        ..Default::default()
    };
    let mut app = app();
    let spawn = |app: &mut App| {
        app.world_mut()
            .spawn((
                walker_model(),
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                Transform::IDENTITY,
                walking,
            ))
            .id()
    };
    let (fading, control) = (spawn(&mut app), spawn(&mut app));
    app.update();
    for unit in [fading, control] {
        let mut unit = app.world_mut().entity_mut(unit);
        unit.remove::<MovementState>();
    }
    app.world_mut()
        .entity_mut(fading)
        .insert(DespawnFade::default());
    for _ in 0..4 {
        advance(&mut app, 25);
    }
    let gait = |unit: Entity| app.world().entity(unit).get::<AnimDriver>().unwrap().gait;
    assert_eq!(gait(fading), Some(4), "the walk plays on through the fade");
    assert_eq!(gait(control), Some(0), "a live unit stops into Stand");
}

/// A Gordok Ogre-Mage (scale 2.2) walking at vmangos' `speed_walk` 1.6 × 2.5 = 4.0 yd/s cycles at
/// 4.0 / (2.5 × 2.2) = 0.73×; the same unit at scale 1.0 reads 1.60×.
#[test]
fn a_scaled_creatures_walk_cycles_slower_than_an_unscaled_ones() {
    let walking = MovementState {
        flags: move_flags::FORWARD,
        speed: 4.0,
        ..Default::default()
    };
    let mut app = app();
    let ogre = app
        .world_mut()
        .spawn((
            walker_model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            Transform::from_scale(Vec3::splat(2.2)),
            walking,
        ))
        .id();
    let human = app
        .world_mut()
        .spawn((
            walker_model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            Transform::from_scale(Vec3::splat(1.0)),
            walking,
        ))
        .id();
    app.update();
    assert!(
        (walk_rate(&app, ogre) - 0.727_27).abs() < 1e-3,
        "the 2.2x ogre walks its cycle 2.2x slower, not at the scale-blind 1.60x: got {}",
        walk_rate(&app, ogre)
    );
    assert!(
        (walk_rate(&app, human) - 1.6).abs() < 1e-3,
        "an unscaled unit is untouched by the divisor: got {}",
        walk_rate(&app, human)
    );
}

/// The divisor reads the mount model (`[unit+0x98c] ?: [unit+0xb4]`), scaled by the rider's
/// `OBJECT_FIELD_SCALE_X` times its own display column: 1.5 under 2.0 divides by 3.0.
#[test]
fn a_mounts_gait_rate_composes_the_riders_scale_with_the_mounts() {
    let mut app = app();
    let rider = app
        .world_mut()
        .spawn((
            Transform::from_scale(Vec3::splat(2.0)),
            MovementState {
                flags: move_flags::FORWARD,
                speed: 4.0,
                ..Default::default()
            },
        ))
        .id();
    let mount = app
        .world_mut()
        .spawn((
            walker_model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            Transform::from_scale(Vec3::splat(1.5)),
            crate::entities::mount::MountBody { host: rider },
        ))
        .id();
    app.update();
    // 4.0 / (2.5 · 1.5 · 2.0) = 0.533…, at the rider's speed.
    assert!(
        (walk_rate(&app, mount) - 0.533_33).abs() < 1e-3,
        "the mount divides by rider x mount scale: got {}",
        walk_rate(&app, mount)
    );
}

/// A mount's JumpLandRun 187 resolves to Run(5), a rate-scaled clip, so the landing runs at
/// `speed / moveSpeed` like the gait: the rate write covers every mode.
#[test]
fn a_mounted_landing_runs_at_the_gaits_rate_not_at_one_times() {
    let mut app = app();
    let unit = app
        .world_mut()
        .spawn((
            mount_model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            Transform::from_scale(Vec3::splat(1.0)),
            MovementState::default(),
        ))
        .id();
    // Galloping forward at a 100% mount's 14 yd/s: Run at 14 / 9.028 ≈ 1.551×.
    let running = MovementState {
        flags: move_flags::FORWARD,
        speed: 14.0,
        ..Default::default()
    };
    app.world_mut().entity_mut(unit).insert(running);
    app.update();
    let rate = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(AnimationNodeIndex::new(2)) // the Run node
            .map(|a| a.speed())
    };
    let expected = 14.0 / 9.028;
    assert!(
        rate(&app).is_some_and(|r| (r - expected).abs() < 1e-4),
        "the gallop scales by speed: {:?} vs {expected}",
        rate(&app)
    );

    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD | move_flags::FALLING,
        speed: 14.0,
        vertical_speed: 7.9,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    app.update();
    assert!(
        matches!(
            drv_of(&app, unit).mode,
            super::super::select::Mode::Entering(super::super::select::Special::Jump)
        ),
        "an upward launch enters the jump bracket"
    );

    // Touchdown, still holding forward.
    app.world_mut().entity_mut(unit).insert(running);
    app.update();
    assert_eq!(
        drv_of(&app, unit).mode,
        super::super::select::Mode::Land {
            id: 187,
            flags: move_flags::FORWARD
        },
        "a forward landing picks JumpLandRun"
    );
    assert!(
        rate(&app).is_some_and(|r| (r - expected).abs() < 1e-4),
        "the landing clip is the gallop cycle and runs at the gallop's rate: {:?} vs {expected}",
        rate(&app)
    );
}

fn drv_of(app: &App, unit: Entity) -> &AnimDriver {
    app.world().entity(unit).get::<AnimDriver>().unwrap()
}

/// The mount arm is an ordinary primary play of 91 `Mount` on bone 0, so it displaces the summon's
/// full-body cast clip at once.
#[test]
fn the_mount_transition_takes_bone_0_back_from_a_full_body_one_shot() {
    use benilla_protocol::ObjectFields;

    /// `UNIT_FIELD_MOUNTDISPLAYID`.
    const FIELD_MOUNTDISPLAYID: u16 = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
    const SPELL_CAST_OMNI: u16 = 54;
    const MOUNT: u16 = 91;

    let mut app = app();
    let model = ModelAnimations {
        graph: Handle::default(),
        clips: vec![
            clip(0, 1, true),                // Stand
            clip(MOUNT, 2, true),            // Mount, the seat pose
            clip(SPELL_CAST_OMNI, 3, false), // the cast release, full body
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            crate::net::ObjectStore(ObjectFields::from_pairs(&[(FIELD_MOUNTDISPLAYID, 0)])),
            MovementState::default(),
        ))
        .id();
    let mount_field = |app: &mut App, v: u32| {
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::net::ObjectStore(ObjectFields::from_pairs(&[(
                FIELD_MOUNTDISPLAYID,
                v,
            )])));
    };
    let playing = |app: &App| drv_of(app, unit).active_anim();

    app.update();
    assert_eq!(playing(&app), Some(0), "standing, unmounted");

    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: SPELL_CAST_OMNI,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    assert_eq!(
        playing(&app),
        Some(SPELL_CAST_OMNI),
        "the release clip takes bone 0 while the caster is still on foot"
    );

    mount_field(&mut app, 2404);
    app.update();
    assert_eq!(
        playing(&app),
        Some(MOUNT),
        "the mount arm displaces the cast clip — it does not wait for it to finish"
    );

    app.update();
    assert_eq!(playing(&app), Some(MOUNT));

    // Dismount, the watcher's other leg: the teardown arms Stand on the same bone.
    mount_field(&mut app, 0);
    app.update();
    assert_eq!(playing(&app), Some(0), "back on its own feet, standing");
}

/// The mount watcher's two op4 calls differ in one literal: the build cross-fades, the teardown
/// cuts, seen in the outgoing weight.
#[test]
fn the_dismount_cuts_the_saddle_pose_where_the_mount_up_blends_into_it() {
    use benilla_protocol::ObjectFields;

    const FIELD_MOUNTDISPLAYID: u16 = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
    const MOUNT: u16 = 91;
    let stand_node = AnimationNodeIndex::new(1);
    let mount_node = AnimationNodeIndex::new(2);

    let mut app = app();
    // A long blend, so a fade cannot pass for a cut.
    let mut stand = clip(0, 1, true);
    let mut mount = clip(MOUNT, 2, true);
    stand.blend_time = 2.0;
    mount.blend_time = 2.0;
    let model = ModelAnimations {
        graph: Handle::default(),
        clips: vec![stand, mount],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            crate::net::ObjectStore(ObjectFields::from_pairs(&[(FIELD_MOUNTDISPLAYID, 0)])),
            MovementState::default(),
        ))
        .id();
    let mount_field = |app: &mut App, v: u32| {
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::net::ObjectStore(ObjectFields::from_pairs(&[(
                FIELD_MOUNTDISPLAYID,
                v,
            )])));
    };
    let weight = |app: &App, node| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(node)
            .map_or(0.0, |a| a.weight())
    };

    app.update();
    assert_eq!(drv_of(&app, unit).active_anim(), Some(0));

    mount_field(&mut app, 2404);
    app.update();
    assert_eq!(drv_of(&app, unit).active_anim(), Some(MOUNT));
    assert!(
        weight(&app, stand_node) > 0.5,
        "the mount-up cross-fades: the outgoing pose is still weighted in"
    );

    mount_field(&mut app, 0);
    app.update();
    assert_eq!(drv_of(&app, unit).active_anim(), Some(0));
    assert_eq!(
        weight(&app, mount_node),
        0.0,
        "the dismount CUTS: Mount(91) contributes nothing the frame the field clears"
    );
}

/// A shooter's model: Stand, Run, and the bow Load/Hold pair.
fn archer_model() -> ModelAnimations {
    ModelAnimations {
        graph: Handle::default(),
        clips: vec![
            clip(0, 1, true),    // Stand
            clip(5, 2, true),    // Run
            clip(105, 3, false), // LoadBow, the pull
            clip(109, 4, true),  // HoldBow, the drawn hold
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    }
}

/// `$BWP` sets the nock latch and `$BWR` clears it, and only standing clips carry either tag, so
/// moving drops the latch; the ammo display cache survives.
#[test]
fn a_running_shooter_drops_the_nocked_arrow_and_keeps_its_ammo_cache() {
    let mut app = app();
    let unit = app
        .world_mut()
        .spawn((
            archer_model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            crate::net::SelfPlayer,
            Wielded {
                ranged: Some((2, 0x2)), // bow
                ..Default::default()
            },
            crate::creature_anim::NockedAmmo { display_id: 5996 },
            crate::creature_anim::NockLatch,
        ))
        .id();
    app.world_mut().write_message(SheathRequest {
        entity: unit,
        state: 2,
    });
    app.update();
    let latched = |app: &App| {
        app.world()
            .entity(unit)
            .get::<crate::creature_anim::NockLatch>()
            .is_some()
    };
    assert!(latched(&app), "standing drawn: the arrow stays nocked");

    app.world_mut().entity_mut(unit).insert(MovementState {
        speed: 7.0,
        flags: move_flags::FORWARD,
        ..Default::default()
    });
    app.update();
    assert!(
        !latched(&app),
        "moving un-nocks: the arrow leaves the hand and the string relaxes"
    );
    assert!(
        app.world()
            .entity(unit)
            .get::<crate::creature_anim::NockedAmmo>()
            .is_some(),
        "…but the ammo DISPLAY cache survives — the next pull re-nocks the same arrow without \
         waiting on a fresh SMSG_SPELL_START"
    );
}

/// The drawn idle enters on the local auto-repeat bit `0x200` alone, never `0x400`.
#[test]
fn the_weapon_visual_hold_alone_never_puts_a_shooter_in_the_drawn_idle() {
    let spawn = |app: &mut App, auto_repeat: bool| {
        let mut e = app.world_mut().spawn((
            archer_model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            crate::net::SelfPlayer,
            Wielded {
                ranged: Some((2, 0x2)),
                ..Default::default()
            },
            // Set by any ranged spell's visual, and not cleared at volley end.
            crate::creature_anim::RangedHold,
        ));
        if auto_repeat {
            e.insert(crate::creature_anim::AutoRepeatArmed);
        }
        e.id()
    };
    let mut app = app();
    let shot_once = spawn(&mut app, false);
    let shooting = spawn(&mut app, true);
    for unit in [shot_once, shooting] {
        app.world_mut().write_message(SheathRequest {
            entity: unit,
            state: 2,
        });
    }
    app.update();
    app.update();
    let gait = |app: &App, e: Entity| app.world().entity(e).get::<AnimDriver>().unwrap().gait;
    assert_eq!(
        gait(&app, shot_once),
        Some(0),
        "a hunter who fired one Multi-Shot and stopped stands normally — the bow stays drawn \
         (nothing stows on combat end), but they are not aiming it"
    );
    assert_eq!(
        gait(&app, shooting),
        Some(105),
        "…while an actively auto-repeating shooter pulls the bow: the `0x200` entry"
    );
}

/// A fire clip's completion reaches the dispatcher via its deferred site: slot 22 recomputes to a
/// re-pull, whose `$BWP` re-nocks, and a finished Load arms the Hold (slots 11/12/15).
#[test]
fn a_mid_volley_fire_clip_re_pulls_and_the_pull_promotes_to_the_hold() {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    // Stand-in spans; only the order of completions matters.
    const PULL: f32 = 0.7;
    const FIRE: f32 = 0.5;

    let mut app = app();
    let asset = |app: &mut App, secs: f32| {
        let mut c = AnimationClip::default();
        c.set_duration(secs);
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    let (stand, pull, fire, hold) = (
        asset(&mut app, 1.0),
        asset(&mut app, PULL),
        asset(&mut app, FIRE),
        asset(&mut app, 1.0),
    );
    let (graph, nodes) = AnimationGraph::from_clips([stand, pull, fire, hold]);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);

    // HumanMale authors all four; only 109 is a loop.
    let mut stand_clip = clip(0, 0, true);
    stand_clip.node = nodes[0];
    let mut pull_clip = clip(105, 0, false);
    pull_clip.node = nodes[1];
    pull_clip.duration = PULL;
    let mut fire_clip = clip(46, 0, false);
    fire_clip.node = nodes[2];
    fire_clip.duration = FIRE;
    let mut hold_clip = clip(109, 0, true);
    hold_clip.node = nodes[3];
    hold_clip.duration = 1.0;

    let unit = app
        .world_mut()
        .spawn((
            ModelAnimations {
                graph: graph_handle.clone(),
                clips: vec![stand_clip, pull_clip, fire_clip, hold_clip],
                hand_close: [None, None],
                playable_animation_lookup: Vec::new(),
                animation_lookup: Vec::new(),
                global_bones: Vec::new(),
                first_seq: None,
                pose: Default::default(),
            },
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            crate::net::SelfPlayer,
            Wielded {
                ranged: Some((2, 0x2)), // bow
                ..Default::default()
            },
            crate::creature_anim::AutoRepeatArmed,
        ))
        .id();
    app.world_mut().write_message(SheathRequest {
        entity: unit,
        state: 2,
    });
    app.update();
    app.update();
    let gait = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().gait;
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;

    assert_eq!(gait(&app), Some(105), "the volley opens with the pull");

    // The extra frame: clips advance in `PostUpdate`, after the driver, which sees a completion
    // one frame late.
    advance(&mut app, 1000);
    app.update();
    assert_eq!(
        gait(&app),
        Some(109),
        "a finished LoadBow yields HoldBow — the drawn pose the shooter sits in between shots"
    );

    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 46,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Swing {
            id: 46,
            under: None,
        },
        "AttackBow takes bone 0"
    );

    advance(&mut app, 1000);
    app.update();
    assert_eq!(
        mode(&app),
        super::super::select::Mode::Gait,
        "the fire clip's completion recomputes the base (slot 22's bare base recompute)"
    );
    // The recompute clears the gait and re-picks it the next frame.
    app.update();
    assert_eq!(
        gait(&app),
        Some(105),
        "…and the shooter RE-PULLS: the per-shot reload, whose $BWP re-nocks the arrow"
    );

    advance(&mut app, 1000);
    app.update();
    assert_eq!(
        gait(&app),
        Some(109),
        "fire → re-pull → hold, once per shot"
    );

    // The volley's cancel only clears the bit (`0x715ac0`): the hold plays to its own end.
    app.world_mut()
        .entity_mut(unit)
        .remove::<crate::creature_anim::AutoRepeatArmed>();
    app.update();
    app.update();
    assert_eq!(gait(&app), Some(109), "the cancel re-picks nothing");
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::MoveEventCue::next());
    app.update();
    assert_eq!(
        gait(&app),
        Some(0),
        "the next re-pick stands the shooter up"
    );
}

/// Every shot of a volley arms AttackBow(46): it is not in the combat set, so the fast path never
/// parks it, and the same-id dedup finds it finished.
#[test]
fn every_shot_of_a_volley_re_arms_the_fire_clip_through_the_emote_lane() {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    /// Stand-in spans; a fire clip only has to be far shorter than a bow's ~3 s between shots.
    const PULL: f32 = 0.7;
    const FIRE: f32 = 0.5;

    let mut app = app();
    let asset = |app: &mut App, secs: f32| {
        let mut c = AnimationClip::default();
        c.set_duration(secs);
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    let (stand, pull, fire) = (
        asset(&mut app, 1.0),
        asset(&mut app, PULL),
        asset(&mut app, FIRE),
    );
    let (graph, nodes) = AnimationGraph::from_clips([stand, pull, fire]);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);

    // Unlike `archer_model`, this authors 46, as HumanMale.m2 does.
    let mut stand_clip = clip(0, 0, true);
    stand_clip.node = nodes[0];
    let mut pull_clip = clip(105, 0, false);
    pull_clip.node = nodes[1];
    pull_clip.duration = PULL;
    let mut fire_clip = clip(46, 0, false);
    fire_clip.node = nodes[2];
    fire_clip.duration = FIRE;

    let unit = app
        .world_mut()
        .spawn((
            ModelAnimations {
                graph: graph_handle.clone(),
                clips: vec![stand_clip, pull_clip, fire_clip],
                hand_close: [None, None],
                playable_animation_lookup: Vec::new(),
                animation_lookup: Vec::new(),
                global_bones: Vec::new(),
                first_seq: None,
                pose: Default::default(),
            },
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            crate::net::SelfPlayer,
            Wielded {
                ranged: Some((2, 0x2)), // bow
                ..Default::default()
            },
            crate::creature_anim::AutoRepeatArmed,
        ))
        .id();

    // `SMSG_SPELL_START`'s ranged snap draws, and the shooter pulls.
    app.world_mut().write_message(SheathRequest {
        entity: unit,
        state: 2,
    });
    app.update();
    app.update();
    let gait = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().gait;
    let mode = |app: &App| app.world().entity(unit).get::<AnimDriver>().unwrap().mode;
    let deferred = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .deferred
    };
    let fire_running = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(nodes[2])
            .map(|a| !a.is_finished())
    };
    assert_eq!(gait(&app), Some(105), "the volley opens with the pull");

    const FIRING: super::super::select::Mode = super::super::select::Mode::Swing {
        id: 46,
        under: None,
    };
    for shot in 1..=3u64 {
        // `SMSG_SPELL_GO`'s cast kit, through the router.
        app.world_mut().write_message(EmoteAnim {
            entity: unit,
            anim_id: 46,
            seq: shot,
            via_player: false,
            play: Default::default(),
        });
        app.update();
        assert_eq!(mode(&app), FIRING, "shot {shot} takes bone 0");
        assert_eq!(
            fire_running(&app),
            Some(true),
            "shot {shot}'s release clip is armed and RUNNING — neither the combat fast-path nor \
             the same-id dedup swallowed it"
        );
        assert_eq!(
            deferred(&app),
            None,
            "shot {shot} was a normal arm, not a fast-path park"
        );

        // The ~3 s to the next shot as one frame: the clip finishes in `PostUpdate`, after the
        // driver has run, so the driver has not yet seen the completion.
        advance(&mut app, 3000);
        assert_eq!(
            fire_running(&app),
            Some(false),
            "shot {shot}'s clip finished long before the next — which is exactly what keeps the \
             same-id dedup from eating shot {}",
            shot + 1
        );
        assert_eq!(
            mode(&app),
            FIRING,
            "…and the driver has not seen the completion yet: the base is still the swing"
        );
        assert_eq!(
            gait(&app),
            None,
            "…so no gait is picked yet; the recompute and the re-pull come a frame later"
        );
    }

    // The volley ends: the cancel's base recompute.
    app.world_mut()
        .entity_mut(unit)
        .remove::<crate::creature_anim::AutoRepeatArmed>();
    app.update();
    app.update();
    assert_eq!(
        gait(&app),
        Some(0),
        "dropping the arm stands the shooter up"
    );
}

/// A vendor on real clip assets with HumanMale's timings: Stand 2.667 s (blend 0.5 s), the shuffles
/// 0.5 s (blend 0.25 s) with `replay = (0,0)`, as all 1130 shipped shuffle records carry, so a
/// window is one span. Nodes: Stand, ShuffleLeft, ShuffleRight.
fn spawn_vendor(app: &mut App) -> (Entity, Vec<AnimationNodeIndex>) {
    use benilla_protocol::EntityKind;
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    let handles: Vec<_> = [2.667f32, 0.5, 0.5]
        .iter()
        .map(|d| {
            let mut c = AnimationClip::default();
            c.set_duration(*d);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let seq = |id: u16, node, duration: f32, blend_time: f32| AnimClip {
        node,
        duration,
        blend_time,
        replay: (0, 0),
        ..clip(id, 0, true)
    };
    let anims = ModelAnimations {
        graph: graph_handle.clone(),
        clips: vec![
            seq(0, nodes[0], 2.667, 0.5),
            seq(11, nodes[1], 0.5, 0.25),
            seq(12, nodes[2], 0.5, 0.25),
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    // Five yards east of the origin, facing +x: its back to a player north-west of it.
    let npc = app
        .world_mut()
        .spawn((
            anims,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            crate::net::NetEntity {
                kind: EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            },
            crate::net::ObjectStore::default(),
            Transform {
                translation: benilla_assets::coords::wow_to_bevy([5.0, 0.0, 0.0]),
                rotation: Quat::from_rotation_y(0.0),
                ..default()
            },
        ))
        .id();
    (npc, nodes)
}

/// The facing producer and this driver together: the latch holds while the yaw the pump applies
/// exceeds 1e-5, and the shuffle ends at its own window, since the reference's per-frame turn tail
/// cannot stop one.
#[test]
fn the_interaction_face_me_shuffles_its_feet_for_the_whole_turn() {
    let mut app = app();
    app.init_resource::<crate::net::GuidIndex>()
        .init_resource::<crate::ui_session::InteractTarget>();
    app.add_systems(
        Update,
        crate::net::drive_display_facing.before(drive_animations),
    );
    // Off the vendor's axis at a bearing of ~2.60 rad; exactly ±pi would sit on the yaw wrap.
    app.world_mut().spawn((
        crate::net::SelfPlayer,
        crate::net::ActiveMover,
        Transform::from_translation(benilla_assets::coords::wow_to_bevy([0.0, 3.0, 0.0])),
    ));
    let (npc, nodes) = spawn_vendor(&mut app);

    let gait = |app: &App| app.world().entity(npc).get::<AnimDriver>().unwrap().gait;
    let turning = |app: &App| app.world().entity(npc).contains::<crate::net::FacingStep>();
    let shuffle_weight = |app: &App| {
        let p = app.world().entity(npc).get::<AnimationPlayer>().unwrap();
        nodes[1..]
            .iter()
            .filter_map(|n| p.animation(*n).map(|a| a.weight()))
            .fold(0.0f32, f32::max)
    };
    // `ms` of 16 ms frames: the peak shuffle weight, and whether `want` held the gait slot.
    let run = |app: &mut App, ms: u64, want: u16| {
        let (mut peak, mut held) = (0.0f32, true);
        for _ in 0..(ms / 16) {
            advance(app, 16);
            peak = peak.max(shuffle_weight(app));
            held &= gait(app) == Some(want);
        }
        (peak, held)
    };

    let (peak, _) = run(&mut app, 128, 0);
    assert_eq!(gait(&app), Some(0), "no window, no turn");
    assert_eq!(peak, 0.0, "and no shuffle to be seen");

    // Open its window. 256 ms covers the ease (ten pumps, ~160 ms) and the 250 ms blend-in.
    const VENDOR: u64 = 0xF130_0000_0000_0042;
    app.world_mut()
        .resource_mut::<crate::net::GuidIndex>()
        .0
        .insert(VENDOR, npc);
    app.world_mut()
        .resource_mut::<crate::ui_session::InteractTarget>()
        .0 = Some(VENDOR);
    let (peak, held) = run(&mut app, 256, 11);
    assert!(held, "the whole turn is ShuffleLeft, got {:?}", gait(&app));
    assert!(
        peak > 0.95,
        "the shuffle blends the whole way in; the frozen-feet defect peaked at 0.32, got {peak}"
    );

    // The ease has settled; the shuffle holds to its 500 ms window.
    assert!(!turning(&app), "the ease has settled");
    let (_, held) = run(&mut app, 192, 11);
    assert!(
        held,
        "the shuffle is held past the settle to its own window, got {:?}",
        gait(&app)
    );

    // Released at the window: the completion dispatcher's row recomputes, and the chain answers
    // Stand.
    run(&mut app, 160, 0);
    assert_eq!(
        gait(&app),
        Some(0),
        "the completed window returns it to Stand"
    );
    // Let Stand's 500 ms blend finish: a turn mid-fade would stack three tracks here, where the
    // reference refuses to re-seed a blend short of half weight.
    run(&mut app, 640, 0);

    // Closing it swings the vendor back to its wire facing, shuffling the other way.
    app.world_mut()
        .resource_mut::<crate::ui_session::InteractTarget>()
        .0 = None;
    let (peak, held) = run(&mut app, 256, 12);
    assert!(held, "the swing back is ShuffleRight, got {:?}", gait(&app));
    assert!(peak > 0.95, "and blends the whole way in: {peak}");
}

/// Disarm has no selector case: the weapon getter's held read hands the swing and the Ready idle a
/// null hand. The swing is then unarmed, and the idle is the off hand's (`0x714ded`).
#[test]
fn a_disarmed_attacker_swings_unarmed_and_stands_by_its_off_hand() {
    fn model() -> ModelAnimations {
        ModelAnimations {
            graph: Handle::default(),
            clips: vec![
                clip(0, 1, true),    // Stand
                clip(17, 2, false),  // Attack1H, the sword swing
                clip(16, 3, false),  // AttackUnarmed, the fist
                clip(26, 4, true),   // Ready1H
                clip(25, 5, true),   // ReadyUnarmed
                clip(88, 6, false),  // AttackOffPierce, the off-hand dagger
                clip(117, 7, false), // AttackUnarmedOff, the off-hand fist
            ],
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }
    const DAGGER: Option<(u8, u8)> = Some((2, 0xf));
    // A sword, engaged; the disarm bit and the off hand differ.
    fn fighter(app: &mut App, disarmed: bool, off: Option<(u8, u8)>) -> Entity {
        app.world_mut()
            .spawn((
                model(),
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                Engaged(0),
                Wielded {
                    main: Some((2, 0x7)), // 1H sword
                    off,
                    main_sheath: 3,
                    off_sheath: 3,
                    disarmed,
                    ..Default::default()
                },
            ))
            .id()
    }
    let gait = |app: &App, unit: Entity| app.world().entity(unit).get::<AnimDriver>().unwrap().gait;
    let playing = |app: &App, unit: Entity, node: u32| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(AnimationNodeIndex::new(node as usize))
            .is_some()
    };

    let mut stand = app();
    let armed = fighter(&mut stand, false, DAGGER);
    let disarmed = fighter(&mut stand, true, DAGGER);
    let empty = fighter(&mut stand, true, None);
    stand.update();
    assert_eq!(gait(&stand, armed), Some(26), "the sword stands Ready1H");
    assert_eq!(gait(&stand, disarmed), Some(26), "the dagger stands it too");
    assert_eq!(
        gait(&stand, empty),
        Some(25),
        "with no off hand, ReadyUnarmed"
    );

    // A fresh pair per hand: a second swing over a live one would park.
    let swings = |hit_info: u32| {
        let mut app = app();
        let armed = fighter(&mut app, false, DAGGER);
        let disarmed = fighter(&mut app, true, DAGGER);
        app.update();
        for (unit, seq) in [(armed, 1u64), (disarmed, 2)] {
            app.world_mut().write_message(SwingMessage {
                attacker: unit,
                victim: None,
                hit_info,
                victim_state: 1,
                damage: 7,
                displayed: true,
                school: 1,
                seq,
            });
        }
        app.update();
        let nodes = |unit| {
            (1..8u32)
                .filter(|n| playing(&app, unit, *n))
                .collect::<Vec<_>>()
        };
        (nodes(armed), nodes(disarmed))
    };

    // The main-hand swing, HitInfo bit 0x4 clear.
    let (armed_nodes, disarmed_nodes) = swings(0);
    assert!(
        armed_nodes.contains(&2),
        "the armed control swings Attack1H: {armed_nodes:?}"
    );
    assert!(
        disarmed_nodes.contains(&3) && !disarmed_nodes.contains(&2),
        "the disarmed attacker swings AttackUnarmed(16), never the sword's clip: {disarmed_nodes:?}"
    );

    // The off-hand swing (bit 0x4): the gate's first probe is the main hand, and a weapon there
    // cancels it, so a disarmed dual-wielder keeps its dagger.
    let (armed_nodes, disarmed_nodes) = swings(0x4);
    assert!(
        armed_nodes.contains(&6),
        "the armed control stabs AttackOffPierce: {armed_nodes:?}"
    );
    assert!(
        disarmed_nodes.contains(&6) && !disarmed_nodes.contains(&7),
        "the disarmed off hand KEEPS its dagger — 88, not 117: {disarmed_nodes:?}"
    );
}

/// With no main-hand weapon the disarm falls to the off hand: AttackUnarmedOff(117).
#[test]
fn an_off_hand_only_fighter_is_the_case_that_punches_off_hand() {
    let mut app = app();
    let unit = app
        .world_mut()
        .spawn((
            ModelAnimations {
                graph: Handle::default(),
                clips: vec![
                    clip(0, 1, true),
                    clip(16, 3, false),  // AttackUnarmed
                    clip(88, 6, false),  // AttackOffPierce
                    clip(117, 7, false), // AttackUnarmedOff
                ],
                hand_close: [None, None],
                playable_animation_lookup: Vec::new(),
                animation_lookup: Vec::new(),
                global_bones: Vec::new(),
                first_seq: None,
                pose: Default::default(),
            },
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            Wielded {
                main: None,          // nothing here to take the disarm
                off: Some((2, 0xf)), // so the dagger is what it hides
                disarmed: true,
                ..Default::default()
            },
        ))
        .id();
    app.update();
    app.world_mut().write_message(SwingMessage {
        attacker: unit,
        victim: None,
        hit_info: 0x4,
        victim_state: 1,
        damage: 7,
        displayed: true,
        school: 1,
        seq: 1,
    });
    app.update();
    let playing = |node: u32| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(AnimationNodeIndex::new(node as usize))
            .is_some()
    };
    assert!(playing(7), "AttackUnarmedOff(117)");
    assert!(!playing(6), "not the dagger's own clip");
}

/// At play time Special1H(57) turns SpecialUnarmed(118) only with both hands empty.
#[test]
fn a_special_goes_unarmed_only_when_both_hands_are_empty() {
    let model = || ModelAnimations {
        graph: Handle::default(),
        clips: vec![
            clip(0, 1, true),
            clip(57, 2, false),  // Special1H, the kit's weapon spin
            clip(118, 3, false), // SpecialUnarmed
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let mut app = app();
    let spin = |app: &mut App, w: Wielded| {
        let unit = app
            .world_mut()
            .spawn((
                model(),
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                w,
            ))
            .id();
        app.update();
        app.world_mut().write_message(EmoteAnim {
            entity: unit,
            anim_id: 57,
            seq: 1,
            via_player: false,
            play: Default::default(),
        });
        unit
    };
    let armed = spin(
        &mut app,
        Wielded {
            main: Some((2, 0xf)),
            ..Default::default()
        },
    );
    let dual = spin(
        &mut app,
        Wielded {
            main: Some((2, 0x7)),
            off: Some((2, 0xf)),
            disarmed: true,
            ..Default::default()
        },
    );
    let alone = spin(
        &mut app,
        Wielded {
            main: Some((2, 0x7)),
            disarmed: true,
            ..Default::default()
        },
    );
    app.update();
    let playing = |app: &App, unit: Entity, node: u32| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(AnimationNodeIndex::new(node as usize))
            .is_some()
    };
    assert!(playing(&app, armed, 2), "control: the weapon spin");
    assert!(
        playing(&app, dual, 2),
        "a disarmed dual-wielder still has a hand full — the weapon spin"
    );
    assert!(
        playing(&app, alone, 3) && !playing(&app, alone, 2),
        "both hands empty to the gate — SpecialUnarmed(118)"
    );
}

/// `DO_NOT_PLAY_WOUND_ANIM` (`type_flags & 0x8`) refuses every flinch inside the flinch itself; the
/// control carries the neighbouring bits `0x30` and must still flinch.
#[test]
fn a_no_wound_creature_takes_no_flinch() {
    fn model() -> ModelAnimations {
        ModelAnimations {
            graph: Handle::default(),
            clips: vec![
                clip(0, 1, true),  // Stand
                clip(8, 2, false), // StandWound
            ],
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }
    fn streamed(entry: u32) -> crate::net::ObjectStore {
        crate::net::ObjectStore(ObjectFields::from_pairs(&[(OBJECT_FIELD_ENTRY, entry)]))
    }
    const OBJECT_FIELD_ENTRY: u16 = 3;
    const SKELETON: u32 = 1783; // a Scarlet Monastery skeleton's template entry
    const WOLF: u32 = 69;

    let mut app = app();
    let record = |type_flags: u32| crate::names::CreatureRecord {
        cursor_name: None,
        name: "victim".into(),
        subname: None,
        creature_type: 6, // Undead
        pet_family: 0,
        rank: 0,
        type_flags,
        civilian: false,
        racial_leader: false,
        display_id: 0,
        ..Default::default()
    };
    {
        let mut names = app.world_mut().resource_mut::<crate::names::NameCache>();
        names.insert_creature(SKELETON, Some(record(DO_NOT_PLAY_WOUND_ANIM)));
        names.insert_creature(WOLF, Some(record(NO_FACTION_TOOLTIP | MORE_AUDIBLE)));
    }

    let spawn = |app: &mut App, entry: u32| {
        app.world_mut()
            .spawn((
                model(),
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                streamed(entry),
            ))
            .id()
    };
    let skeleton = spawn(&mut app, SKELETON);
    let wolf = spawn(&mut app, WOLF);
    // Not yet queried: the null-record leg passes.
    let unqueried = spawn(&mut app, 4242);
    app.update(); // settle every base on Stand

    for e in [skeleton, wolf, unqueried] {
        app.world_mut().write_message(flinch(e));
    }
    app.update();

    let wound = |e: Entity| {
        app.world()
            .entity(e)
            .get::<AnimDriver>()
            .unwrap()
            .wound
            .is_some()
    };
    assert!(
        !wound(skeleton),
        "DO_NOT_PLAY_WOUND_ANIM refuses the flinch"
    );
    assert!(
        wound(wolf),
        "the neighbouring bits (0x10 / 0x20) must not gate the flinch"
    );
    assert!(
        wound(unqueried),
        "a template we have not received reads as unflagged — the reference's null-record leg"
    );
}

/// The flag also refuses the parry, which the `$CPP` ladder enters only on victimState 3, so a
/// flagged creature still dodges.
#[test]
fn the_no_wound_flag_takes_the_parry_but_not_the_dodge() {
    fn model() -> ModelAnimations {
        ModelAnimations {
            graph: Handle::default(),
            clips: vec![
                clip(0, 1, true),   // Stand
                clip(21, 2, false), // Parry1H, a 1H sword's parry
                clip(30, 3, false), // Dodge
            ],
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }
    const OBJECT_FIELD_ENTRY: u16 = 3;
    const FLAGGED: u32 = 3870; // Stone Sleeper, which carries the bit in the world DB
    const PLAIN: u32 = 69;

    let mut app = app();
    let record = |type_flags: u32| crate::names::CreatureRecord {
        cursor_name: None,
        name: "victim".into(),
        subname: None,
        creature_type: 6,
        pet_family: 0,
        rank: 0,
        type_flags,
        civilian: false,
        racial_leader: false,
        display_id: 0,
        ..Default::default()
    };
    {
        let mut names = app.world_mut().resource_mut::<crate::names::NameCache>();
        names.insert_creature(FLAGGED, Some(record(DO_NOT_PLAY_WOUND_ANIM)));
        names.insert_creature(PLAIN, Some(record(0)));
    }
    let spawn = |app: &mut App, entry: u32| {
        app.world_mut()
            .spawn((
                model(),
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                // A 1H sword: `defense_anim` sends class 2 subclass 7 to Parry1H(21).
                Wielded {
                    main: Some((2, 7)),
                    ..Default::default()
                },
                crate::net::ObjectStore(ObjectFields::from_pairs(&[(OBJECT_FIELD_ENTRY, entry)])),
            ))
            .id()
    };
    let flagged = spawn(&mut app, FLAGGED);
    let plain = spawn(&mut app, PLAIN);
    let dodger = spawn(&mut app, FLAGGED);
    app.update(); // settle every base on Stand

    for (victim, victim_state) in [(flagged, 3), (plain, 3), (dodger, 2)] {
        app.world_mut()
            .write_message(crate::creature_anim::DefenseAnim {
                victim,
                victim_state,
            });
    }
    app.update();

    let base = |e: Entity| {
        app.world()
            .entity(e)
            .get::<AnimationTransitions>()
            .unwrap()
            .get_main_animation()
            .map(|n| n.index())
    };
    assert_eq!(
        base(flagged),
        Some(1),
        "flagged: no parry — the base holds Stand"
    );
    assert_eq!(base(plain), Some(2), "unflagged: Parry1H(21) plays");
    assert_eq!(
        base(dodger),
        Some(3),
        "the flag does not reach DODGE — it enters only on victimState 3"
    );
}

/// A combat play over a live combat anim parks and leaves that anim on the base.
#[test]
fn a_combat_over_combat_fast_path_parks_and_plays_nothing() {
    let mut app = app();
    let unit = jumper(&mut app);
    let parked = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .deferred
    };
    app.update(); // settle: Stand
                  // Special1H(57) is in the combat set.
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 57,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    let kit = base_anim_lock::main_node(&app, unit);
    // A second combat request, AttackUnarmed(16), while the first runs.
    app.world_mut().write_message(SwingMessage {
        attacker: unit,
        victim: None,
        hit_info: 0x2,
        victim_state: 1,
        damage: 21,
        displayed: true,
        school: 1,
        seq: 2,
    });
    app.update();
    assert_eq!(
        parked(&app),
        Some(16),
        "the swing parks behind the kit clip — the fast path fired"
    );
    assert_eq!(
        base_anim_lock::main_node(&app, unit),
        kit,
        "the kit clip runs on"
    );
}

/// The base-animation lock: a stun root's recompute asks for `Stand(0)` and the play call's guard
/// on `[unit+0xa38] & 0xc0000` refuses it, so a `Knockdown` (Lash, spell 6607) runs its 2000 ms.
mod base_anim_lock {
    use super::*;
    use crate::creature_anim::driver::play::{BaseArm, Bone};
    use crate::creature_anim::{BaseAnimRecompute, Mode};

    /// Nodes of Stand and the locking Knockdown; SpecialUnarmed, which takes no lock, is node 3.
    const STAND_NODE: u32 = 1;
    const KNOCKDOWN_NODE: u32 = 2;

    fn model() -> ModelAnimations {
        ModelAnimations {
            graph: Handle::default(),
            clips: vec![
                clip(0, STAND_NODE, true),        // Stand
                clip(121, KNOCKDOWN_NODE, false), // Knockdown, takes the lock
                clip(118, 3, false),              // SpecialUnarmed, takes none
            ],
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    fn victim(app: &mut App) -> Entity {
        app.world_mut()
            .spawn((
                model(),
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
            ))
            .id()
    }

    pub(super) fn main_node(app: &App, unit: Entity) -> Option<AnimationNodeIndex> {
        app.world()
            .entity(unit)
            .get::<AnimationTransitions>()
            .unwrap()
            .get_main_animation()
    }

    fn oneshot(app: &mut App, unit: Entity, anim_id: u16) {
        app.world_mut().write_message(EmoteAnim {
            entity: unit,
            anim_id,
            seq: 1,
            via_player: false,
            play: Default::default(),
        });
        app.update();
    }

    fn recompute(app: &mut App, unit: Entity, anim_id: u16) {
        app.world_mut().write_message(BaseAnimRecompute {
            entity: unit,
            anim_id,
            play: Default::default(),
        });
        app.update();
    }

    /// A base `Knockdown` survives the stun root's recompute: the `Stand` it asks for is refused.
    #[test]
    fn a_knockdown_survives_the_base_recompute() {
        let mut app = app();
        let unit = victim(&mut app);
        oneshot(&mut app, unit, 121);
        assert_eq!(
            main_node(&app, unit),
            Some(AnimationNodeIndex::new(KNOCKDOWN_NODE as usize)),
            "the impact kit's Knockdown holds the base"
        );

        recompute(&mut app, unit, 14); // the state kit's `Stun`, which is never played

        assert_eq!(
            main_node(&app, unit),
            Some(AnimationNodeIndex::new(KNOCKDOWN_NODE as usize)),
            "the recompute fires, resolves Stand, and the lock refuses it — the clip stays"
        );
        assert_eq!(
            app.world().entity(unit).get::<AnimDriver>().unwrap().gait,
            None,
            "and nothing may claim the base holds Stand: the target stays unset so the selector \
             tries again once the clip releases the lock"
        );
    }

    /// An ordinary one-shot takes no lock, so the same recompute ends it.
    #[test]
    fn a_non_locking_one_shot_is_cut_by_the_same_recompute() {
        let mut app = app();
        let unit = victim(&mut app);
        oneshot(&mut app, unit, 118);
        assert!(
            matches!(
                app.world().entity(unit).get::<AnimDriver>().unwrap().mode,
                Mode::Swing { id: 118, .. }
            ),
            "SpecialUnarmed holds the base slot"
        );

        recompute(&mut app, unit, 14);

        assert_eq!(
            main_node(&app, unit),
            Some(AnimationNodeIndex::new(STAND_NODE as usize)),
            "nothing refused the Stand, so it took the slot"
        );
    }

    /// A state kit naming the id already playing does nothing at all.
    #[test]
    fn a_matching_state_kit_anim_leaves_the_base_alone() {
        let mut app = app();
        let unit = victim(&mut app);
        oneshot(&mut app, unit, 118);
        recompute(&mut app, unit, 118);
        assert!(
            matches!(
                app.world().entity(unit).get::<AnimDriver>().unwrap().mode,
                Mode::Swing { id: 118, .. }
            ),
            "already playing it — the leg leaves the block having done nothing"
        );
    }

    /// The locking Knockdown and the airborne clips.
    fn airborne_model() -> ModelAnimations {
        ModelAnimations {
            graph: Handle::default(),
            clips: vec![
                clip(0, STAND_NODE, true),        // Stand
                clip(121, KNOCKDOWN_NODE, false), // Knockdown, takes the lock
                clip(37, 3, false),               // JumpStart
                clip(38, 4, true),                // Jump hang
                clip(39, 5, false),               // JumpEnd
                clip(40, 6, true),                // Fall
            ],
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    fn knocked_jumper(app: &mut App) -> Entity {
        app.world_mut()
            .spawn((
                airborne_model(),
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                MovementState::default(),
            ))
            .id()
    }

    /// The landing freeze stills only the arc's own clip, never the locked `Knockdown`, which must
    /// finish to release the lock.
    #[test]
    fn a_jump_taken_while_locked_never_freezes_the_locked_clip() {
        let mut app = app();
        let unit = knocked_jumper(&mut app);
        app.update(); // settle: Stand
        oneshot(&mut app, unit, 121);
        let knockdown = AnimationNodeIndex::new(KNOCKDOWN_NODE as usize);
        assert_eq!(
            main_node(&app, unit),
            Some(knockdown),
            "the impact kit's Knockdown holds the base"
        );

        // A jump while knocked down: every clip of the bracket is refused.
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FALLING,
            vertical_speed: 7.96,
            fall: Some(FallStart::Jump(1)),
            ..Default::default()
        });
        advance(&mut app, 16);
        assert_eq!(
            main_node(&app, unit),
            Some(knockdown),
            "the arc's own JumpStart/hang are refused, exactly as the guard orders"
        );

        // Touchdown.
        app.world_mut()
            .entity_mut(unit)
            .insert(MovementState::default());
        advance(&mut app, 16);

        assert_eq!(
            app.world().entity(unit).get::<AnimDriver>().unwrap().frozen,
            None,
            "the landing's freeze is the AIRBORNE clip's alone — it must never still a clip the \
             arc did not arm"
        );
        assert_eq!(
            app.world()
                .entity(unit)
                .get::<AnimationPlayer>()
                .unwrap()
                .animation(knockdown)
                .map(bevy::animation::ActiveAnimation::speed),
            Some(1.0),
            "…so the Knockdown runs on, finishes, and releases the lock"
        );
    }

    /// `ToFly` (458) and `FlyToGround` (463) set `0x2000000` (`0x737ef0`) and lock base plays
    /// (`0x7385c0`), so a takeoff's `0 -> FORWARD` edge and a landing's `FORWARD -> 0` edge cannot
    /// cut the transition clip before it finishes.
    #[test]
    fn to_fly_and_fly_to_ground_hold_the_base_across_movement_flag_edges() {
        let mut app = app();
        let run_node = AnimationNodeIndex::new(3);
        let to_fly_node = AnimationNodeIndex::new(4);
        let fly_to_ground_node = AnimationNodeIndex::new(5);
        let unit = app
            .world_mut()
            .spawn((
                ModelAnimations {
                    graph: Handle::default(),
                    clips: vec![
                        clip(0, STAND_NODE, true), // Stand
                        clip(5, 3, true),          // Run
                        clip(458, 4, false),       // ToFly
                        clip(463, 5, false),       // FlyToGround
                    ],
                    hand_close: [None, None],
                    playable_animation_lookup: Vec::new(),
                    animation_lookup: Vec::new(),
                    global_bones: Vec::new(),
                    first_seq: None,
                    pose: Default::default(),
                },
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                MovementState::default(),
            ))
            .id();
        app.update(); // settle: Stand with gait_flags == 0

        // Takeoff: moving spline starts on the same frame `ToFly` is played.
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FORWARD,
            speed: 7.0,
            ..Default::default()
        });
        oneshot(&mut app, unit, 458);
        assert_eq!(main_node(&app, unit), Some(to_fly_node));

        // Next frame: the flag edge pushed mode to Gait, but the lock keeps `ToFly` running.
        app.update();
        assert_eq!(
            main_node(&app, unit),
            Some(to_fly_node),
            "ToFly must not be cut by the takeoff's 0 -> FORWARD flag edge"
        );

        // Once `ToFly` finishes, the lock releases for Settle (`0x73b98c`), here a Stand, and its end
        // for the default pick (`0x73ba51`); the moving gait takes over at the next move event.
        app.world_mut()
            .entity_mut(unit)
            .get_mut::<AnimationPlayer>()
            .unwrap()
            .stop(to_fly_node);
        app.update();
        let stand_node = AnimationNodeIndex::new(STAND_NODE as usize);
        assert_eq!(main_node(&app, unit), Some(stand_node));
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FORWARD | move_flags::LEFT,
            speed: 7.0,
            ..Default::default()
        });
        app.update();
        assert_eq!(main_node(&app, unit), Some(run_node));

        // Landing: `FlyToGround` starts while moving, then the spline ends (`FORWARD -> 0`).
        oneshot(&mut app, unit, 463);
        assert_eq!(main_node(&app, unit), Some(fly_to_ground_node));
        app.world_mut()
            .entity_mut(unit)
            .insert(MovementState::default());
        app.update();
        app.update();
        assert_eq!(
            main_node(&app, unit),
            Some(fly_to_ground_node),
            "FlyToGround must not be cut by the landing's FORWARD -> 0 flag edge"
        );

        // Once `FlyToGround` finishes, the lock releases and Stand takes over.
        app.world_mut()
            .entity_mut(unit)
            .get_mut::<AnimationPlayer>()
            .unwrap()
            .stop(fly_to_ground_node);
        app.update();
        assert_eq!(
            main_node(&app, unit),
            Some(AnimationNodeIndex::new(STAND_NODE as usize))
        );
    }

    /// The refusals of `0x7385c0`: death and birth anims pass `0xc0000` (`0x7386a1`-`0x7386c1`) and
    /// `0x2000` (`0x7386d3`-`0x7386f3`), nothing passes `0x2000000` (`0x7386c7`), and each lock goes
    /// with its anim's end (`0x73bbd0`).
    #[test]
    fn each_lock_refuses_a_plain_anim_and_only_the_tier_lock_a_death_or_a_birth() {
        let cat = death_catalog();
        for catalog in [None, Some(&cat.0)] {
            for (lock, bit, exempt) in [
                (121, 0x8_0000, true),
                (192, 0x4_0000, true),
                (200, 0x4_0000, true),
                (57, 0x2000, true), // a melee anim
                (32, 0x2000, true), // a cast anim
                (458, 0x200_0000, false),
                (460, 0x200_0000, false),
            ] {
                let mut arm = BaseArm::default();
                arm.set_display(Some(1), |_| true);
                assert!(!arm.refuses(0, catalog));
                arm.arm(Bone::Base, lock, catalog);
                assert_eq!(arm.bits() & !0x40, 0x2_0000 | bit, "{lock}");
                assert!(arm.refuses(0, catalog), "{lock} refuses Stand");
                assert!(arm.refuses(lock, catalog), "{lock} refuses itself");
                for id in [1, 6, 127, 201, 202] {
                    assert_eq!(arm.refuses(id, catalog), !exempt, "{lock} over {id}");
                }
                arm.end(Bone::Base);
                assert!(!arm.refuses(0, catalog), "{lock} ended");
            }
        }
    }

    /// `0x73813f`-`0x738169`: a melee or cast anim locks only under the model's `0x20000`, which a
    /// display change re-reads, the locks and the latch going with it (`0x73e6f8`, `0x73e702`).
    #[test]
    fn a_melee_or_a_cast_anim_locks_only_a_whole_body_model() {
        for id in [57, 32] {
            let mut arm = BaseArm::default();
            arm.arm(Bone::Base, id, None);
            assert!(!arm.locked(), "{id} on an ordinary model");
            arm.set_display(Some(1), |d| d == 1);
            arm.arm(Bone::Base, id, None);
            assert!(arm.locked(), "{id}");
            arm.set_latch(id);
            arm.set_display(Some(2), |d| d == 1);
            assert!(!arm.locked() && !arm.whole_body(), "{id}: another display");
            assert_eq!(arm.latch(), None);
            arm.arm(Bone::Base, id, None);
            assert!(!arm.locked(), "{id} on the new model");
        }
        let mut arm = BaseArm::default();
        arm.set_display(Some(1), |_| true);
        arm.arm(Bone::Base, 60, None);
        assert!(!arm.locked(), "an emote takes no lock");
    }

    /// `0x73bc81`-`0x73bcfa`: the latch goes at an anim's end once no bone holds its anim.
    #[test]
    fn the_latch_goes_at_an_end_that_leaves_no_bone_on_its_anim() {
        let mut arm = BaseArm::default();
        arm.arm(Bone::Base, 0, None);
        arm.arm(Bone::Key, 61, None);
        arm.set_latch(61);
        arm.arm(Bone::Base, 4, None);
        assert_eq!(arm.latch(), Some(61), "the torso still plays it");
        arm.end(Bone::Key);
        assert_eq!(arm.latch(), None);
        arm.set_latch(61);
        assert_eq!(arm.latch(), Some(61), "a refused play's latch waits");
        arm.end(Bone::Base);
        assert_eq!(arm.latch(), None, "for the next end");
    }

    fn kit(app: &mut App, unit: Entity, anim_id: u16, seq: u64, latches: bool) {
        use crate::creature_anim::AnimPlayFlags;
        app.world_mut().write_message(EmoteAnim {
            entity: unit,
            anim_id,
            seq,
            via_player: false,
            play: AnimPlayFlags(if latches { AnimPlayFlags::LATCHES } else { 0 }),
        });
    }

    fn drv(app: &App, unit: Entity) -> &AnimDriver {
        app.world().entity(unit).get::<AnimDriver>().unwrap()
    }

    /// `0x73b38e`-`0x73b397`: a kit latches ahead of a later play, whose arm ends the latch
    /// (`0x73bcfa`), whatever order the messages were written in, a wound's kit (`0x73b380`) too.
    #[test]
    fn two_kit_plays_in_a_frame_latch_in_arrival_order() {
        for (first, second, want) in [
            ((118, true), (121, false), None),
            ((9, true), (118, false), None),
            ((118, false), (121, true), Some(121)),
            ((118, false), (9, true), Some(9)),
            ((121, true), (118, true), Some(118)),
        ] {
            let mut app = app();
            let unit = victim(&mut app);
            app.update();
            kit(&mut app, unit, second.0, 2, second.1);
            kit(&mut app, unit, first.0, 1, first.1);
            app.update();
            assert_eq!(
                drv(&app, unit).special_idle(),
                want,
                "{first:?} then {second:?}"
            );
        }
    }

    const ROWS: [(u16, f32, bool); 8] = [
        (0, 4.0, true),
        (1, 1.0, false),
        (4, 1.0, true),
        (8, 0.5, false),
        (57, 1.0, false),
        (32, 1.0, false),
        (121, 2.0, false),
        (458, 1.0, false),
    ];

    /// Lash (spell 6607): the Knockdown runs its 2000 ms under the stun's recompute, a flinch and a
    /// move, and its end re-picks over what it refused (`0x73b510`).
    #[test]
    fn a_knockdown_runs_its_two_seconds_then_re_picks_what_it_refused() {
        let mut app = app();
        let (unit, nodes) = spawn_timed(&mut app, &ROWS);
        app.update();
        oneshot(&mut app, unit, 121);
        recompute(&mut app, unit, 14);
        app.world_mut().write_message(flinch(unit));
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FORWARD,
            speed: 2.5,
            ..Default::default()
        });
        for _ in 0..19 {
            advance(&mut app, 100);
            assert_eq!(main_node(&app, unit), Some(nodes[&121]));
        }
        advance(&mut app, 100);
        app.update();
        app.update();
        assert_eq!(main_node(&app, unit), Some(nodes[&4]), "the walk");
        assert!(!drv(&app, unit).arm.locked());
    }

    /// A jump refused under the lock picks the fall at the lock's end (`0x724266`), not the hang of
    /// a jump that never played.
    #[test]
    fn a_jump_refused_under_the_lock_falls_at_its_end() {
        let mut app = app();
        let unit = knocked_jumper(&mut app);
        app.update();
        oneshot(&mut app, unit, 121);
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FALLING | move_flags::FALLING_FAR,
            vertical_speed: 7.96,
            fall: Some(FallStart::Jump(1)),
            ..Default::default()
        });
        app.update();
        app.update();
        let knockdown = AnimationNodeIndex::new(KNOCKDOWN_NODE as usize);
        assert_eq!(main_node(&app, unit), Some(knockdown));
        app.world_mut()
            .entity_mut(unit)
            .get_mut::<AnimationPlayer>()
            .unwrap()
            .stop(knockdown);
        app.update();
        app.update();
        assert_eq!(main_node(&app, unit), Some(AnimationNodeIndex::new(6)));
    }

    /// A death cuts a Knockdown at once (`0x7386b4`) and clears its lock; under a tier transition it
    /// waits for the transition's end (`0x7386c7`).
    #[test]
    fn a_death_passes_a_knockdown_and_waits_out_a_takeoff() {
        for (lock, cuts) in [(121, true), (458, false)] {
            let mut app = app();
            let (unit, nodes) = spawn_timed(&mut app, &ROWS);
            app.update();
            oneshot(&mut app, unit, lock);
            kill(&mut app, unit);
            app.update();
            let want = if cuts { 1 } else { lock };
            assert_eq!(main_node(&app, unit), Some(nodes[&want]), "{lock}");
            assert_eq!(drv(&app, unit).arm.locked(), !cuts, "{lock}");
            advance(&mut app, 1100);
            app.update();
            assert_eq!(main_node(&app, unit), Some(nodes[&1]), "{lock}: dead");
            assert!(!drv(&app, unit).arm.locked());
        }
    }

    /// A whole-body model (`0x20000`): a cast on the move takes the base, not the torso
    /// (`0x738aa8`), and holds it against the gait to its end; an ordinary one splits.
    #[test]
    fn a_whole_body_model_casts_on_the_base_and_holds_it_to_the_end() {
        for whole in [true, false] {
            let mut app = app();
            let (unit, nodes) = spawn_timed(&mut app, &ROWS);
            let mut e = app.world_mut().entity_mut(unit);
            for c in &mut e.get_mut::<ModelAnimations>().unwrap().clips {
                c.upper_node = Some(AnimationNodeIndex::new(c.node.index() + 20));
            }
            let mut d = e.get_mut::<AnimDriver>().unwrap();
            d.arm.set_display(Some(1), |_| whole);
            e.insert(MovementState {
                flags: move_flags::FORWARD,
                speed: 2.5,
                ..Default::default()
            });
            app.update();
            oneshot(&mut app, unit, 32);
            let at = |app: &App| (main_node(app, unit), drv(app, unit).overlay.is_some());
            let want = if whole { 32 } else { 4 };
            assert_eq!(at(&app), (Some(nodes[&want]), !whole), "{whole}");
            app.world_mut().entity_mut(unit).insert(MovementState {
                flags: move_flags::FORWARD | move_flags::STRAFE_LEFT,
                speed: 2.5,
                ..Default::default()
            });
            advance(&mut app, 100);
            app.update();
            assert_eq!(at(&app), (Some(nodes[&want]), !whole), "{whole}: a move");
            advance(&mut app, 1000);
            app.update();
            app.update();
            assert_eq!(main_node(&app, unit), Some(nodes[&4]), "{whole}: the end");
            assert!(!drv(&app, unit).arm.locked());
        }
    }

    /// A cast begun on the move by a whole-body model pins its hold on the base until the next move
    /// event, which re-picks the gait; a cast anim's lock refuses that one, and its end re-picks
    /// (`0x73b510`).
    #[test]
    fn a_whole_body_models_moving_hold_lasts_to_the_next_event() {
        for (anim_id, locks) in [(51, false), (32, true)] {
            let mut app = app();
            let (unit, _) = spawn_timed(
                &mut app,
                &[(0, 4.0, true), (4, 1.0, true), (anim_id, 1.0, true)],
            );
            let walk = |flags| MovementState {
                flags,
                speed: 2.5,
                ..Default::default()
            };
            let mut e = app.world_mut().entity_mut(unit);
            let mut d = e.get_mut::<AnimDriver>().unwrap();
            d.arm.set_display(Some(1), |_| true);
            e.insert(walk(move_flags::FORWARD));
            app.update();
            assert_eq!(gait_of(&app, unit), Some(4));
            starts(
                &mut app,
                unit,
                CastHold {
                    ranged: false,
                    start_anim: None,
                    seq: 0,
                    play: Default::default(),
                    anim_id,
                    spell_id: 20793,
                },
            );
            app.update();
            app.update();
            assert_eq!(gait_of(&app, unit), Some(anim_id), "the cast's own play");
            app.world_mut()
                .entity_mut(unit)
                .insert(walk(move_flags::FORWARD | move_flags::STRAFE_LEFT));
            app.update();
            app.update();
            let want = if locks { anim_id } else { 4 };
            assert_eq!(gait_of(&app, unit), Some(want), "{anim_id}: a move");
            advance(&mut app, 1000);
            app.update();
            app.update();
            assert_eq!(gait_of(&app, unit), Some(4), "{anim_id}: the end");
        }
    }

    /// A display swap's rebuild drops the lock and the latch with the driver (`0x73e6f8`,
    /// `0x73e702`), and the stopped clock with the model (`0x735dd0`).
    #[test]
    fn a_rebuilt_model_keeps_neither_lock_latch_nor_stopped_clock() {
        use crate::aura_visual::AnimRateFreeze;
        let mut app = app();
        let unit = victim(&mut app);
        kit(&mut app, unit, 121, 1, true);
        app.update();
        assert!(drv(&app, unit).arm.locked());
        assert_eq!(drv(&app, unit).special_idle(), Some(121));
        app.world_mut()
            .entity_mut(unit)
            .insert(AnimRateFreeze::default());
        crate::entities::rebuild_visual(&mut app.world_mut().commands(), unit);
        app.world_mut().flush();
        assert!(app.world().entity(unit).get::<AnimDriver>().is_none());
        assert!(app.world().entity(unit).get::<AnimRateFreeze>().is_none());
    }
}

/// The play call's one-shot routing seams run ahead of the clip: the mounted three-way split, and a
/// key-bone play on a model with no split bone.
mod routing {
    use super::*;

    const FIELD_MOUNTDISPLAYID: u16 = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
    const MOUNT: u16 = 91;
    const PRAY: u16 = 75; // EmoteKneel, in neither set
    const CHEER: u16 = 68; // the upper set
    const SHUFFLE: u16 = 12; // the full set, not the upper
    const EAT: u16 = 61;

    fn masked(anim_id: u16, node: u32, upper: u32) -> AnimClip {
        let mut c = clip(anim_id, node, false);
        c.upper_node = Some(AnimationNodeIndex::new(upper as usize));
        c
    }

    fn model(clips: Vec<AnimClip>) -> ModelAnimations {
        ModelAnimations {
            graph: Handle::default(),
            clips,
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    fn rider_model() -> ModelAnimations {
        model(vec![
            clip(0, 1, true),
            clip(MOUNT, 2, true),
            masked(PRAY, 3, 13),
            masked(CHEER, 4, 14),
            masked(SHUFFLE, 5, 15),
        ])
    }

    fn spawn(app: &mut App, model: ModelAnimations, mount_display: u32) -> Entity {
        app.world_mut()
            .spawn((
                model,
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                crate::net::ObjectStore(ObjectFields::from_pairs(&[(
                    FIELD_MOUNTDISPLAYID,
                    mount_display,
                )])),
                MovementState::default(),
            ))
            .id()
    }

    fn emote(app: &mut App, entity: Entity, anim_id: u16) {
        app.world_mut().write_message(EmoteAnim {
            entity,
            anim_id,
            seq: 1,
            via_player: false,
            play: Default::default(),
        });
        app.update();
    }

    fn drv(app: &App, e: Entity) -> &AnimDriver {
        app.world().entity(e).get::<AnimDriver>().unwrap()
    }

    #[test]
    fn a_mounted_pray_arms_nothing_and_keeps_the_mounted_base() {
        let mut app = app();
        let rider = spawn(&mut app, rider_model(), 2404);
        app.update();
        assert_eq!(drv(&app, rider).active_anim(), Some(MOUNT));
        emote(&mut app, rider, PRAY);
        assert!(drv(&app, rider).overlay.is_none(), "no key-bone play");
        assert_eq!(drv(&app, rider).active_anim(), Some(MOUNT), "no base play");
    }

    #[test]
    fn a_mounted_class_a_id_plays_on_the_riders_upper_body() {
        let mut app = app();
        let rider = spawn(&mut app, rider_model(), 2404);
        app.update();
        emote(&mut app, rider, CHEER);
        assert!(drv(&app, rider).overlay.is_some_and(|o| o.id == CHEER));
        assert_eq!(drv(&app, rider).active_anim(), Some(MOUNT));
    }

    #[test]
    fn a_mounted_mount_set_id_goes_to_the_mount_child() {
        let mut app = app();
        let rider = spawn(&mut app, rider_model(), 2404);
        let child = app
            .world_mut()
            .spawn((
                model(vec![clip(0, 1, true), masked(SHUFFLE, 2, 12)]),
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                crate::entities::mount::MountBody { host: rider },
            ))
            .id();
        app.world_mut()
            .entity_mut(rider)
            .insert(crate::entities::mount::MountChild(child));
        app.update();
        emote(&mut app, rider, SHUFFLE);
        assert_eq!(
            drv(&app, child).active_anim(),
            Some(SHUFFLE),
            "the mount's bone 0, full-body"
        );
        assert!(drv(&app, child).overlay.is_none());
        assert!(
            drv(&app, rider).overlay.is_none(),
            "not the upper set: the rider idles"
        );
        assert_eq!(drv(&app, rider).active_anim(), Some(MOUNT));
    }

    #[test]
    fn standing_eat_takes_the_key_bone() {
        let mut app = app();
        let unit = spawn(
            &mut app,
            model(vec![clip(0, 1, true), masked(EAT, 2, 12)]),
            0,
        );
        app.update();
        emote(&mut app, unit, EAT);
        assert!(drv(&app, unit).overlay.is_some_and(|o| o.id == EAT));
        assert_eq!(
            drv(&app, unit).active_anim(),
            Some(0),
            "the legs keep Stand"
        );
    }

    #[test]
    fn a_key_bone_play_without_a_split_bone_arms_nothing() {
        let mut app = app();
        let unit = spawn(
            &mut app,
            model(vec![clip(0, 1, true), clip(EAT, 2, false)]),
            0,
        );
        app.update();
        emote(&mut app, unit, EAT);
        assert!(drv(&app, unit).overlay.is_none());
        assert_eq!(
            drv(&app, unit).active_anim(),
            Some(0),
            "no full-body fallback"
        );
    }

    /// The armed id is the requested one (the reference's getter returns `+0xf8`, op4's raw
    /// argument), not the clip a fallback plays: Stand runs on bone 0 while 68 is the requested id.
    #[test]
    fn the_armed_id_is_the_requested_one_not_the_fallback_clip() {
        let mut app = app();
        let unit = spawn(&mut app, model(vec![clip(0, 1, true)]), 0);
        app.update();
        let armed = |app: &App| {
            let e = app.world().entity(unit);
            super::super::armed_id(
                e.get::<AnimDriver>().unwrap(),
                e.get::<AnimationPlayer>().unwrap(),
                e.get::<AnimationTransitions>().unwrap(),
                e.get::<ModelAnimations>().unwrap(),
            )
        };
        assert_eq!(armed(&app), Some(0), "Stand requested, Stand playing");
        app.world_mut()
            .entity_mut(unit)
            .get_mut::<AnimDriver>()
            .unwrap()
            .arm
            .arm(super::super::play::Bone::Base, CHEER, None);
        assert_eq!(armed(&app), Some(CHEER), "the requested id, not clip 0");
    }

    /// A mounted rider's full-set emote is tested once, on the rider: an id the rider has armed
    /// is not forwarded to the mount child.
    #[test]
    fn a_rider_armed_id_stops_the_forward_to_the_mount() {
        use super::super::super::select::Mode;
        let mut app = app();
        let rider = spawn(&mut app, model(vec![clip(0, 1, true)]), 1);
        let child = app
            .world_mut()
            .spawn((
                model(vec![clip(0, 1, true), clip(SHUFFLE, 2, false)]),
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
            ))
            .id();
        app.world_mut()
            .entity_mut(rider)
            .insert(crate::entities::mount::MountChild(child));
        app.update();
        let child_mode = |app: &App| app.world().entity(child).get::<AnimDriver>().unwrap().mode;
        let send = |app: &mut App, via_player: bool| {
            app.world_mut().write_message(EmoteAnim {
                entity: rider,
                anim_id: SHUFFLE,
                seq: 1,
                via_player,
                play: Default::default(),
            });
            app.update();
        };
        // A control: a kit anim (no armed test) is forwarded.
        send(&mut app, false);
        assert!(
            matches!(child_mode(&app), Mode::Swing { id: SHUFFLE, .. }),
            "the full-set emote reaches the mount"
        );
        app.world_mut()
            .entity_mut(child)
            .get_mut::<AnimDriver>()
            .unwrap()
            .mode = Mode::Gait;
        // The rider has it armed: the player's test refuses before the forward.
        app.world_mut()
            .entity_mut(rider)
            .get_mut::<AnimDriver>()
            .unwrap()
            .arm
            .arm(super::super::play::Bone::Base, SHUFFLE, None);
        send(&mut app, true);
        assert_eq!(child_mode(&app), Mode::Gait, "not forwarded to the mount");
    }

    /// `DoEmote`'s local play arms the clip at once; the `SMSG_EMOTE` echo that follows through the
    /// emote player finds the id armed and leaves it running.
    #[test]
    fn the_echo_of_a_local_emote_does_not_restart_it() {
        let mut app = app();
        let unit = spawn(
            &mut app,
            model(vec![clip(0, 1, true), masked(CHEER, 2, 12)]),
            0,
        );
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FORWARD,
            ..Default::default()
        });
        app.update();
        let send = |app: &mut App, via_player: bool| {
            app.world_mut().write_message(EmoteAnim {
                entity: unit,
                anim_id: CHEER,
                seq: 1,
                via_player,
                play: Default::default(),
            });
            app.update();
        };
        let node = AnimationNodeIndex::new(12);
        let speed = |app: &App| {
            app.world()
                .entity(unit)
                .get::<AnimationPlayer>()
                .unwrap()
                .animation(node)
                .map(bevy::animation::ActiveAnimation::speed)
        };
        send(&mut app, false);
        assert_eq!(speed(&app), Some(1.0), "the local play armed the key bone");
        // A fresh arm resets the rate to 1.0, so a marker rate shows a restart.
        app.world_mut()
            .entity_mut(unit)
            .get_mut::<AnimationPlayer>()
            .unwrap()
            .animation_mut(node)
            .unwrap()
            .set_speed(0.25);
        send(&mut app, true);
        assert_eq!(speed(&app), Some(0.25), "the echo did not re-arm the clip");
    }
}

/// The `UNIT_NPC_EMOTESTATE` resolver: the current interact NPC passes over a state whose
/// `Emotes.dbc` flags carry `0x2000`, and the interact-NPC setter re-picks its base on open and on
/// clear.
mod emote_state {
    use super::*;
    use crate::creature_anim::Mode;
    use crate::net::ObjectStore;
    use crate::sound::EmoteSounds;
    use benilla_formats::EmoteSoundCatalog;

    /// Emote states: 28 plays AnimID 234 and yields to interaction (`0x2000`); 29 plays 235 and
    /// does not.
    const YIELDING: u32 = 28;
    const STUBBORN: u32 = 29;
    /// `/stand`'s state 26 (vmangos `ChatHandler.cpp` `HandleTextEmoteOpcode`): AnimID 0.
    const STAND_STATE: u32 = 26;
    const FIELD_NPC_EMOTESTATE: u16 = benilla_protocol::field::FIELD_UNIT_NPC_EMOTESTATE;

    /// Real graph nodes, so loop windows complete: every clip lasts 0.1 s, and the loops are one
    /// pass per window.
    fn model(
        app: &mut App,
    ) -> (
        ModelAnimations,
        bevy::animation::graph::AnimationGraphHandle,
    ) {
        use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
        use bevy::animation::AnimationClip;
        let ids: [(u16, bool); 6] = [
            (0, true),    // Stand
            (234, true),  // the yielding state's loop
            (235, true),  // the other state's loop
            (118, false), // SpecialUnarmed, a one-shot
            (41, true),   // SwimIdle
            (42, true),   // Swim
        ];
        let handles: Vec<_> = ids
            .iter()
            .map(|_| {
                let mut c = AnimationClip::default();
                c.set_duration(0.1);
                app.world_mut()
                    .resource_mut::<Assets<AnimationClip>>()
                    .add(c)
            })
            .collect();
        let (graph, nodes) = AnimationGraph::from_clips(handles);
        let graph = app
            .world_mut()
            .resource_mut::<Assets<AnimationGraph>>()
            .add(graph);
        let clips = ids
            .iter()
            .zip(nodes)
            .map(|(&(id, looping), node)| {
                let mut c = clip(id, 0, looping);
                c.node = node;
                c.duration = 0.1;
                c.blend_time = 0.0;
                c.frequency = 0x4000;
                c.replay = (1, 1);
                c
            })
            .collect();
        (
            ModelAnimations {
                graph: graph.clone(),
                clips,
                hand_close: [None, None],
                playable_animation_lookup: Vec::new(),
                animation_lookup: Vec::new(),
                global_bones: Vec::new(),
                first_seq: None,
                pose: Default::default(),
            },
            AnimationGraphHandle(graph),
        )
    }

    fn app_with_rows() -> App {
        let mut app = app();
        app.init_resource::<crate::ui_session::InteractTarget>()
            .init_resource::<crate::ui_session::InteractRange>()
            .init_resource::<crate::net::GuidIndex>();
        app.insert_resource(EmoteSounds(
            EmoteSoundCatalog::default()
                .with_row(YIELDING, 234, 0x2000)
                .with_row(STUBBORN, 235, 0)
                .with_row(STAND_STATE, 0, 0),
        ));
        app
    }

    fn unit(app: &mut App, state: u32) -> Entity {
        let (model, graph) = model(app);
        app.world_mut()
            .spawn((
                model,
                graph,
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                ObjectStore(ObjectFields::from_pairs(&[(FIELD_NPC_EMOTESTATE, state)])),
            ))
            .id()
    }

    fn gait(app: &App, unit: Entity) -> Option<u16> {
        app.world().entity(unit).get::<AnimDriver>().unwrap().gait
    }

    /// A creature's guid, which the interact-NPC setter re-picks for; a player's does not.
    const CREATURE: u64 = 0xF130_0000_0000_0042;
    const PLAYER: u64 = 0x42;

    /// The interact target's set on `npc` under `guid`, or its clear: the re-pick is the setter's and the clear's own call (`0x51fdaf`, `0x518db0`).
    fn interact_guid(app: &mut App, npc: Option<Entity>, guid: u64) {
        let world = app.world_mut();
        match npc {
            Some(npc) => {
                world
                    .resource_mut::<crate::net::GuidIndex>()
                    .0
                    .insert(guid, npc);
                crate::ui_session::set_interact_target(world, guid);
            }
            None => crate::ui_session::clear_held_interact_target(world),
        }
        app.update();
    }

    fn interact(app: &mut App, npc: Option<Entity>) {
        interact_guid(app, npc, CREATURE);
    }

    fn mode(app: &App, unit: Entity) -> Mode {
        app.world().entity(unit).get::<AnimDriver>().unwrap().mode
    }

    #[test]
    fn a_yielding_state_stops_while_its_unit_is_the_interact_npc() {
        let mut app = app_with_rows();
        let npc = unit(&mut app, YIELDING);
        app.update();
        assert_eq!(gait(&app, npc), Some(234), "the work loop plays");

        interact(&mut app, Some(npc));
        assert_eq!(gait(&app, npc), Some(0), "the window is open: Stand");

        // The clear's re-pick runs with the NPC still named, so Stand holds until the next re-pick:
        // the end of its window.
        interact(&mut app, None);
        for _ in 0..3 {
            advance(&mut app, 10);
            assert_eq!(
                gait(&app, npc),
                Some(0),
                "cleared: Stand until its window ends"
            );
        }
        for _ in 0..20 {
            advance(&mut app, 25);
        }
        assert_eq!(gait(&app, npc), Some(234), "then the loop resumes");
    }

    /// A live one-shot is cut to Stand by the clear, not to the loop.
    #[test]
    fn the_clear_cuts_a_one_shot_to_stand() {
        let mut app = app_with_rows();
        let npc = unit(&mut app, YIELDING);
        interact(&mut app, Some(npc));
        app.world_mut().write_message(EmoteAnim {
            entity: npc,
            anim_id: 118,
            seq: 1,
            via_player: false,
            play: Default::default(),
        });
        app.update();
        assert!(matches!(mode(&app, npc), Mode::Swing { id: 118, .. }));
        interact(&mut app, None);
        assert_eq!(mode(&app, npc), Mode::Gait);
        assert_eq!(gait(&app, npc), Some(0));
    }

    /// The reference's open and clear skip the re-pick for a player (a trade partner).
    #[test]
    fn a_player_target_is_not_re_picked() {
        let mut app = app_with_rows();
        let partner = unit(&mut app, YIELDING);
        app.update();
        app.world_mut().write_message(EmoteAnim {
            entity: partner,
            anim_id: 118,
            seq: 1,
            via_player: false,
            play: Default::default(),
        });
        app.update();
        interact_guid(&mut app, Some(partner), PLAYER);
        assert!(
            matches!(mode(&app, partner), Mode::Swing { id: 118, .. }),
            "open"
        );
        interact_guid(&mut app, None, PLAYER);
        assert!(
            matches!(mode(&app, partner), Mode::Swing { id: 118, .. }),
            "clear"
        );
    }

    /// The re-pick over a one-shot of a unit sitting on the ground picks the sit loop, the torso's
    /// anim being no way down (`0x71e22a`-`0x71e23f`), and cuts it (`0x738c92`).
    #[test]
    fn a_re_pick_over_a_sitters_one_shot_goes_to_the_sit_loop() {
        use crate::creature_anim::select::Special;
        let mut app = app_with_rows();
        let npc = unit(&mut app, YIELDING);
        app.world_mut().entity_mut(npc).insert(MovementState {
            stand_state: 1,
            ..Default::default()
        });
        app.update();
        app.update();
        let swing = Mode::Swing {
            id: 118,
            under: Some(Special::Pose(1)),
        };
        app.world_mut()
            .entity_mut(npc)
            .get_mut::<AnimDriver>()
            .unwrap()
            .mode = swing;
        interact(&mut app, Some(npc));
        assert_eq!(mode(&app, npc), Mode::Looping(Special::Pose(1)));
    }

    #[test]
    fn a_state_without_the_bit_keeps_playing_while_interacted() {
        let mut app = app_with_rows();
        let npc = unit(&mut app, STUBBORN);
        interact(&mut app, Some(npc));
        assert_eq!(gait(&app, npc), Some(235));
    }

    #[test]
    fn only_the_interact_npc_stops() {
        let mut app = app_with_rows();
        let npc = unit(&mut app, YIELDING);
        let other = unit(&mut app, YIELDING);
        interact(&mut app, Some(npc));
        assert_eq!(gait(&app, npc), Some(0));
        assert_eq!(gait(&app, other), Some(234), "a neighbour keeps working");
    }

    /// The re-pick overwrites bone 0 like any base arm, so it cuts a live one-shot.
    #[test]
    fn opening_the_window_re_picks_over_a_live_one_shot() {
        let mut app = app_with_rows();
        let npc = unit(&mut app, YIELDING);
        app.update();
        app.world_mut().write_message(EmoteAnim {
            entity: npc,
            anim_id: 118,
            seq: 1,
            via_player: false,
            play: Default::default(),
        });
        app.update();
        assert!(matches!(
            app.world().entity(npc).get::<AnimDriver>().unwrap().mode,
            Mode::Swing { id: 118, .. }
        ));

        interact(&mut app, Some(npc));
        assert_eq!(gait(&app, npc), Some(0), "the one-shot is cut for Stand");
    }

    /// State 26 holds Stand over the swim idle until the unit moves.
    #[test]
    fn a_set_state_holds_stand_over_the_swim_idle_until_the_unit_moves() {
        let mut app = app_with_rows();
        let swimmer = unit(&mut app, STAND_STATE);
        let bare = unit(&mut app, 0);
        for u in [swimmer, bare] {
            app.world_mut().entity_mut(u).insert(MovementState {
                flags: move_flags::SWIMMING,
                ..Default::default()
            });
        }
        app.update();
        assert_eq!(gait(&app, swimmer), Some(0), "state 26 stands in the water");
        assert_eq!(gait(&app, bare), Some(41), "no state: the swim idle");

        app.world_mut().entity_mut(swimmer).insert(MovementState {
            speed: 4.7,
            flags: move_flags::SWIMMING | move_flags::FORWARD,
            ..Default::default()
        });
        app.update();
        assert_eq!(gait(&app, swimmer), Some(42), "moving, it swims");
    }
}

/// The emote player's armed-id test: an id already running on bone 0 is not played again, whether
/// it is the gait clip or an earlier one-shot; a different id is. A kit's Stand over the idle Stand
/// arms nothing either (`0x738000`).
#[test]
fn the_emote_player_skips_an_id_already_armed_but_plays_a_different_one() {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    let mut app = app();
    let mut asset = |secs: f32| {
        let mut c = AnimationClip::default();
        c.set_duration(secs);
        app.world_mut()
            .resource_mut::<Assets<AnimationClip>>()
            .add(c)
    };
    let (stand, dance, wave) = (asset(10.0), asset(10.0), asset(10.0));
    let (graph, nodes) = AnimationGraph::from_clips([stand, dance, wave]);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut clips = vec![clip(0, 0, true), clip(69, 0, true), clip(67, 0, false)];
    for (c, n) in clips.iter_mut().zip(nodes.iter().copied()) {
        c.node = n;
        c.duration = 10.0;
    }
    let unit = app
        .world_mut()
        .spawn((
            ModelAnimations {
                graph: graph_handle.clone(),
                clips,
                hand_close: [None, None],
                playable_animation_lookup: Vec::new(),
                animation_lookup: Vec::new(),
                global_bones: Vec::new(),
                first_seq: None,
                pose: Default::default(),
            },
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
        ))
        .id();
    app.update(); // settle: Stand holds bone 0
    let play = |app: &mut App, anim_id: u16, via_player: bool| {
        app.world_mut().write_message(EmoteAnim {
            entity: unit,
            anim_id,
            seq: 1,
            via_player,
            play: Default::default(),
        });
        advance(app, 500);
    };
    let swing = |app: &App| match app.world().entity(unit).get::<AnimDriver>().unwrap().mode {
        super::super::select::Mode::Swing { id, .. } => Some(id),
        _ => None,
    };
    let time = |app: &App, node| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(node)
            .map(|a| a.seek_time())
    };

    // The gait's own id over itself: nothing arms.
    play(&mut app, 0, true);
    assert_eq!(swing(&app), None, "Stand over Stand is skipped");
    play(&mut app, 0, false);
    assert_eq!(swing(&app), None, "nor does a kit's Stand arm");
    // A different id arms and runs.
    play(&mut app, 69, true);
    assert_eq!(swing(&app), Some(69), "a different id plays");
    let t = time(&app, nodes[1]).expect("armed");
    assert!(t > 0.4, "the dance has run since its arm: {t}");
    // The same id over itself does not restart: its clip time keeps advancing.
    play(&mut app, 69, true);
    let t2 = time(&app, nodes[1]).expect("armed");
    assert!(t2 > t, "the dance kept advancing, {t} then {t2}");
    // A different id replaces it.
    play(&mut app, 67, true);
    assert_eq!(swing(&app), Some(67));
}

/// A cast's end re-picks the base (`0x7fec7a`), so the next cast's anim, still playing from the
/// last cast, arms again from time 0; with no re-pick between, the same id keeps its play
/// (`0x738000`). The re-pick and the cast kit's anim share the go's stamp.
#[test]
fn a_cast_end_rearm_restarts_the_running_cast_anim() {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    /// SpellCastOmni, a one-shot cast kit anim.
    const CAST: u16 = 125;

    for rearm in [true, false] {
        let mut app = app();
        let mut asset = |secs: f32| {
            let mut c = AnimationClip::default();
            c.set_duration(secs);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        };
        let (stand, cast) = (asset(10.0), asset(1.0));
        let (graph, nodes) = AnimationGraph::from_clips([stand, cast]);
        let graph_handle = app
            .world_mut()
            .resource_mut::<Assets<AnimationGraph>>()
            .add(graph);
        let mut clips = vec![clip(0, 0, true), clip(CAST, 0, false)];
        for (c, n) in clips.iter_mut().zip(nodes.iter().copied()) {
            c.node = n;
        }
        clips[0].duration = 10.0;
        let unit = app
            .world_mut()
            .spawn((
                ModelAnimations {
                    graph: graph_handle.clone(),
                    clips,
                    hand_close: [None, None],
                    playable_animation_lookup: Vec::new(),
                    animation_lookup: Vec::new(),
                    global_bones: Vec::new(),
                    first_seq: None,
                    pose: Default::default(),
                },
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimationGraphHandle(graph_handle),
                AnimDriver::default(),
            ))
            .id();
        app.update(); // settle: Stand holds bone 0
        let go = |app: &mut App, seq: u64| {
            if rearm {
                super::super::RepickBy::ALWAYS.stamp_at(app.world_mut(), unit, seq);
            }
            app.world_mut().write_message(EmoteAnim {
                entity: unit,
                anim_id: CAST,
                seq,
                via_player: false,
                play: Default::default(),
            });
        };
        let time = |app: &App| {
            app.world()
                .entity(unit)
                .get::<AnimationPlayer>()
                .unwrap()
                .animation(nodes[1])
                .map(|a| a.seek_time())
                .expect("the cast anim is armed")
        };
        let swing = |app: &App| match app.world().entity(unit).get::<AnimDriver>().unwrap().mode {
            super::super::select::Mode::Swing { id, .. } => Some(id),
            _ => None,
        };

        go(&mut app, 1);
        advance(&mut app, 300);
        assert_eq!(swing(&app), Some(CAST), "the first cast plays its anim");
        let t = time(&app);
        assert!(t > 0.25, "the cast anim has run since its arm: {t}");
        // The second cast inside the anim's length.
        go(&mut app, 2);
        app.update();
        let t2 = time(&app);
        assert_eq!(
            swing(&app),
            Some(CAST),
            "the second cast leaves its anim on bone 0"
        );
        if rearm {
            assert!(
                t2 < 0.05,
                "the re-pick lets the second cast arm from time 0: {t2}"
            );
        } else {
            assert!(
                t2 > t,
                "with no re-pick the same id keeps its play, {t} then {t2}"
            );
        }
    }
}

/// Each unit rolls from its own stream: its variation picks are the same whichever unit
/// the parallel pass reaches first, and whether or not another unit draws beside it.
#[test]
fn a_units_variation_rolls_are_independent_of_the_unit_order() {
    #[derive(Component)]
    struct Reordered;
    /// The unit order a system walks, recorded beside the driver.
    #[derive(Resource, Default)]
    struct Walk(Vec<Entity>);
    #[derive(Clone, Copy, PartialEq)]
    enum World {
        Both,
        Swapped,
        Alone,
    }
    // EmoteTalk 60 and EmoteBow 66, two even-weighted variations each.
    let model = || {
        let mut clips = vec![clip(0, 1, true)];
        for (id, node) in [(60, 2), (60, 3), (66, 4), (66, 5)] {
            let mut c = clip(id, node, false);
            c.frequency = 16_384;
            clips.push(c);
        }
        ModelAnimations {
            graph: Handle::default(),
            clips,
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    };
    let run = |world: World| {
        let mut app = app();
        app.init_resource::<Walk>().add_systems(
            Update,
            (|q: Query<Entity, With<AnimDriver>>, mut walk: ResMut<Walk>| {
                walk.0 = q.iter().collect();
            })
            .before(drive_animations),
        );
        let unit = |app: &mut App| {
            app.world_mut()
                .spawn((
                    model(),
                    AnimationPlayer::default(),
                    AnimationTransitions::new(),
                    AnimDriver::default(),
                ))
                .id()
        };
        let x = unit(&mut app);
        let y = if world == World::Alone {
            app.world_mut().spawn_empty().id() // holds the second unit's entity slot
        } else {
            unit(&mut app)
        };
        if world == World::Swapped {
            // Moved into a new table second unit first, which takes its first row.
            app.world_mut().entity_mut(y).insert(Reordered);
            app.world_mut().entity_mut(x).insert(Reordered);
        }
        app.update(); // settle on Stand
        let walk = app.world().resource::<Walk>().0.clone();
        let expect = match world {
            World::Swapped => vec![y, x],
            World::Both => vec![x, y],
            World::Alone => vec![x],
        };
        assert_eq!(walk, expect, "the unit order a system walks");
        let main = |app: &App, e: Entity| {
            app.world()
                .entity(e)
                .get::<AnimationTransitions>()
                .and_then(|t| t.get_main_animation())
        };
        let (mut xs, mut ys) = (Vec::new(), Vec::new());
        for frame in 0..24u64 {
            let anim_id = if frame % 2 == 0 { 60 } else { 66 };
            for (i, e) in [x, y].into_iter().enumerate() {
                app.world_mut().write_message(EmoteAnim {
                    entity: e,
                    anim_id,
                    seq: frame * 2 + i as u64,
                    via_player: false,
                    play: Default::default(),
                });
            }
            app.update();
            xs.push(main(&app, x));
            ys.push(main(&app, y));
        }
        (xs, ys)
    };
    let (x_both, y_both) = run(World::Both);
    let (x_swapped, y_swapped) = run(World::Swapped);
    let (x_alone, _) = run(World::Alone);
    assert!(
        [2, 3]
            .iter()
            .all(|&n| x_both.contains(&Some(AnimationNodeIndex::new(n)))),
        "both EmoteTalk variations were rolled: {x_both:?}"
    );
    assert_eq!(x_both, x_swapped, "the first unit's rolls ignore the order");
    assert_eq!(
        y_both, y_swapped,
        "the second unit's rolls ignore the order"
    );
    assert_eq!(
        x_both, x_alone,
        "the first unit's rolls ignore the other's draws"
    );
}

/// An eater: Stand, the EmoteEat loop (61) and a one-shot EmoteTalk (60), both with a torso
/// variant, as a standing unit plays them masked.
fn eater(app: &mut App) -> Entity {
    let mut eat = clip(61, 2, true);
    eat.upper_node = Some(AnimationNodeIndex::new(12));
    let mut talk = clip(60, 3, false);
    talk.upper_node = Some(AnimationNodeIndex::new(13));
    let model = ModelAnimations {
        graph: Handle::default(),
        clips: vec![clip(0, 1, true), eat, talk],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    app.world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
        ))
        .id()
}

/// The anim play `route_cast_visuals` makes of a server-pushed kit.
fn push_kit(app: &mut App, unit: Entity, stage: u8) {
    let latches = (stage == 0) as u8 * super::super::AnimPlayFlags::LATCHES;
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 61,
        seq: 1,
        via_player: false,
        play: super::super::AnimPlayFlags(latches),
    });
}

/// `0x73b38e`: a stage-0 kit holds its anim as the special idle while either bone plays it, and
/// it goes once neither does (`0x73bc81`): a full-body EmoteTalk leaves the torso eating, the eat
/// loop's own end (`0x73be95`) ends it.
#[test]
fn a_stage_0_kit_latches_its_anim_until_the_body_plays_another() {
    let mut app = app();
    let unit = eater(&mut app);
    app.update();
    assert_eq!(drv_of(&app, unit).special_idle(), None);
    push_kit(&mut app, unit, 0);
    app.update();
    assert_eq!(drv_of(&app, unit).special_idle(), Some(61));
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(
        drv_of(&app, unit).special_idle(),
        Some(61),
        "the loop still plays"
    );
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 60,
        seq: 2,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    assert_eq!(
        drv_of(&app, unit).special_idle(),
        Some(61),
        "the torso still eats"
    );
    let eats = drv_of(&app, unit).overlay.unwrap().node;
    let mut e = app.world_mut().entity_mut(unit);
    e.get_mut::<AnimationPlayer>().unwrap().stop(eats);
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(drv_of(&app, unit).special_idle(), None, "neither bone eats");
}

/// Stage 1, a trainer's learn salute, never latches.
#[test]
fn a_stage_1_kit_never_latches() {
    let mut app = app();
    let unit = eater(&mut app);
    app.update();
    push_kit(&mut app, unit, 1);
    app.update();
    assert_eq!(drv_of(&app, unit).special_idle(), None);
}

/// `0x7224dc`: while the latch holds, the base recompute is offered no cast or channel kit anim:
/// under a stage-0 eat the stationary caster's base falls to Stand, under stage 1 it keeps the
/// cast's hold (51).
#[test]
fn a_cast_during_the_latch_does_not_pick_its_kit_anim() {
    let pick = |stage: u8| {
        let mut app = app();
        let unit = eater(&mut app);
        starts(
            &mut app,
            unit,
            CastHold {
                ranged: false,
                start_anim: None,
                seq: 0,
                play: Default::default(),
                anim_id: 51,
                spell_id: 20793,
            },
        );
        app.update();
        assert_eq!(
            drv_of(&app, unit).gait,
            Some(51),
            "the cast pin holds the base"
        );
        push_kit(&mut app, unit, stage);
        app.update(); // EmoteEat takes the key bone
        app.update();
        drv_of(&app, unit).gait
    };
    assert_eq!(pick(0), Some(0));
    assert_eq!(pick(1), Some(51));
}

/// A synthetic creature model: Stand, the sit pose's three clips, and Birth when asked.
fn spawner_model(birth: bool) -> ModelAnimations {
    let mut clips = vec![
        clip(0, 1, true),   // Stand
        clip(96, 2, false), // SitGroundDown
        clip(97, 3, true),  // SitGround
        clip(98, 4, false), // SitGroundUp
    ];
    // The authored-id table `owns` reads (`0x825e00`).
    let mut animation_lookup = vec![0xffff; 128];
    for (slot, id) in [0usize, 96, 97, 98].into_iter().enumerate() {
        animation_lookup[id] = slot as u16;
    }
    if birth {
        clips.push(clip(127, 5, false));
        animation_lookup[127] = 4;
    }
    ModelAnimations {
        graph: Handle::default(),
        clips,
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup,
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    }
}

fn spawner(app: &mut App, birth: bool, stand_state: u32, fresh: bool) -> Entity {
    let mut e = app.world_mut().spawn((
        spawner_model(birth),
        AnimationPlayer::default(),
        AnimationTransitions::new(),
        AnimDriver::default(),
        crate::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_BYTES_1, stand_state),
        ])),
    ));
    if fresh {
        e.insert(crate::net::FreshSpawn);
    }
    e.id()
}

/// A CREATE_OBJECT2 creature whose model owns Birth plays it first (`0x716fe5`); the seed lasts
/// one pass, and a plain create stands.
#[test]
fn a_create2_creature_streams_in_on_its_birth() {
    use super::super::select::Mode;
    let mut app = app();
    let born = spawner(&mut app, true, 0, true);
    let plain = spawner(&mut app, true, 0, false);
    app.update();
    let mode = |app: &App, e: Entity| app.world().entity(e).get::<AnimDriver>().unwrap().mode;
    assert_eq!(
        mode(&app, born),
        Mode::Gait,
        "Birth is the pick, held on its bit"
    );
    assert_eq!(gait_of(&app, born), Some(127));
    assert!(app
        .world()
        .entity(born)
        .get::<crate::net::FreshSpawn>()
        .is_none());
    assert_eq!(mode(&app, plain), Mode::Gait, "a CREATE_OBJECT stands");
}

/// Without Birth, a CREATE_OBJECT2 sitter starts on its sit loop (`0x71e22a`, the seed past the
/// last stand state); a CREATE_OBJECT one sits down first, its seed being Stand.
#[test]
fn a_create2_sitter_starts_on_its_loop_where_a_create_sits_down() {
    use super::super::select::{Mode, Special};
    let mut app = app();
    let seeded = spawner(&mut app, false, 1, true);
    let plain = spawner(&mut app, false, 1, false);
    app.update();
    let mode = |app: &App, e: Entity| app.world().entity(e).get::<AnimDriver>().unwrap().mode;
    assert_eq!(mode(&app, seeded), Mode::Looping(Special::Pose(1)));
    assert_eq!(mode(&app, plain), Mode::Entering(Special::Pose(1)));
}

/// A stationary caster on real clip assets holding precast 51 (`HOLD_SPAN` long) in two
/// variations, a zero-frequency head and a max-frequency other, under a hold with play flags
/// `play`. Nodes: Stand, the hold's head, the hold's other.
fn spawn_kit_holder(
    app: &mut App,
    play: super::super::AnimPlayFlags,
) -> (Entity, Vec<AnimationNodeIndex>) {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    const HOLD_SPAN: f32 = 0.1;
    let handles: Vec<_> = [4.0, HOLD_SPAN, HOLD_SPAN]
        .iter()
        .map(|d| {
            let mut c = AnimationClip::default();
            c.set_duration(*d);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let seq = |id: u16, node, duration: f32, frequency: u16| AnimClip {
        node,
        duration,
        blend_time: 0.0,
        frequency,
        replay: (0, 0),
        ..clip(id, 0, true)
    };
    let anims = ModelAnimations {
        graph: graph_handle.clone(),
        clips: vec![
            seq(0, nodes[0], 4.0, 0),
            seq(51, nodes[1], HOLD_SPAN, 0),
            seq(51, nodes[2], HOLD_SPAN, 32767),
        ],
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            anims,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            CastHold {
                ranged: false,
                start_anim: None,
                seq: 0,
                play,
                anim_id: 51,
                spell_id: 20793,
            },
        ))
        .id();
    (unit, nodes)
}

/// Kit flag `0x40`: at the held kit anim's clip end the hold is picked and played again from its
/// start (`0x7243d4`); without it nothing is picked and the clip runs on, the model's own end
/// re-rolling only among its variations (`0x831fc0`). Either way the hold's arm rolls its
/// variation, as only Stand and the ready ids keep the head under a cast (`0x737f51`).
#[test]
fn a_held_kit_anim_is_played_again_at_its_end_only_under_kit_flag_0x40() {
    use super::super::AnimPlayFlags;
    for repick in [false, true] {
        let mut app = app();
        let flags = AnimPlayFlags(if repick {
            AnimPlayFlags::HOLD_REPICK
        } else {
            0
        });
        let (unit, nodes) = spawn_kit_holder(&mut app, flags);
        let completions = |app: &App| {
            app.world()
                .entity(unit)
                .get::<AnimationPlayer>()
                .unwrap()
                .animation(nodes[2])
                .map(|a| a.completions())
        };
        app.update();
        assert_eq!(
            app.world().entity(unit).get::<AnimDriver>().unwrap().gait,
            Some(51)
        );
        assert_eq!(completions(&app), Some(0), "the rolled variation armed");
        assert!(
            app.world()
                .entity(unit)
                .get::<AnimationPlayer>()
                .unwrap()
                .animation(nodes[1])
                .is_none(),
            "not the head"
        );
        // Past the 100 ms clip's end, then two more frames.
        for _ in 0..6 {
            advance(&mut app, 25);
        }
        if repick {
            assert_eq!(
                completions(&app),
                Some(0),
                "0x40: played again from its start"
            );
        } else {
            assert_eq!(completions(&app), Some(1), "no 0x40: the clip runs on");
        }
    }
}

/// A held kit anim on a fly-tier unit: tier-resolved to its tier row unless kit flag `0x8` skips
/// it (`0x724398`); either way, without kit flag `0x40`, the armed clip runs on past its end.
#[test]
fn a_tiered_hold_resolves_unless_kit_flag_0x8_and_runs_on_at_its_end() {
    use super::super::AnimPlayFlags;
    let row = |behavior: u16, tier: u8| AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior,
        tier,
    };
    for raw in [false, true] {
        let mut app = app();
        app.insert_resource(AnimData(AnimDataCatalog::from_rows([
            (0, row(0, 0)),
            (51, row(51, 0)),
            (300, row(51, 1)),
        ])));
        let flags = AnimPlayFlags(if raw { AnimPlayFlags::NO_TIER } else { 0 });
        let (unit, mut nodes) = spawn_kit_holder(&mut app, flags);
        // The head 51 clip doubles as the tier row's only variation.
        let tier_node = nodes[1];
        {
            let mut e = app.world_mut().entity_mut(unit);
            let mut anims = e.get_mut::<ModelAnimations>().unwrap();
            anims.clips[1].anim_id = 300;
            anims.clips[1].frequency = 32767;
            e.insert(crate::net::ObjectStore(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_BYTES_1,
                1 << 24,
            )])));
        }
        nodes.swap(1, 2);
        app.update();
        let want = if raw { 51 } else { 300 };
        assert_eq!(
            app.world().entity(unit).get::<AnimDriver>().unwrap().gait,
            Some(want),
            "raw {raw}"
        );
        let node = if raw { nodes[1] } else { tier_node };
        let completions = |app: &App| {
            app.world()
                .entity(unit)
                .get::<AnimationPlayer>()
                .unwrap()
                .animation(node)
                .map(|a| a.completions())
        };
        assert_eq!(completions(&app), Some(0));
        for _ in 0..6 {
            advance(&mut app, 25);
        }
        assert_eq!(completions(&app), Some(1), "raw {raw}: the clip runs on");
    }
}

/// The dead-pose rows: Stand, Death, Dead, Fall, Drowned, and FlyDeath and FlyDead on the fly tier.
fn death_catalog() -> AnimData {
    let row = |behavior: u16, tier: u8| AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior,
        tier,
    };
    let falls_to = |fallback: u16, behavior: u16, tier: u8| AnimEntry {
        fallback,
        ..row(behavior, tier)
    };
    let holds = |fallback: u16, behavior: u16, flags: u32| AnimEntry {
        flags,
        ..falls_to(fallback, behavior, 0)
    };
    // DeathStart and Drown fall back to Death; FlyDeathStart to DeathStart.
    AnimData(AnimDataCatalog::from_rows([
        (0, row(0, 0)),
        (1, row(1, 0)),
        (6, holds(1, 6, 43)),
        (40, row(40, 0)),
        (131, falls_to(1, 131, 0)),
        (132, row(132, 0)),
        (230, row(1, 1)),
        (235, falls_to(6, 6, 1)),
        (466, falls_to(1, 466, 0)),
        (467, holds(1, 467, 10)),
        (468, holds(6, 468, 10)),
        (469, falls_to(466, 466, 1)),
        (472, holds(468, 472, 43)),
    ]))
}

/// A unit on real clip assets with Stand, Death (1 s), Dead, Fall, Drowned and FlyDeath, alive
/// (health 100) unless `dead`, on anim tier `tier`. Returns the unit and each clip's node by id.
fn spawn_mortal(
    app: &mut App,
    dead: bool,
    tier: u32,
) -> (Entity, std::collections::HashMap<u16, AnimationNodeIndex>) {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    app.insert_resource(death_catalog());
    let rows = [
        (0u16, 4.0, true),
        (1, 1.0, false),
        (6, 4.0, true),
        (40, 4.0, true),
        (132, 4.0, true),
        (230, 1.0, false),
        (235, 4.0, true),
        (131, 1.0, false),
        (14, 4.0, true),
        (193, 4.0, true),
    ];
    let handles: Vec<_> = rows
        .iter()
        .map(|&(_, d, _)| {
            let mut c = AnimationClip::default();
            c.set_duration(d);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut animation_lookup = vec![0xffff; 512];
    let clips = rows
        .iter()
        .zip(&nodes)
        .enumerate()
        .map(|(i, (&(id, duration, looping), &node))| {
            animation_lookup[id as usize] = i as u16;
            AnimClip {
                node,
                duration,
                blend_time: 0.0,
                ..clip(id, 0, looping)
            }
        })
        .collect();
    let anims = ModelAnimations {
        graph: graph_handle.clone(),
        clips,
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup,
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let health = if dead { 0 } else { 100 };
    let unit = app
        .world_mut()
        .spawn((
            anims,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            crate::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, health),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_BYTES_1, tier << 24),
            ])),
        ))
        .id();
    let by_id = rows.iter().map(|r| r.0).zip(nodes).collect();
    (unit, by_id)
}

fn gait_of(app: &App, unit: Entity) -> Option<u16> {
    app.world().entity(unit).get::<AnimDriver>().unwrap().gait
}

fn state_kit(anim_id: u16, play: u8) -> super::super::AnimKitEffects {
    use super::super::{anim_kit_flag, AnimKitEffect, AnimKitEffects, AnimPlayFlags, KitAnim};
    let raw = if play & (AnimPlayFlags::RAW | AnimPlayFlags::NO_TIER) != 0 {
        anim_kit_flag::RAW_ANIM
    } else {
        0
    };
    AnimKitEffects::of(vec![AnimKitEffect {
        spell_id: 1,
        kit_id: 1,
        anim: KitAnim {
            anim_id,
            play: AnimPlayFlags(play),
        },
        fade: 0,
        flags: anim_kit_flag::STATE_STAGE | anim_kit_flag::ADDED | raw,
    }])
}

/// The clear of a [`state_kit`]'s spell (`0x743b40`).
fn end_kit(app: &mut App, unit: Entity) {
    let mut unit = app.world_mut().entity_mut(unit);
    let mut effects = unit.get_mut::<super::super::AnimKitEffects>().unwrap();
    effects.clear_spell(1);
}

/// The death play reads the movement (`0x73af80`): a swimmer plays Drown, any other unit
/// DeathStart, which a model without it plays as Death.
#[test]
fn a_unit_that_dies_swimming_plays_drown() {
    for swimming in [false, true] {
        let mut app = app();
        let (unit, nodes) = spawn_mortal(&mut app, false, 0);
        app.update();
        if swimming {
            app.world_mut()
                .entity_mut(unit)
                .insert(crate::net::CreatureSwimming);
        }
        kill(&mut app, unit);
        app.update();
        let want = nodes[if swimming { &131 } else { &1 }];
        let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
        assert!(player.is_playing_animation(want), "swimming {swimming}");
    }
}

/// A spline flyer bound under liquid plays Drown on its death too (`0x73afc3`).
#[test]
fn a_flyer_bound_under_liquid_plays_drown() {
    let mut app = app();
    let (unit, nodes) = spawn_mortal(&mut app, false, 0);
    app.update();
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::creature_anim::SplineDrowns);
    kill(&mut app, unit);
    app.update();
    let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
    assert!(player.is_playing_animation(nodes[&131]));
}

/// A unit on anim tier `tier` whose model authors `clips` (id, looping), 1 s each, under the
/// 12340 `AnimationData.dbc` death rows, alive and standing.
fn spawn_dier(
    app: &mut App,
    clips: &[(u16, bool)],
    tier: u32,
) -> (Entity, Vec<(u16, AnimationNodeIndex)>) {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    // id, behavior, tier, fallback, flags.
    let rows = [
        (0, 0, 0, 0, 0),
        (1, 1, 0, 0, 10),
        (6, 6, 0, 1, 43),
        (40, 40, 0, 0, 0),
        (131, 131, 0, 1, 11),
        (132, 132, 0, 131, 43),
        (466, 466, 0, 1, 10),
        (467, 467, 0, 1, 10),
        (468, 468, 0, 6, 10),
        (469, 466, 3, 466, 10),
        (470, 467, 3, 467, 10),
        (471, 468, 3, 468, 10),
        (472, 472, 0, 468, 43),
        (473, 472, 3, 471, 43),
    ];
    app.insert_resource(AnimData(AnimDataCatalog::from_rows(rows.map(
        |(id, behavior, tier, fallback, flags)| {
            let entry = AnimEntry {
                weapon_flags: 0,
                fallback,
                flags,
                behavior,
                tier,
            };
            (id, entry)
        },
    ))));
    let handles: Vec<_> = clips
        .iter()
        .map(|_| {
            let mut c = AnimationClip::default();
            c.set_duration(1.0);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut animation_lookup = vec![0xffff; 512];
    for (i, &(id, _)) in clips.iter().enumerate() {
        animation_lookup[id as usize] = i as u16;
    }
    let authored = clips
        .iter()
        .zip(&nodes)
        .map(|(&(id, looping), &node)| AnimClip {
            node,
            blend_time: 0.0,
            ..clip(id, 0, looping)
        })
        .collect();
    let unit = app
        .world_mut()
        .spawn((
            ModelAnimations {
                graph: graph_handle.clone(),
                clips: authored,
                hand_close: [None, None],
                playable_animation_lookup: Vec::new(),
                animation_lookup,
                global_bones: Vec::new(),
                first_seq: None,
                pose: Default::default(),
            },
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            MovementState::default(),
            crate::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_BYTES_1, tier << 24),
            ])),
        ))
        .id();
    app.update();
    let ids = clips.iter().map(|c| c.0).zip(nodes).collect();
    (unit, ids)
}

/// [`kill`], keeping the unit's anim tier.
fn die(app: &mut App, unit: Entity, tier: u32) {
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 0),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_BYTES_1, tier << 24),
        ])));
}

/// A flyer's model with the fly tier's three death clips, as `NorthrendDrake` authors them.
const DRAKE: [(u16, bool); 5] = [
    (0, true),
    (1, false),
    (469, false),
    (470, true),
    (471, false),
];

fn set_flags(app: &mut App, unit: Entity, flags: MoveFlags) {
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags,
        ..Default::default()
    });
}

/// Steps 2.5 s, adding each new (requested id, played clip) pair bone 0 takes to `seen`.
fn watch_death(
    app: &mut App,
    unit: Entity,
    ids: &[(u16, AnimationNodeIndex)],
    seen: &mut Vec<(u16, u16)>,
) {
    for _ in 0..25 {
        advance(app, 100);
        let e = app.world().entity(unit);
        let gait = e.get::<AnimDriver>().unwrap().gait.unwrap();
        let main = e
            .get::<AnimationTransitions>()
            .unwrap()
            .get_main_animation();
        let played = ids.iter().find(|c| Some(c.1) == main).unwrap().0;
        if seen.last() != Some(&(gait, played)) {
            seen.push((gait, played));
        }
    }
}

/// A flyer killed in the air plays DeathStart, loops the fall while the fall bit is set, plays the
/// impact as it lands and holds its last frame (`0x73b9a4`, `0x73d300`, `0x73b9f9`).
#[test]
fn a_flyer_killed_in_the_air_falls_in_its_loop_and_hits_the_ground() {
    let mut app = app();
    let (unit, ids) = spawn_dier(&mut app, &DRAKE, 3);
    set_flags(&mut app, unit, move_flags::FALLING);
    die(&mut app, unit, 3);
    let mut seen = Vec::new();
    watch_death(&mut app, unit, &ids, &mut seen);
    assert_eq!(seen, [(466, 469), (467, 470)], "looping while it falls");
    set_flags(&mut app, unit, MoveFlags::empty());
    advance(&mut app, 100);
    assert_eq!(
        gait_of(&app, unit),
        Some(468),
        "the landing plays it at once"
    );
    watch_death(&mut app, unit, &ids, &mut seen);
    assert_eq!(seen[2..], [(468, 471), (472, 471)]);
}

/// The fall bit is written only as a death anim is armed, on a unit at anim tier 3 that falls,
/// swims or flies (`0x738108`-`0x738129`): one killed on the ground goes straight to the impact.
#[test]
fn a_flyer_killed_on_the_ground_plays_no_fall_loop() {
    let mut app = app();
    let (unit, ids) = spawn_dier(&mut app, &DRAKE, 3);
    die(&mut app, unit, 3);
    let mut seen = Vec::new();
    watch_death(&mut app, unit, &ids, &mut seen);
    assert_eq!(seen, [(466, 469), (468, 471), (472, 471)]);
}

/// The clip's end asks by the requested id, whatever the model played for it: a model without
/// the death anims plays Death, then lies in Dead (`0x73b9a4`, `0x73b9f9`).
#[test]
fn a_model_without_deathstart_dies_into_dead() {
    let mut app = app();
    let (unit, ids) = spawn_dier(&mut app, &[(0, true), (1, false), (6, false)], 0);
    set_flags(&mut app, unit, move_flags::FALLING);
    die(&mut app, unit, 0);
    let mut seen = Vec::new();
    watch_death(&mut app, unit, &ids, &mut seen);
    assert_eq!(seen, [(466, 1), (468, 6), (472, 6)]);
}

/// A flyer without the death anims plays Death again for each fall loop it asks for, and Dead
/// when it lands.
#[test]
fn a_flyer_without_death_anims_replays_death_while_it_falls() {
    let mut app = app();
    let (unit, ids) = spawn_dier(&mut app, &[(0, true), (1, false), (6, false)], 3);
    set_flags(&mut app, unit, move_flags::FALLING);
    die(&mut app, unit, 3);
    let mut seen = Vec::new();
    watch_death(&mut app, unit, &ids, &mut seen);
    assert_eq!(seen, [(466, 1), (467, 1)]);
    let death = ids[1].1;
    let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
    let elapsed = player.animation(death).unwrap().elapsed();
    assert!(elapsed < 1.1, "armed again at each end: {elapsed}");
    set_flags(&mut app, unit, MoveFlags::empty());
    watch_death(&mut app, unit, &ids, &mut seen);
    assert_eq!(seen[2..], [(468, 6), (472, 6)]);
}

/// With no Dead either, the impact and the hold resolve to Death stopped at its end, where the
/// corpse already rests: nothing plays again, so Death's event keys fire once.
#[test]
fn a_model_with_death_alone_is_not_replayed_into_its_end() {
    let mut app = app();
    let (unit, ids) = spawn_dier(&mut app, &[(0, true), (1, false)], 0);
    die(&mut app, unit, 0);
    let mut seen = Vec::new();
    watch_death(&mut app, unit, &ids, &mut seen);
    assert_eq!(seen, [(466, 1), (468, 1), (472, 1)]);
    let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
    let death = player.animation(ids[1].1).unwrap();
    assert!(death.is_finished() && death.seek_time() >= 1.0);
}

/// Puts a unit on the server's corpse drop, still high up or landed.
fn put_on_fall_path(app: &mut App, unit: Entity, landed: bool) {
    use std::time::{Duration, Instant};
    let secs = if landed { 0 } else { 3600 };
    app.world_mut()
        .entity_mut(unit)
        .remove::<MovementState>()
        .insert(crate::net::Spline {
            deck: None,
            arc: None,
            facing_fixed: false,
            fall_from: Some(9000.0),
            points: vec![[0.0, 0.0, 9000.0], [0.0, 0.0, 0.0]],
            start: Instant::now(),
            duration: Duration::from_secs(secs),
            id: 1,
            grounded: true,
            catmull_rom: false,
            end_facing: benilla_protocol::MonsterMoveFacing::None,
            cycle: None,
        });
}

/// The server's corpse drop is a path, whose word has no FALLING (`0x98838a`): the fall bit stays
/// clear, so the impact follows DeathStart in the air, and the landing re-picks the lying pose at
/// once (`0x73d34d`).
#[test]
fn a_flyer_on_a_fall_path_plays_no_fall_loop() {
    let mut app = app();
    let (unit, ids) = spawn_dier(&mut app, &DRAKE, 3);
    put_on_fall_path(&mut app, unit, false);
    die(&mut app, unit, 3);
    let mut seen = Vec::new();
    watch_death(&mut app, unit, &ids, &mut seen);
    assert_eq!(seen, [(466, 469), (468, 471), (472, 471)], "in the air");

    let (unit, ids) = spawn_dier(&mut app, &DRAKE, 3);
    put_on_fall_path(&mut app, unit, false);
    die(&mut app, unit, 3);
    advance(&mut app, 300);
    assert_eq!(gait_of(&app, unit), Some(466));
    put_on_fall_path(&mut app, unit, true);
    let mut seen = Vec::new();
    watch_death(&mut app, unit, &ids, &mut seen);
    assert_eq!(seen, [(472, 471)], "a short drop");
}

/// On that path a flyer without the fly death clips plays Death once and whole: a landing halfway
/// through leaves it (`0x7241bf`-`0x7241ca`), and a long drop does not start it again.
#[test]
fn a_fall_path_leaves_a_plain_death_alone() {
    for lands in [false, true] {
        let mut app = app();
        let (unit, ids) = spawn_dier(&mut app, &[(0, true), (1, false)], 3);
        put_on_fall_path(&mut app, unit, false);
        die(&mut app, unit, 3);
        advance(&mut app, 300);
        put_on_fall_path(&mut app, unit, lands);
        advance(&mut app, 100);
        advance(&mut app, 100);
        let death = |app: &App| {
            let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
            let a = player.animation(ids[1].1).unwrap();
            (a.is_finished(), a.elapsed())
        };
        let (done, at) = death(&app);
        assert!(!done && at < 0.6, "lands {lands}: still dying at {at}");
        let mut seen = Vec::new();
        watch_death(&mut app, unit, &ids, &mut seen);
        assert_eq!(seen, [(466, 1), (468, 1), (472, 1)], "lands {lands}");
        assert!(death(&app).0, "lands {lands}: played once");
    }
}

/// The lying pose keeps the variation of the death it follows (`0x738850`-`0x738884`, `0x73ba18`).
#[test]
fn a_lying_pose_keeps_the_variation_of_its_death() {
    let mut app = app();
    let mut second = 0;
    for _ in 0..12 {
        let clips = [(0, true), (1, false), (1, false), (6, false), (6, false)];
        let (unit, ids) = spawn_dier(&mut app, &clips, 0);
        let mut e = app.world_mut().entity_mut(unit);
        for c in &mut e.get_mut::<ModelAnimations>().unwrap().clips {
            c.frequency = 16384;
        }
        die(&mut app, unit, 0);
        advance(&mut app, 100);
        let main = |app: &App| {
            let e = app.world().entity(unit);
            let node = e
                .get::<AnimationTransitions>()
                .unwrap()
                .get_main_animation();
            ids.iter().position(|c| Some(c.1) == node).unwrap()
        };
        let death = main(&app);
        for _ in 0..25 {
            advance(&mut app, 100);
        }
        assert_eq!(main(&app), death + 2, "Death {death}");
        second += usize::from(death == 2);
    }
    assert!((1..12).contains(&second), "both variations: {second}");
}

/// A display swap after the dying clip has ended finds a lying pose asked for, so nothing dies
/// again (`0x73e44c`-`0x73e480`).
#[test]
fn a_swap_after_the_death_does_not_replay_it() {
    let mut app = app();
    let (unit, ids) = spawn_dier(&mut app, &[(0, true), (1, false)], 0);
    die(&mut app, unit, 0);
    watch_death(&mut app, unit, &ids, &mut Vec::new());
    let e = app.world().entity(unit);
    let replay = e.get::<AnimDriver>().unwrap().swap_replay(
        e.get::<AnimationPlayer>().unwrap(),
        e.get::<AnimationTransitions>().unwrap(),
        e.get::<ModelAnimations>().unwrap(),
        Some(&app.world().resource::<AnimData>().0),
    );
    assert_eq!(replay.restart, None);
}

/// A swimmer's Drown ends in Drowned (`0x73b769`-`0x73b79c`).
#[test]
fn drown_ends_in_drowned() {
    let mut app = app();
    let (unit, ids) = spawn_dier(
        &mut app,
        &[(0, true), (1, false), (131, false), (132, false)],
        0,
    );
    set_flags(&mut app, unit, move_flags::SWIMMING);
    die(&mut app, unit, 0);
    let mut seen = Vec::new();
    watch_death(&mut app, unit, &ids, &mut seen);
    assert_eq!(seen, [(131, 131), (132, 132)]);
}

/// A flyer that comes into view dead and falling takes DeathStart (`0x724194`), whose end asks only
/// whether it is dead (`0x73b9a4`): it loops its fall and hits the ground as a witnessed one does.
#[test]
fn a_corpse_streamed_in_falling_runs_its_death_on() {
    let mut app = app();
    let (unit, ids) = spawn_dier(&mut app, &DRAKE, 3);
    app.world_mut()
        .entity_mut(unit)
        .insert(AnimDriver::default());
    set_flags(&mut app, unit, move_flags::FALLING);
    die(&mut app, unit, 3);
    let mut seen = Vec::new();
    watch_death(&mut app, unit, &ids, &mut seen);
    set_flags(&mut app, unit, MoveFlags::empty());
    watch_death(&mut app, unit, &ids, &mut seen);
    assert_eq!(seen, [(466, 469), (467, 470), (468, 471), (472, 471)]);
}

/// A live state kit's anim replaces the base pick (`0x71e400`): Svala under her transform's
/// Stun (54140's state kit) stuns, and stands again when the aura goes.
#[test]
fn a_state_kits_anim_overrides_the_base_pick_until_it_ends() {
    let mut app = app();
    let (unit, _) = spawn_mortal(&mut app, false, 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "no kit: Stand");
    app.world_mut().entity_mut(unit).insert(state_kit(14, 0));
    app.update();
    assert_eq!(gait_of(&app, unit), Some(14), "the kit's Stun");
    end_kit(&mut app, unit);
    app.update();
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "the kit's end stands it");
}

/// The newest kit wins: the effect list is newest-first, the first qualifying effect.
#[test]
fn the_newest_state_kit_overrides_the_base() {
    use super::super::{AnimKitEffect, AnimKitEffects};
    let mut app = app();
    let (unit, _) = spawn_mortal(&mut app, false, 0);
    let mut newest = state_kit(14, 0).0.remove(0);
    let mut older = state_kit(193, 0).0.remove(0);
    newest.spell_id = 2;
    older.spell_id = 1;
    app.world_mut()
        .entity_mut(unit)
        .insert(AnimKitEffects::of(vec![newest, older]));
    app.update();
    assert_eq!(gait_of(&app, unit), Some(14));
    // A leading effect carrying only the aura stage's 0x20000, not 0x1000, is skipped.
    let mut qualifier = state_kit(193, 0).0.remove(0);
    let skipped = AnimKitEffect {
        spell_id: 2,
        kit_id: 2,
        anim: super::super::KitAnim {
            anim_id: 14,
            play: super::super::AnimPlayFlags(0),
        },
        fade: 0,
        flags: super::super::anim_kit_flag::ADDED | 0x2_0000,
    };
    qualifier.spell_id = 1;
    app.world_mut()
        .entity_mut(unit)
        .insert(AnimKitEffects::of(vec![skipped, qualifier]));
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(193),
        "only the effect carrying 0x1000 qualifies"
    );
}

/// A living unit under a state kit with a dead anim reads dead to the pick and lies in Dead
/// (`0x71f591`, `0x7241e5`); the kit's end stands it up again.
#[test]
fn a_dying_state_kit_lays_a_living_unit_down_until_it_ends() {
    let mut app = app();
    let (unit, _) = spawn_mortal(&mut app, false, 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "alive: Stand");
    app.world_mut().entity_mut(unit).insert(state_kit(6, 0));
    app.update();
    assert_eq!(gait_of(&app, unit), Some(6), "the kit lays it in Dead");
    assert!(app.world().entity(unit).get::<AnimDriver>().unwrap().dead);
    end_kit(&mut app, unit);
    app.update();
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "the kit's end stands it");
}

/// Only kit flag `0x4` leaves the death pick: such a kit names the pose and plays it raw
/// (`0x724185`); a dying kit flagged `0x8` and `0x100` alone takes the pick's own Dead.
#[test]
fn only_kit_flag_0x4_names_the_dead_pose() {
    use super::super::AnimPlayFlags as P;
    for (play, want) in [
        (P::RAW | P::NO_TIER, 132),
        (P::NO_TIER | P::KEEP_WEAPONS, 6),
    ] {
        let mut app = app();
        let (unit, _) = spawn_mortal(&mut app, false, 0);
        app.world_mut()
            .entity_mut(unit)
            .insert(state_kit(132, play));
        app.update();
        assert_eq!(gait_of(&app, unit), Some(want), "play {play:#x}");
    }
}

/// A state kit's dying anim plays when it arms (`0x73b33e`), with the kit play's flags: a raw one
/// skips the fly tier's row.
#[test]
fn a_state_kits_dying_anim_plays_with_its_flags_when_it_arms() {
    use super::super::AnimPlayFlags as P;
    for (play, node_id) in [(0, 230), (P::RAW, 1)] {
        let mut app = app();
        let (unit, nodes) = spawn_mortal(&mut app, false, 1);
        app.update();
        app.world_mut()
            .write_message(super::super::BaseAnimRecompute {
                entity: unit,
                anim_id: 1,
                play: P(play),
            });
        app.update();
        assert_eq!(gait_of(&app, unit), Some(1), "Death, a dying anim, is kept");
        let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
        assert!(
            player.animation(nodes[&node_id]).is_some(),
            "play {play:#x}"
        );
    }
}

/// A display swap's rebuilt model replays the dead pose with the dying kits' flags (`0x73e7e7`):
/// a kit flagged `0x8` keeps a fly-tier corpse off FlyDead only through the swap, as the death
/// pick passes `0x4` alone.
#[test]
fn a_swap_replays_the_dead_pose_with_the_dying_kits_flags() {
    use super::super::{AnimPlayFlags as P, SwapReplay};
    for (swap, play, node_id) in [
        (false, P::NO_TIER, 235),
        (true, P::NO_TIER, 6),
        (true, 0, 235),
    ] {
        let mut app = app();
        let (unit, nodes) = spawn_mortal(&mut app, true, 1);
        app.world_mut()
            .entity_mut(unit)
            .insert(state_kit(132, play));
        if swap {
            app.world_mut().entity_mut(unit).insert(SwapReplay {
                restart: None,
                torso: Some(0),
            });
        }
        app.update();
        assert_eq!(gait_of(&app, unit), Some(6));
        let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
        assert!(
            player.animation(nodes[&node_id]).is_some(),
            "swap {swap}, play {play:#x}"
        );
        assert!(
            app.world().entity(unit).get::<SwapReplay>().is_none(),
            "read once"
        );
    }
}

/// A display swap under half through a dying anim plays it again from its start on the rebuilt
/// model (`0x73e496`); without it a dead unit's first pass takes the dead pose (`0x73e9a0`).
#[test]
fn a_swap_mid_death_restarts_the_death_anim() {
    use super::super::SwapReplay;
    for restart in [false, true] {
        let mut app = app();
        let (unit, nodes) = spawn_mortal(&mut app, true, 0);
        if restart {
            app.world_mut().entity_mut(unit).insert(SwapReplay {
                restart: Some(1),
                torso: Some(1),
            });
        }
        app.update();
        let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
        let death = player.animation(nodes[&1]).map(|a| a.seek_time());
        if restart {
            assert!(death.unwrap() < 0.5, "replayed from its start: {death:?}");
        } else {
            assert!(death.is_none() && player.is_playing_animation(nodes[&6]));
        }
    }
}

/// What a swap carries off the torn-down driver: a dead unit's dying anim under half played
/// restarts by its BehaviorID, past half it does not; the torso anim always rides along.
#[test]
fn a_swap_carries_a_death_under_half_played() {
    let mut app = app();
    let (unit, _) = spawn_mortal(&mut app, false, 0);
    app.update();
    // Killed on a later pass, so Death plays from its start.
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 0),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
        ])));
    app.update();
    let carried = |app: &App| {
        let e = app.world().entity(unit);
        let catalog = app.world().resource::<AnimData>();
        e.get::<AnimDriver>().unwrap().swap_replay(
            e.get::<AnimationPlayer>().unwrap(),
            e.get::<AnimationTransitions>().unwrap(),
            e.get::<ModelAnimations>().unwrap(),
            Some(&catalog.0),
        )
    };
    for _ in 0..3 {
        advance(&mut app, 100);
    }
    let early = carried(&app);
    // The model has Death alone, but DeathStart is what it was asked for (`0x826862`).
    assert_eq!(early.restart, Some(466), "under half: {early:?}");
    assert_eq!(early.torso, Some(466));
    for _ in 0..4 {
        advance(&mut app, 100);
    }
    assert_eq!(carried(&app).restart, None, "past half");
}

/// A swap mid-jump off a model with no jump clip carries the jump it was asked for, not the Stand it
/// fell back to (`0x832d75`, `0x826862`).
#[test]
fn a_swap_carries_the_anim_asked_for_not_its_fallback() {
    let mut app = app();
    let catalog = fallback_catalog(&[(0, 0, 0), (37, 0, 0), (39, 0, 0)]);
    let (unit, nodes) = spawn_on_clips(&mut app, catalog, &[(0, true)]);
    app.update();
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING,
        vertical_speed: 7.0,
        fall: Some(FallStart::Jump(1)),
        ..Default::default()
    });
    advance(&mut app, 50);
    let e = app.world().entity(unit);
    let tr = e.get::<AnimationTransitions>().unwrap();
    assert_eq!(tr.get_main_animation(), Some(nodes[&0]), "no jump clip");
    let replay = e.get::<AnimDriver>().unwrap().swap_replay(
        e.get::<AnimationPlayer>().unwrap(),
        tr,
        e.get::<ModelAnimations>().unwrap(),
        Some(&app.world().resource::<AnimData>().0),
    );
    assert_eq!(replay.torso, Some(37));
}

/// A swap mid-fall plays the old torso anim again on the rebuilt model (`0x73e765`), which holds
/// with no event; a grounded swap picks afresh, as does one on a step-off, no fall yet
/// (`0x73e75a` through `0x723350`).
#[test]
fn a_swap_mid_fall_keeps_the_torso_anim() {
    use super::super::SwapReplay;
    let far = move_flags::FALLING | move_flags::FALLING_FAR;
    for (flags, want) in [(MoveFlags::empty(), 0), (move_flags::FALLING, 0), (far, 6)] {
        let mut app = app();
        let (unit, _) = spawn_mortal(&mut app, false, 0);
        app.world_mut().entity_mut(unit).insert((
            SwapReplay {
                restart: None,
                torso: Some(6),
            },
            MovementState {
                flags,
                vertical_speed: -3.0,
                ..Default::default()
            },
        ));
        app.update();
        app.update();
        assert_eq!(gait_of(&app, unit), Some(want), "{flags:?}");
    }
}

/// Rows `(id, fallback, flags)` on the ground tier, each its own behavior.
fn fallback_catalog(rows: &[(u16, u16, u32)]) -> AnimData {
    AnimData(AnimDataCatalog::from_rows(rows.iter().map(
        |&(id, fallback, flags)| {
            (
                id,
                AnimEntry {
                    weapon_flags: 0,
                    fallback,
                    flags,
                    behavior: id,
                    tier: 0,
                },
            )
        },
    )))
}

/// A living unit on real 1 s clips `(id, looping)`, with `catalog`; returns each clip's node by id.
fn spawn_on_clips(
    app: &mut App,
    catalog: AnimData,
    rows: &[(u16, bool)],
) -> (Entity, std::collections::HashMap<u16, AnimationNodeIndex>) {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    app.insert_resource(catalog);
    let handles: Vec<_> = rows
        .iter()
        .map(|_| {
            let mut c = AnimationClip::default();
            c.set_duration(1.0);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let clips = rows
        .iter()
        .zip(&nodes)
        .map(|(&(id, looping), &node)| AnimClip {
            node,
            blend_time: 0.0,
            ..clip(id, 0, looping)
        })
        .collect();
    let anims = ModelAnimations {
        graph: graph_handle.clone(),
        clips,
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            anims,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            crate::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            ])),
        ))
        .id();
    let by_id = rows.iter().map(|r| r.0).zip(nodes).collect();
    (unit, by_id)
}

/// The armed speed and clock of `node`, if it plays.
fn speed_and_time(app: &App, unit: Entity, node: AnimationNodeIndex) -> Option<(f32, f32)> {
    app.world()
        .entity(unit)
        .get::<AnimationPlayer>()
        .unwrap()
        .animation(node)
        .map(|a| (a.speed(), a.seek_time()))
}

/// A raw kit id the model lacks still plays its `AnimationData.dbc` fallback: play flags `0x2` and
/// `0x4` skip only the tier resolve, and the model's bone-sequence setter walks the fallback on
/// every id it is handed (`0x832bb7`).
#[test]
fn a_raw_kit_id_the_model_lacks_still_plays_its_fallback() {
    use super::super::AnimPlayFlags as P;
    for play in [P::RAW, P::NO_TIER, P::RAW | P::NO_TIER] {
        let mut app = app();
        let catalog = fallback_catalog(&[(0, 0, 0), (16, 0, 0), (17, 16, 0), (57, 17, 0)]);
        let (unit, nodes) = spawn_on_clips(&mut app, catalog, &[(0, true), (16, false)]);
        // A dagger in hand, so the remap `0x4` keeps leaves Special1H as it is.
        app.world_mut().entity_mut(unit).insert(Wielded {
            main: Some((2, 0xf)),
            ..Default::default()
        });
        app.update();
        app.world_mut().write_message(EmoteAnim {
            entity: unit,
            anim_id: 57,
            seq: 1,
            via_player: false,
            play: P(play),
        });
        app.update();
        assert_eq!(
            speed_and_time(&app, unit, nodes[&16]).map(|(s, _)| s),
            Some(1.0),
            "play {play:#x}: Special1H(57) falls through Attack1H(17) to AttackUnarmed(16)"
        );
    }
}

/// A one-shot whose fallback walk passes a row flagged `0x10` plays its clip reversed from the end,
/// and one passing `0x20` holds it on its last frame (`0x826350`, `0x826b00`).
#[test]
fn a_one_shot_fallback_takes_the_walks_direction_mode() {
    use super::super::AnimPlayFlags as P;
    // LootUp(189) reverses into Loot(50); UseStandingLoop(123) holds UseStanding(128).
    for (id, clip_id, reversed) in [(189u16, 50u16, true), (123, 128, false)] {
        let mut app = app();
        let catalog = fallback_catalog(&[
            (0, 0, 0),
            (50, 0, 0),
            (128, 0, 0),
            (123, 128, 0x20),
            (189, 50, 0x10),
        ]);
        let (unit, nodes) =
            spawn_on_clips(&mut app, catalog, &[(0, true), (50, false), (128, false)]);
        app.update();
        app.world_mut().write_message(EmoteAnim {
            entity: unit,
            anim_id: id,
            seq: 1,
            via_player: false,
            play: P(P::RAW),
        });
        app.update();
        let (speed, t) = speed_and_time(&app, unit, nodes[&clip_id]).expect("the fallback plays");
        if reversed {
            assert!(
                speed < 0.0 && t > 0.9,
                "{id}: reversed from its end ({speed}, {t})"
            );
        } else {
            assert!(
                speed == 0.0 && t > 0.9,
                "{id}: held on its last frame ({speed}, {t})"
            );
        }
    }
}

/// A raw dying kit's Drowned on a model lacking Drowned and Drown holds Death on its last frame:
/// Drowned's row stops the walk's direction (`0x826350`), so the body lies at once.
#[test]
fn a_raw_drowned_kit_on_a_model_without_it_holds_death_at_its_end() {
    use super::super::AnimPlayFlags as P;
    let mut app = app();
    let catalog = fallback_catalog(&[(0, 0, 0), (1, 0, 0), (131, 1, 0), (132, 131, 0x20)]);
    let (unit, nodes) = spawn_on_clips(&mut app, catalog, &[(0, true), (1, false)]);
    app.update();
    app.world_mut()
        .entity_mut(unit)
        .insert(state_kit(132, P::RAW | P::NO_TIER));
    app.update();
    assert_eq!(gait_of(&app, unit), Some(132), "the kit names the pose");
    let (speed, t) = speed_and_time(&app, unit, nodes[&1]).expect("Death plays");
    assert!(
        speed == 0.0 && t > 0.9,
        "held on its last frame ({speed}, {t})"
    );
}

/// A held kit's Special1H takes the play's remap as a one-shot's does (`0x724398`, `0x73870a`): a
/// two-hander holds Special2H, unless the kit's flags skip the remap.
#[test]
fn a_held_special_takes_the_remap_unless_the_kit_skips_it() {
    use super::super::AnimPlayFlags as P;
    for (play, want) in [
        (0, 58u16),
        (P::RAW, 57),
        (P::NO_SPECIAL, 57),
        (P::NO_TIER, 58),
    ] {
        let mut app = app();
        let catalog = fallback_catalog(&[(0, 0, 0), (57, 0, 0), (58, 0, 0)]);
        let (unit, nodes) = spawn_on_clips(&mut app, catalog, &[(0, true), (57, true), (58, true)]);
        app.world_mut().entity_mut(unit).insert((
            Wielded {
                main: Some((2, 0x1)), // a two-handed axe
                ..Default::default()
            },
            CastHold {
                ranged: false,
                start_anim: None,
                seq: 0,
                play: P(play),
                anim_id: 57,
                spell_id: 42669,
            },
        ));
        app.update();
        app.update();
        assert_eq!(gait_of(&app, unit), Some(want), "play {play:#x}");
        assert!(
            speed_and_time(&app, unit, nodes[&want]).is_some(),
            "play {play:#x}: the clip plays"
        );
    }
}

/// A mount model resolves on its rider's anim tier (`0x7176f0` on the mount model reads the unit's
/// tier): a still drake under a fly-tier rider stands in FlyStand 229, one under a ground rider in
/// Stand.
#[test]
fn a_mount_resolves_on_its_riders_anim_tier() {
    let row = |behavior: u16, tier: u8| AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior,
        tier,
    };
    for (tier, want) in [(3u32, 229u16), (0, 0)] {
        let mut app = app();
        app.insert_resource(AnimData(AnimDataCatalog::from_rows([
            (0, row(0, 0)),
            (229, row(0, 3)),
        ])));
        let rider = app
            .world_mut()
            .spawn((
                Transform::IDENTITY,
                crate::net::ObjectStore(ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_BYTES_1, tier << 24),
                ])),
            ))
            .id();
        let mount = app
            .world_mut()
            .spawn((
                ModelAnimations {
                    graph: Handle::default(),
                    clips: vec![clip(0, 1, true), clip(229, 2, true)],
                    hand_close: [None, None],
                    playable_animation_lookup: Vec::new(),
                    animation_lookup: Vec::new(),
                    global_bones: Vec::new(),
                    first_seq: None,
                    pose: Default::default(),
                },
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                Transform::IDENTITY,
                crate::entities::mount::MountBody { host: rider },
            ))
            .id();
        app.update();
        assert_eq!(gait_of(&app, mount), Some(want), "rider tier {tier}");
    }
}

/// ProtoDragon.m2 under a Dragonflayer Raider (`UNIT_FIELD_BYTES_1` tier 3): it authors Walk 4 and
/// the fly tier's FlyStand 229 and FlySwim 271, not Swim 42 or Fly 135. A flying rider's swim pick
/// asks the mount for 42: on the rider's tier that is FlySwim 271 (`0x7176f0`), where a ground
/// resolve walks 42's fallback down to Walk 4.
#[test]
fn a_fly_tier_riders_drake_strokes_in_flyswim_not_the_ground_walk() {
    let row = |behavior: u16, tier: u8, fallback: u16| AnimEntry {
        weapon_flags: 0,
        fallback,
        flags: 0,
        behavior,
        tier,
    };
    // `AnimationData.dbc` (12340): id → (behavior, tier, fallback).
    let catalog = || {
        AnimData(AnimDataCatalog::from_rows([
            (0, row(0, 0, 0)),
            (4, row(4, 0, 0)),
            (41, row(41, 0, 0)),
            (42, row(42, 0, 4)),
            (135, row(135, 0, 42)),
            (229, row(0, 3, 376)),
            (233, row(4, 3, 229)),
            (270, row(41, 3, 229)),
            (271, row(42, 3, 233)),
            (364, row(135, 3, 271)),
        ]))
    };
    for (tier, want) in [(3u32, 271u16), (0, 42)] {
        let mut app = app();
        app.insert_resource(catalog());
        let rider = app
            .world_mut()
            .spawn((
                Transform::IDENTITY,
                MovementState {
                    flags: move_flags::FLYING | move_flags::FORWARD,
                    speed: 7.0,
                    ..Default::default()
                },
                crate::net::ObjectStore(ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_BYTES_1, tier << 24),
                ])),
            ))
            .id();
        let mount = app
            .world_mut()
            .spawn((
                ModelAnimations {
                    graph: Handle::default(),
                    clips: vec![
                        clip(0, 1, true),
                        clip(4, 2, true),
                        clip(229, 3, true),
                        clip(271, 4, true),
                    ],
                    hand_close: [None, None],
                    playable_animation_lookup: Vec::new(),
                    animation_lookup: Vec::new(),
                    global_bones: Vec::new(),
                    first_seq: None,
                    pose: Default::default(),
                },
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                Transform::IDENTITY,
                crate::entities::mount::MountBody { host: rider },
            ))
            .id();
        app.update();
        assert_eq!(gait_of(&app, mount), Some(want), "rider tier {tier}");
        let playing = |node: u32| {
            app.world()
                .entity(mount)
                .get::<AnimationPlayer>()
                .unwrap()
                .is_playing_animation(AnimationNodeIndex::new(node as usize))
        };
        // Tier 3 plays the FlySwim node (4); the ground resolve plays Walk's (2).
        assert!(playing(if tier == 3 { 4 } else { 2 }), "rider tier {tier}");
    }
}

/// A model with the seat clips: Stand, a ride loop (121), an upper ride loop (140) on the torso,
/// and the JumpEnd (39) and JumpLandRun (187) one-shots.
fn seated_model() -> ModelAnimations {
    let mut upper = clip(140, 3, true);
    upper.upper_node = Some(AnimationNodeIndex::new(6));
    ModelAnimations {
        clips: vec![
            clip(0, 1, true),
            clip(121, 2, true),
            upper,
            clip(39, 4, false),
            clip(187, 7, false),
        ],
        ..caster_model()
    }
}

fn seated(app: &mut App, pose: crate::vehicle::SeatPose) -> Entity {
    app.world_mut()
        .spawn((
            seated_model(),
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            MovementState::default(),
            pose,
        ))
        .id()
}

/// The seat's base start plays its resolved clip once (even a looping fallback) and hands off to
/// the loop when it finishes (`0x747b20`, `0x7484e0`).
#[test]
fn a_seat_start_plays_its_resolved_clip_once_then_hands_the_base_to_its_loop() {
    let mut app = app();
    let unit = seated(
        &mut app,
        crate::vehicle::SeatPose {
            lower: [Some(120), Some(121)],
            ..Default::default()
        },
    );
    app.update();
    let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
    assert!(
        !drv.seat_lower_spent,
        "the fallback plays until it finishes"
    );
    assert_eq!(drv.gait, Some(120));
    // Complete the resolved Stand (node 1) cycle.
    app.world_mut()
        .entity_mut(unit)
        .get_mut::<AnimationPlayer>()
        .unwrap()
        .stop(AnimationNodeIndex::new(1));
    app.update();
    let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
    assert!(
        drv.seat_lower_spent,
        "spent once its resolved clip finishes"
    );
    assert_eq!(drv.gait, Some(121), "the loop holds the base");
}

/// The seat's upper loop rides the torso as a looping overlay, and goes with the seat.
#[test]
fn a_seat_upper_anim_loops_on_the_torso() {
    let mut app = app();
    let unit = seated(
        &mut app,
        crate::vehicle::SeatPose {
            lower: [None, Some(121)],
            upper: [None, Some(140)],
            ..Default::default()
        },
    );
    app.update();
    let ov = app
        .world()
        .entity(unit)
        .get::<AnimDriver>()
        .unwrap()
        .overlay;
    assert!(
        ov.is_some_and(|ov| ov.id == 140 && ov.looping),
        "{:?}",
        ov.map(|o| o.id)
    );
    app.world_mut()
        .entity_mut(unit)
        .remove::<crate::vehicle::SeatPose>();
    app.update();
    let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
    assert!(
        drv.overlay.is_none_or(|ov| ov.id != 140),
        "off the seat, the torso loop is released"
    );
}

/// An exit's end plays once on the base as its anims go, a run's JumpEnd as JumpLandRun
/// (`0x74b9c0`).
#[test]
fn an_exit_leaving_its_anims_plays_its_end() {
    let mut app = app();
    let exit = crate::vehicle::SeatPose {
        end: Some(39),
        ..Default::default()
    };
    let unit = seated(&mut app, exit);
    app.update();
    app.world_mut()
        .entity_mut(unit)
        .remove::<crate::vehicle::SeatPose>();
    app.update();
    let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
    assert_eq!(drv.seat_end, Some(39));
    assert_eq!(drv.gait, Some(39), "the end holds the base once");

    let running = seated(&mut app, exit);
    app.update();
    app.world_mut().entity_mut(running).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 7.0,
        ..Default::default()
    });
    // The run's start came ahead of the exit's end, or its event would pick over it (`0x73ede4`).
    app.update();
    app.world_mut()
        .entity_mut(running)
        .remove::<crate::vehicle::SeatPose>();
    app.update();
    let drv = app.world().entity(running).get::<AnimDriver>().unwrap();
    assert_eq!(drv.seat_end, Some(187), "a run lands as JumpLandRun");
}

/// A torso start whose resolved clip loops plays once on the torso, then hands off to the torso
/// loop when it finishes (`0x747bd0`, `0x7484e0`).
#[test]
fn a_looping_seat_upper_start_plays_once_then_hands_the_torso_to_its_loop() {
    let mut app = app();
    let mut model = seated_model();
    let mut looping_start = clip(139, 8, true);
    looping_start.upper_node = Some(AnimationNodeIndex::new(9));
    model.clips.push(looping_start);
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            MovementState::default(),
            crate::vehicle::SeatPose {
                // Stand: a Knockdown's lock would refuse the torso's loop (`0x7386a1`).
                lower: [None, Some(0)],
                upper: [Some(139), Some(140)],
                ..Default::default()
            },
        ))
        .id();
    app.update();
    let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
    assert!(!drv.seat_upper_spent, "start plays until it finishes");
    assert!(
        drv.overlay.is_some_and(|ov| ov.id == 139 && !ov.looping),
        "start arms once on the torso: {:?}",
        drv.overlay.map(|o| (o.id, o.looping))
    );
    // Complete the start clip's single cycle on the torso node.
    app.world_mut()
        .entity_mut(unit)
        .get_mut::<AnimationPlayer>()
        .unwrap()
        .stop(AnimationNodeIndex::new(9));
    app.update();
    let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
    assert!(drv.seat_upper_spent, "spent once its cycle finishes");
    assert!(
        drv.overlay.is_some_and(|ov| ov.id == 140 && ov.looping),
        "torso loop takes over: {:?}",
        drv.overlay.map(|o| (o.id, o.looping))
    );
}

/// Dying during an exit queues no exit end (`0x7489c0`), and movement supersedes a playing exit
/// end (`0x74b9c0`).
#[test]
fn seat_end_is_skipped_on_death_and_cancelled_by_movement() {
    let mut app = app();
    let exit = crate::vehicle::SeatPose {
        end: Some(39),
        ..Default::default()
    };
    // Movement cancels a playing exit end instead of replaying it after.
    let unit = seated(&mut app, exit);
    app.update();
    app.world_mut()
        .entity_mut(unit)
        .remove::<crate::vehicle::SeatPose>();
    app.update();
    assert_eq!(
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .seat_end,
        Some(39)
    );
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 7.0,
        ..Default::default()
    });
    app.update();
    let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
    assert_eq!(drv.seat_end, None, "movement supersedes the exit end");

    // Dying mid-exit does not arm an exit end for a later revive.
    let doomed = seated(&mut app, exit);
    app.update();
    let dead_store = crate::net::ObjectStore(
        benilla_protocol::ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 0),
        ])
        .into_created(benilla_protocol::messages::ObjectType::Unit),
    );
    app.world_mut().entity_mut(doomed).insert(dead_store);
    app.update();
    let drv = app.world().entity(doomed).get::<AnimDriver>().unwrap();
    assert_eq!(drv.seat_end, None, "a dead passenger owes no exit end");
}

/// Afloat exits skip their end unless `end_forced` (`0x200000`) forces it (`0x74b9c0`).
#[test]
fn afloat_exit_end_obeys_end_forced() {
    let mut app = app();
    let unforced = seated(
        &mut app,
        crate::vehicle::SeatPose {
            end: Some(39),
            end_forced: false,
            ..Default::default()
        },
    );
    let forced = seated(
        &mut app,
        crate::vehicle::SeatPose {
            end: Some(39),
            end_forced: true,
            ..Default::default()
        },
    );
    app.update();
    for u in [unforced, forced] {
        app.world_mut().entity_mut(u).insert(MovementState {
            flags: move_flags::FALLING,
            ..Default::default()
        });
        app.world_mut()
            .entity_mut(u)
            .remove::<crate::vehicle::SeatPose>();
    }
    app.update();
    assert_eq!(
        app.world()
            .entity(unforced)
            .get::<AnimDriver>()
            .unwrap()
            .seat_end,
        None
    );
    assert_eq!(
        app.world()
            .entity(forced)
            .get::<AnimDriver>()
            .unwrap()
            .seat_end,
        Some(39)
    );
}

const THROW: u16 = 107; // AttackThrown, the Glaive Thrower's cast kit anim
const PRECAST: u16 = 112; // its precast kit's

/// A Glaive-Thrower-like unit (no clip has a torso variant) on `Vehicle` row 447 with `flags`,
/// on a real graph so one-shots finish.
fn thrower(app: &mut App, flags: u32) -> Entity {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    let clips = [
        (0, true),       // Stand
        (5, true),       // Run
        (THROW, false),  // the throw
        (PRECAST, true), // the wind-up hold
    ];
    let handles: Vec<_> = clips
        .iter()
        .map(|_| {
            let mut c = AnimationClip::default();
            c.set_duration(1.0);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let model = ModelAnimations {
        graph: graph.clone(),
        clips: clips
            .iter()
            .zip(nodes)
            .map(|(&(id, looping), node)| {
                let mut c = clip(id, 0, looping);
                c.node = node;
                c
            })
            .collect(),
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup: Vec::new(),
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let mut catalog = benilla_formats::VehicleCatalog::default();
    catalog.vehicles.insert(
        447,
        benilla_formats::VehicleRec {
            id: 447,
            flags,
            ..Default::default()
        },
    );
    let mut tables = crate::vehicle::VehicleTables::default();
    tables.catalog = std::sync::Arc::new(catalog);
    app.insert_resource(tables);
    let unit = app
        .world_mut()
        .spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph),
            AnimDriver::default(),
            MovementState::default(),
            crate::vehicle::Vehicle {
                id: 447,
                raw_facing: 0.0,
            },
        ))
        .id();
    app.update(); // settle: Stand
    unit
}

fn throw(app: &mut App, unit: Entity, flags: u8) {
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: THROW,
        seq: 1,
        via_player: false,
        play: super::super::AnimPlayFlags(flags),
    });
    app.update();
}

fn drive(app: &mut App, unit: Entity) {
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        speed: 7.0,
        ..Default::default()
    });
}

fn driver(app: &App, unit: Entity) -> &AnimDriver {
    app.world().entity(unit).get::<AnimDriver>().unwrap()
}

const THROWING: super::super::select::Mode = super::super::select::Mode::Swing {
    id: THROW,
    under: None,
};

/// `Vehicle` flag `0x10000` with a latched cast kit anim: the throw keeps bone 0 through a
/// movement start and the turns after it, and the run takes over at its end (`0x756f40`,
/// `0x724500`, released at `0x73bc81`).
#[test]
fn an_outranking_vehicle_plays_its_cast_out_over_movement() {
    let mut app = app();
    let unit = thrower(&mut app, 0x1_0000);
    throw(&mut app, unit, super::super::AnimPlayFlags::LATCHES);
    assert_eq!(driver(&app, unit).mode, THROWING);
    assert_eq!(driver(&app, unit).special_idle(), Some(THROW), "latched");

    drive(&mut app, unit);
    for _ in 0..4 {
        advance(&mut app, 100);
        assert_eq!(driver(&app, unit).mode, THROWING, "movement passed over");
        assert_eq!(driver(&app, unit).playing(), (Some(THROW), None));
    }
    for _ in 0..12 {
        advance(&mut app, 100);
    }
    assert_eq!(
        driver(&app, unit).special_idle(),
        None,
        "released at its end"
    );
    assert_eq!(driver(&app, unit).mode, super::super::select::Mode::Gait);
    assert_eq!(driver(&app, unit).playing(), (Some(5), None), "and it runs");
}

/// A vehicle's own anims outrank while a seat's anim (`0x7571c0`) or a latched cast's under flag `0x10000` (`0x7571e9`) plays.
#[test]
fn a_vehicle_outranks_while_its_cast_or_seat_anim_plays() {
    for (flags, seat, outranks) in [
        (0x1_0000, false, true),
        (0, false, false),
        (0, true, true),
        (0x1_0000, true, true),
    ] {
        let mut app = app();
        let unit = thrower(&mut app, flags);
        let asked = move |vehicles: super::VehicleAnims| vehicles.outrank(unit);
        let asked = app.world_mut().register_system(asked);
        let outrank = |app: &mut App| app.world_mut().run_system(asked).unwrap();
        assert!(!outrank(&mut app), "{flags:#x}: before its play");
        let play = if seat {
            super::super::AnimPlayFlags::SEAT
        } else {
            super::super::AnimPlayFlags::LATCHES
        };
        throw(&mut app, unit, play);
        advance(&mut app, 100);
        assert_eq!(outrank(&mut app), outranks, "{flags:#x}, seat {seat}");
        for _ in 0..16 {
            advance(&mut app, 100);
        }
        assert!(!outrank(&mut app), "{flags:#x}, seat {seat}: ended");
    }
}

/// Without the vehicle flag, or without a cast kit's play, movement cuts the throw at once.
#[test]
fn only_a_cast_kit_on_an_outranking_vehicle_holds_off_movement() {
    for (vehicle, play) in [(0, super::super::AnimPlayFlags::LATCHES), (0x1_0000, 0)] {
        let mut app = app();
        let unit = thrower(&mut app, vehicle);
        throw(&mut app, unit, play);
        assert_eq!(driver(&app, unit).mode, THROWING);
        drive(&mut app, unit);
        app.update(); // the cut
        app.update(); // the gait's recompute
        assert_eq!(
            driver(&app, unit).playing(),
            (Some(5), None),
            "vehicle flags {vehicle:#x}, play {play:#x}"
        );
    }
}

/// A throw released on the move is split onto the torso, since nothing is latched yet when it
/// plays; the thrower has no torso key bone, so the run goes on untouched.
#[test]
fn an_outranking_vehicle_throwing_on_the_move_keeps_running() {
    let mut app = app();
    let unit = thrower(&mut app, 0x1_0000);
    drive(&mut app, unit);
    app.update();
    assert_eq!(driver(&app, unit).playing(), (Some(5), None));
    throw(&mut app, unit, super::super::AnimPlayFlags::LATCHES);
    app.update();
    assert_eq!(driver(&app, unit).mode, super::super::select::Mode::Gait);
    assert_eq!(driver(&app, unit).playing(), (Some(5), None));
}

/// The precast hold of an outranking vehicle stays full-body while it drives, where another
/// unit's moves to the torso (`0x756f40`'s `0x400` arm, `0x724330`).
#[test]
fn an_outranking_vehicle_keeps_its_precast_over_movement() {
    for (vehicle, want) in [(0x1_0000, PRECAST), (0, 5)] {
        let mut app = app();
        let unit = thrower(&mut app, vehicle);
        starts(
            &mut app,
            unit,
            CastHold {
                ranged: false,
                start_anim: None,
                seq: 0,
                play: Default::default(),
                anim_id: PRECAST,
                spell_id: 66456,
            },
        );
        app.update();
        assert_eq!(driver(&app, unit).playing(), (Some(PRECAST), None));
        drive(&mut app, unit);
        for _ in 0..3 {
            advance(&mut app, 100);
        }
        assert_eq!(
            driver(&app, unit).playing(),
            (Some(want), None),
            "vehicle flags {vehicle:#x}"
        );
    }
}

/// A thrower with no vehicle row: a creature, or our own player with `self_player`.
fn plain_caster(app: &mut App, self_player: bool) -> Entity {
    let unit = thrower(app, 0);
    let mut e = app.world_mut().entity_mut(unit);
    e.remove::<crate::vehicle::Vehicle>();
    if self_player {
        e.insert(crate::net::SelfPlayer);
    }
    unit
}

/// `0x7453f2`, `0x73b38e`: every unit latches a cast kit's anim, not only an outranking vehicle,
/// and drops it at the anim's end (`0x73bc81`).
#[test]
fn every_unit_latches_its_cast_kit_anim() {
    for self_player in [false, true] {
        let mut app = app();
        let unit = plain_caster(&mut app, self_player);
        throw(&mut app, unit, super::super::AnimPlayFlags::LATCHES);
        assert_eq!(driver(&app, unit).mode, THROWING);
        assert_eq!(
            driver(&app, unit).special_idle(),
            Some(THROW),
            "player {self_player}: latched"
        );
        for _ in 0..12 {
            advance(&mut app, 100);
        }
        assert_eq!(
            driver(&app, unit).special_idle(),
            None,
            "player {self_player}: released at its end"
        );
    }
}

/// `0x7224dc`, `0x73bc81`: a hold under a latched cast kit's anim comes back at the anim's end, the
/// latch gone with it, and nothing else is picked between them (the swing end's own pick-free
/// frame aside), on a creature and on our player.
#[test]
fn a_cast_hold_waits_out_the_latched_cast_anim_and_follows_it_at_once() {
    for self_player in [false, true] {
        let mut app = app();
        let unit = plain_caster(&mut app, self_player);
        starts(
            &mut app,
            unit,
            CastHold {
                ranged: false,
                start_anim: None,
                seq: 0,
                play: Default::default(),
                anim_id: PRECAST,
                spell_id: 66456,
            },
        );
        app.update();
        assert_eq!(driver(&app, unit).playing(), (Some(PRECAST), None));
        throw(&mut app, unit, super::super::AnimPlayFlags::LATCHES);
        assert_eq!(driver(&app, unit).special_idle(), Some(THROW));
        let mut seen = Vec::new();
        for _ in 0..15 {
            advance(&mut app, 100);
            let Some(base) = driver(&app, unit).playing().0 else {
                continue; // the swing end defers its pick a frame
            };
            if seen.last() != Some(&base) {
                seen.push(base);
            }
        }
        assert_eq!(
            seen,
            vec![THROW, PRECAST],
            "player {self_player}: the throw, then the hold"
        );
        assert_eq!(driver(&app, unit).special_idle(), None);
    }
}

/// An anim-kit effect entry for the override tests.
fn anim_kit_effect(anim_id: u16, flags: u32) -> super::super::AnimKitEffect {
    use super::super::{AnimKitEffect, AnimPlayFlags, KitAnim};
    AnimKitEffect {
        spell_id: 1,
        kit_id: 1,
        anim: KitAnim {
            anim_id,
            play: AnimPlayFlags(0),
        },
        fade: 0,
        flags,
    }
}

/// A mount aura's effect carries `0x800000` and is skipped (`0x71e423`); the next qualifying
/// effect in list order wins.
#[test]
fn the_override_skips_a_mount_auras_effect_and_takes_the_first_qualifying() {
    use super::super::{anim_kit_flag, AnimKitEffects};
    let state = anim_kit_flag::STATE_STAGE | anim_kit_flag::ADDED;
    let mut app = app();
    let (unit, _) = spawn_mortal(&mut app, false, 0);
    let mount = anim_kit_effect(193, state | anim_kit_flag::MOUNT_AURA);
    app.world_mut()
        .entity_mut(unit)
        .insert(AnimKitEffects::of(vec![mount]));
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "only a mount aura: Stand");
    let no_bit = anim_kit_effect(193, anim_kit_flag::ADDED);
    let anim_zero = anim_kit_effect(0, state);
    let winner = anim_kit_effect(14, state);
    let older = anim_kit_effect(193, state);
    app.world_mut()
        .entity_mut(unit)
        .insert(AnimKitEffects::of(vec![
            mount, no_bit, anim_zero, winner, older,
        ]));
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(14),
        "the mount aura, no-0x1000 and zero-anim entries are skipped; the first qualifier wins"
    );
}

/// `0x71e43e` tests `0x1000` alone: an effect carrying the aura stage's `0x20000` without it
/// (for example a `0x22000` play word) does not override the body.
#[test]
fn an_effect_with_only_0x20000_does_not_override_the_body() {
    use super::super::AnimKitEffects;
    let mut app = app();
    let (unit, _) = spawn_mortal(&mut app, false, 0);
    app.world_mut()
        .entity_mut(unit)
        .insert(AnimKitEffects::of(vec![anim_kit_effect(
            14,
            super::super::anim_kit_flag::ADDED | 0x22800,
        )]));
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0));
}

/// The override's raw bit (`0x71e4e1`): an effect flagged `0x1000000` (kit flags `0x4`/`0x8`)
/// keeps the kit's own id without the tier resolve (`0x7176f0`); without it a tiered unit resolves
/// through the tier's row.
#[test]
fn a_state_kit_effect_plays_raw_under_0x1000000_and_resolves_otherwise() {
    use benilla_formats::kit_flag;
    const SPELL: u32 = 7922;
    let row = |behavior: u16, tier: u8| AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior,
        tier,
    };
    for (kit_flags, raw, want) in [
        (kit_flag::RAW_ANIM, true, 14u16),
        (kit_flag::NO_TIER_RESOLVE, true, 14),
        (0, false, 193),
    ] {
        let mut stun = PinSpell::state(SPELL, 586, 14);
        stun.kit_flags = kit_flags;
        let mut app = pin_state_kit_app(&[stun]);
        let (unit, nodes) = spawn_mortal(&mut app, false, 1);
        // 193 is 14's row on tier 1.
        app.insert_resource(AnimData(AnimDataCatalog::from_rows([
            (0, row(0, 0)),
            (1, row(1, 0)),
            (14, row(14, 0)),
            (193, row(14, 1)),
        ])));
        app.update();
        crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[SPELL]);
        app.update();
        app.update();
        assert_eq!(gait_of(&app, unit), Some(want), "kit flags {kit_flags:#x}");
        assert_eq!(
            pin_effects(&app, unit)[0].flags & super::super::anim_kit_flag::RAW_ANIM != 0,
            raw,
            "kit flags {kit_flags:#x}"
        );
        let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
        assert!(
            player.is_playing_animation(nodes[&want]),
            "kit flags {kit_flags:#x}"
        );
    }
}

/// `0x71e400` walks the list head to tail and the override reports the first effect without
/// `0x800000`, with an anim above 0 and flags `0x1000`.
#[test]
fn the_override_picks_the_first_qualifying_effect_in_list_order() {
    use super::super::{anim_kit_flag, AnimKitEffects};
    let state = anim_kit_flag::STATE_STAGE | anim_kit_flag::ADDED;
    let effects = AnimKitEffects::of(vec![
        anim_kit_effect(193, state | anim_kit_flag::MOUNT_AURA),
        anim_kit_effect(193, anim_kit_flag::ADDED),
        anim_kit_effect(0, state),
        anim_kit_effect(14, state),
        anim_kit_effect(202, state),
    ]);
    assert_eq!(effects.override_anim().map(|e| e.anim.anim_id), Some(14));
}

/// The list clears (`0x743b40`, `0x744bd0`, `0x744ac0`): by spell id, by kit id, and by the
/// effect-list predicate.
#[test]
fn anim_kit_effects_clear_by_spell_kit_and_list() {
    use super::super::{anim_kit_flag, AnimKitEffect, AnimKitEffects};
    let entry = |spell_id, kit_id| AnimKitEffect {
        spell_id,
        kit_id,
        anim: super::super::KitAnim {
            anim_id: 14,
            play: super::super::AnimPlayFlags(0),
        },
        fade: 0,
        flags: anim_kit_flag::STATE_STAGE | anim_kit_flag::ADDED,
    };
    let mut effects = AnimKitEffects::of(vec![entry(1, 10), entry(2, 20), entry(1, 30)]);
    effects.clear_spell(1);
    assert_eq!(effects.0, vec![entry(2, 20)]);
    let mut effects = AnimKitEffects::of(vec![entry(1, 10), entry(2, 20), entry(1, 30)]);
    effects.clear_kit(30, None, None);
    assert_eq!(effects.0, vec![entry(1, 10), entry(2, 20)]);
    let mut effects = AnimKitEffects::of(vec![entry(1, 10), entry(2, 20)]);
    effects.clear_list(|spell| spell == 2);
    assert_eq!(effects.0, vec![entry(2, 20)]);
}

/// `0x744cb3`-`0x744cce`: the kit clear's spell and fade filters spare an effect of another
/// spell, or of another flight's fade stamp, under the same kit (`0x6ff410`).
#[test]
fn the_kit_clear_filters_by_spell_and_fade() {
    use super::super::{anim_kit_flag, AnimKitEffect, AnimKitEffects, AnimPlayFlags, KitAnim};
    let entry = |spell_id, kit_id, fade| AnimKitEffect {
        spell_id,
        kit_id,
        anim: KitAnim {
            anim_id: 14,
            play: AnimPlayFlags(0),
        },
        fade,
        flags: anim_kit_flag::STATE_STAGE | anim_kit_flag::ADDED,
    };
    let mut effects = AnimKitEffects::of(vec![
        entry(1, 10, 100),
        entry(2, 10, 100),
        entry(1, 10, 200),
        entry(1, 20, 100),
    ]);
    effects.clear_kit(10, Some(1), Some(100));
    assert_eq!(
        effects.0,
        vec![entry(2, 10, 100), entry(1, 10, 200), entry(1, 20, 100)],
        "only spell 1 at fade 100 under kit 10 goes"
    );
    effects.clear_kit(10, None, None);
    assert_eq!(effects.0, vec![entry(1, 20, 100)]);
}

/// A creature model with Stand, Submerge (201), Submerged (202), optionally Birth (127) and Emerge
/// (224), with the authored-id table `owns` reads (`0x825ee0`).
fn spawn_submerge_unit(
    app: &mut App,
    has_birth: bool,
    has_emerge: bool,
    stand_state: u32,
) -> (Entity, std::collections::HashMap<u16, AnimationNodeIndex>) {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    app.insert_resource(death_catalog());
    let mut rows: Vec<(u16, f32)> = vec![(0, 4.0), (201, 2.0), (202, 2.0)];
    if has_birth {
        rows.push((127, 1.0));
    }
    if has_emerge {
        rows.push((224, 2.0));
    }
    let handles: Vec<_> = rows
        .iter()
        .map(|&(_, d)| {
            let mut c = AnimationClip::default();
            c.set_duration(d);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut animation_lookup = vec![0xffff; 512];
    for (slot, &(id, _)) in rows.iter().enumerate() {
        animation_lookup[id as usize] = slot as u16;
    }
    let anims = ModelAnimations {
        graph: graph_handle.clone(),
        clips: rows
            .iter()
            .enumerate()
            .map(|(i, &(id, d))| AnimClip {
                anim_id: id,
                node: nodes[i],
                duration: d,
                frequency: 0,
                ..clip(id, 0, false)
            })
            .collect(),
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup,
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            anims,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            crate::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_BYTES_1, stand_state),
            ])),
        ))
        .id();
    let by_id = rows.iter().map(|&(id, _)| id).zip(nodes).collect();
    (unit, by_id)
}

fn set_stand_state(app: &mut App, unit: Entity, state: u32) {
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_BYTES_1, state),
        ])));
}

/// Entering stand state 9 picks Submerge (201), holding picks Submerged (202) and holds it;
/// leaving for 0 plays Birth (127) when the model owns it, else Emerge (224) (`0x73f17a`-
/// `0x73f199`), and the new stand state is stored (`0x73f1be`).
#[test]
fn the_submerge_stage_enters_holds_and_leaves_stand_state_9() {
    for (has_birth, has_emerge, leave) in
        [(true, true, 127u16), (false, true, 224), (true, false, 127)]
    {
        let mut app = app();
        let (unit, nodes) = spawn_submerge_unit(&mut app, has_birth, has_emerge, 9);
        let playing = |app: &App, id: u16| {
            app.world()
                .entity(unit)
                .get::<AnimationPlayer>()
                .unwrap()
                .is_playing_animation(nodes[&id])
        };
        app.update();
        assert_eq!(gait_of(&app, unit), Some(201), "entered: Submerge");
        assert!(playing(&app, 201));
        advance(&mut app, 2500);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(202), "held: Submerged");
        assert!(playing(&app, 202));
        app.update();
        assert_eq!(gait_of(&app, unit), Some(202), "holding claims, no re-pick");
        assert!(playing(&app, 202));
        set_stand_state(&mut app, unit, 0);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(leave), "leaving: Emerge or Birth");
        assert!(playing(&app, leave));
        advance(&mut app, 2500);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(0), "back to Stand");
    }
}

/// Submerge (201) and Emerge (224) are base one-shots the submerge stage picks; 12340 runs its
/// chooser on base re-picks, so each holds until its clip ends (`0x73b510`, `0x73ac30`) instead of
/// being replaced by the next pick a frame later.
#[test]
fn submerge_and_emerge_one_shots_play_through_before_the_next_pick() {
    let mut app = app();
    // No Birth row: leaving 9 plays Emerge (224) directly (`0x73f17a`-`0x73f199`).
    let (unit, nodes) = spawn_submerger(&mut app, false, true);
    let playing = |app: &App, id: u16| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .is_playing_animation(nodes[&id])
    };
    app.update();
    set_stand_state(&mut app, unit, 9);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(201));
    assert!(playing(&app, 201));
    advance(&mut app, 500);
    assert_eq!(
        gait_of(&app, unit),
        Some(201),
        "Submerge plays on at 500 ms"
    );
    assert!(playing(&app, 201));
    advance(&mut app, 2000);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(202), "Submerge ended: Submerged");
    assert!(playing(&app, 202));
    set_stand_state(&mut app, unit, 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(224), "leaving: Emerge");
    assert!(playing(&app, 224));
    advance(&mut app, 500);
    assert_eq!(gait_of(&app, unit), Some(224), "Emerge plays on at 500 ms");
    assert!(playing(&app, 224));
    advance(&mut app, 2000);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "Emerge ended: Stand");
}

/// The unroot packets re-pick the base: 12340 re-picks on an unroot even
/// though the move-event switch `0x73ed10` has no unroot case. `SMSG_SPLINE_MOVE_UNROOT` (0x304)
/// is handled by `0x741c30` into `0x740ba0`: `0x740bf9` calls the unroot `0x6eba20`, `0x740cba`
/// calls `0x73ed10` (plain return) and `0x740cc5` calls `0x73ac30` unconditionally. `MSG_MOVE_UNROOT`
/// (0xed) is handled by `0x741b60` into `0x740d30`: `0x740ee5` calls `0x7188f0` (its `0x6ee620`
/// returns 1 when the status update applies), then `0x74108b` calls `0x73ed10` and `0x741096`
/// calls `0x73ac30`. Emerge (224) arms no hold bit (`0x7380ad` sets 0x8 for Birth 127, `0x7380e7`
/// sets 0x400000 for Submerge 201), so the chooser picks Stand and cuts it.
#[test]
fn an_unroot_re_picks_the_base_and_cuts_an_unheld_emerge() {
    let mut app = app();
    let (unit, nodes) = spawn_submerger(&mut app, false, true);
    app.update();
    let set_state = |app: &mut App, flags: MoveFlags, stand_state: u8| {
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags,
            stand_state,
            ..Default::default()
        });
    };
    // Submerge (201) while rooted, then Submerged (202).
    set_state(&mut app, move_flags::ROOT, 9);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(201), "entering 9: Submerge");
    assert_eq!(hold_bits(&app, unit) & 0x40_0000, 0x40_0000);
    advance(&mut app, 2500);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(202), "Submerge ended: Submerged");
    // Leaving 9 for 0 plays Emerge (224) directly; it arms no hold bit.
    set_state(&mut app, move_flags::ROOT, 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(224), "leaving 9: Emerge");
    assert!(plays_node(&app, unit, nodes[&224]));
    assert_eq!(
        hold_bits(&app, unit) & 0x40_0008,
        0,
        "Emerge arms no hold bit"
    );
    // The unroot's handler alone, with every other input unchanged, re-picks Stand (`0x740cc5`).
    set_state(&mut app, MoveFlags::empty(), 0);
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::MoveEventCue::next());
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "the unroot re-picks Stand");
    assert!(plays_node(&app, unit, nodes[&0]));
    assert!(!plays_node(&app, unit, nodes[&224]), "Emerge cut");
}

/// Registers the aura-state kit's production systems and messages on the driver's test app.
fn aura_kit_messages(app: &mut App) {
    app.add_message::<crate::creature_anim::spell_visual::StateDoneKit>()
        .add_message::<crate::creature_anim::SpellKitFx>()
        .add_message::<crate::net::FieldChanged>()
        .add_message::<crate::aura_visual::AuraProc>()
        .add_message::<crate::creature_anim::ChainProcPlay>()
        .add_message::<crate::creature_anim::ChannelSpellLeft>()
        .add_message::<crate::entities::DisplaySwapped>()
        .add_message::<crate::creature_anim::SpellKitShake>()
        .add_message::<crate::weapon_trail::TrailArm>()
        .add_message::<crate::creature_anim::SpellEffectClear>()
        .add_message::<crate::creature_anim::KitEffectClear>()
        .add_message::<crate::creature_anim::UnitEffectClear>()
        .add_message::<crate::creature_anim::SpellKitSound>()
        .add_message::<crate::creature_anim::AnimKitEffectAdd>()
        .add_message::<crate::aura_visual::BodyProcPlay>()
        .init_resource::<crate::net::GuidIndex>();
    app.add_systems(
        Update,
        (
            crate::creature_anim::spell_visual::arm_aura_state_fx,
            crate::creature_anim::spell_visual::apply_anim_kit_effects,
        )
            .chain()
            .before(drive_animations),
    );
}

/// The state-kit effect lives for its aura's life: armed by the applied core's state-kit play,
/// resolved by the driver into the body's anim, and dropped by the spell-keyed clear when the
/// aura leaves.
#[test]
fn a_state_kits_anim_holds_for_its_aura_and_drops_at_removal() {
    use benilla_formats::{
        SpellCatalog, SpellDisplay, SpellVisualCatalog, VisualKit, VisualStages,
    };
    use std::collections::HashMap;

    const SPELL: u32 = 6902;
    const VISUAL: u32 = 517;
    const STATE_KIT: u32 = 586;
    const STUN: u16 = 14;

    let mut app = app();
    aura_kit_messages(&mut app);
    app.insert_resource(crate::creature_anim::SpellVisuals(
        SpellVisualCatalog::from_tables(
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
                    anim_id: Some(STUN),
                    ..Default::default()
                },
            )]),
        ),
    ));
    app.insert_resource(crate::ui_action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            SPELL,
            SpellDisplay {
                visual: VISUAL,
                ..Default::default()
            },
        )])),
        ..crate::ui_action::Spells::empty_for_tests()
    });

    let (unit, _) = spawn_mortal(&mut app, false, 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "no aura: Stand");
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::unit_auras::UnitAuras::of(0, &[(0, SPELL, 1)]));
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(STUN),
        "the state kit's Stun holds from its arm frame"
    );
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(STUN),
        "the state kit's Stun holds"
    );
    let effects = app
        .world()
        .entity(unit)
        .get::<crate::creature_anim::AnimKitEffects>()
        .unwrap();
    assert_eq!(effects.0.len(), 1);
    assert_eq!(effects.0[0].anim.anim_id, STUN);
    assert_ne!(
        effects.0[0].flags & crate::creature_anim::anim_kit_flag::STATE_STAGE,
        0
    );

    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "the aura's end stands it");
    assert!(
        app.world()
            .entity(unit)
            .get::<crate::creature_anim::AnimKitEffects>()
            .unwrap()
            .0
            .is_empty(),
        "the spell-keyed clear drops the effect"
    );
}

/// `0x73b2b9`/`0x73b39d`: a state play whose kit anim already plays on the torso as the spell's
/// cast kit anim takes the channel-hold branch: the effect is still added once and the base is
/// not re-picked. Without the match the add-edge recompute is sent (`0x73b34b`).
#[test]
fn the_channel_hold_adds_the_state_effect_once_and_skips_the_recompute() {
    use benilla_formats::{
        SpellCatalog, SpellDisplay, SpellVisualCatalog, VisualKit, VisualStages,
    };
    use std::collections::HashMap;

    const SPELL: u32 = 6903;
    const VISUAL: u32 = 518;
    const CAST_KIT: u32 = 587;
    const STATE_KIT: u32 = 588;
    const ANIM: u16 = 14;

    let mut app = app();
    aura_kit_messages(&mut app);
    app.insert_resource(crate::creature_anim::SpellVisuals(
        SpellVisualCatalog::from_tables(
            HashMap::from([(
                VISUAL,
                VisualStages {
                    cast: CAST_KIT,
                    state: STATE_KIT,
                    ..Default::default()
                },
            )]),
            HashMap::from([
                (
                    CAST_KIT,
                    VisualKit {
                        id: CAST_KIT,
                        anim_id: Some(ANIM),
                        ..Default::default()
                    },
                ),
                (
                    STATE_KIT,
                    VisualKit {
                        id: STATE_KIT,
                        anim_id: Some(ANIM),
                        ..Default::default()
                    },
                ),
            ]),
        ),
    ));
    app.insert_resource(crate::ui_action::Spells {
        catalog: SpellCatalog::from_displays(HashMap::from([(
            SPELL,
            SpellDisplay {
                visual: VISUAL,
                ..Default::default()
            },
        )])),
        ..crate::ui_action::Spells::empty_for_tests()
    });

    let (held, _) = spawn_mortal(&mut app, false, 0);
    let (idle, _) = spawn_mortal(&mut app, false, 0);
    app.update();
    // Put ANIM on the held unit's torso while idle stays on Stand.
    app.world_mut().entity_mut(held).insert(state_kit(ANIM, 0));
    app.update();
    assert_eq!(gait_of(&app, held), Some(ANIM));
    assert_eq!(gait_of(&app, idle), Some(0));
    end_kit(&mut app, held);
    for unit in [held, idle] {
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::unit_auras::UnitAuras::of(0, &[(0, SPELL, 1)]));
    }
    app.update();

    for unit in [held, idle] {
        let effects = app
            .world()
            .entity(unit)
            .get::<crate::creature_anim::AnimKitEffects>()
            .unwrap();
        assert_eq!(effects.0.len(), 1, "one effect, not two or none");
        assert_eq!(effects.0[0].anim.anim_id, ANIM);
    }
    let recomputes: Vec<(Entity, u16)> = app
        .world_mut()
        .resource_mut::<Messages<super::super::BaseAnimRecompute>>()
        .drain()
        .map(|r| (r.entity, r.anim_id))
        .collect();
    assert!(
        recomputes.iter().all(|&(e, _)| e == idle),
        "the channel hold skips the recompute; the idle unit takes it: {recomputes:?}"
    );
    assert_eq!(recomputes.iter().filter(|&&(e, _)| e == idle).count(), 1);
    assert_eq!(gait_of(&app, held), Some(ANIM));
}

/// An aura spell for the state-kit pins: its state kit's id, anim and kit flags, the auras of its
/// three effect slots, and the anim of its cast kit if it has one.
struct PinSpell {
    spell: u32,
    kit: u32,
    anim: Option<u16>,
    kit_flags: u32,
    auras: [u32; 3],
    cast_anim: Option<u16>,
    priority: i32,
}

impl PinSpell {
    fn state(spell: u32, kit: u32, anim: u16) -> Self {
        Self {
            spell,
            kit,
            anim: Some(anim),
            kit_flags: 0,
            auras: [0; 3],
            cast_anim: None,
            priority: 0,
        }
    }

    /// A state kit whose `AnimID` is `-1`: the mount arms' `>= 0` test skips it (`0x724ac8`,
    /// `0x71e9e8`).
    fn state_without_anim(spell: u32, kit: u32) -> Self {
        Self {
            anim: None,
            ..Self::state(spell, kit, 0)
        }
    }
}

/// The driver's app with the aura state-kit systems and `spells`' visual and spell rows.
fn pin_state_kit_app(spells: &[PinSpell]) -> App {
    use benilla_formats::{
        SpellCatalog, SpellDisplay, SpellVisualCatalog, VisualKit, VisualStages,
    };
    use std::collections::HashMap;
    let mut app = app();
    aura_kit_messages(&mut app);
    let (mut stages, mut kits, mut displays) = (HashMap::new(), HashMap::new(), HashMap::new());
    for s in spells {
        let visual = s.spell;
        let cast = s.cast_anim.map_or(0, |anim| {
            let id = s.kit + 1;
            kits.insert(
                id,
                VisualKit {
                    id,
                    anim_id: Some(anim),
                    ..Default::default()
                },
            );
            id
        });
        stages.insert(
            visual,
            VisualStages {
                cast,
                state: s.kit,
                ..Default::default()
            },
        );
        kits.insert(
            s.kit,
            VisualKit {
                id: s.kit,
                anim_id: s.anim,
                flags: s.kit_flags,
                ..Default::default()
            },
        );
        displays.insert(
            s.spell,
            SpellDisplay {
                visual,
                effect_apply_aura: s.auras,
                priority: s.priority,
                ..Default::default()
            },
        );
    }
    app.insert_resource(crate::creature_anim::SpellVisuals(
        SpellVisualCatalog::from_tables(stages, kits),
    ));
    app.insert_resource(crate::ui_action::Spells {
        catalog: SpellCatalog::from_displays(displays),
        ..crate::ui_action::Spells::empty_for_tests()
    });
    app
}

fn pin_effects(app: &App, unit: Entity) -> Vec<super::super::AnimKitEffect> {
    app.world()
        .entity(unit)
        .get::<super::super::AnimKitEffects>()
        .map_or_else(Vec::new, |e| e.0.clone())
}

/// A stun's state kit and Parachute's (37897, kit 8582, anim 40) on one unit: each anim holds the
/// body for its aura's life, the newer aura's effect is linked at the head and wins (`0x6f76c0`,
/// `0x71e400`), and its removal hands the body back to the older one (`0x743b40`).
#[test]
fn state_kit_anims_hold_while_their_auras_live_newest_first() {
    const STUN: u32 = 7922;
    const PARACHUTE: u32 = 37897;
    let mut app = pin_state_kit_app(&[
        PinSpell::state(STUN, 586, 14),
        PinSpell::state(PARACHUTE, 8582, 40),
    ]);
    let (unit, nodes) = spawn_mortal(&mut app, false, 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0));
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[STUN]);
    app.update();
    app.update();
    assert_eq!(gait_of(&app, unit), Some(14), "the stun's state kit anim");
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[STUN, PARACHUTE]);
    app.update();
    app.update();
    assert_eq!(gait_of(&app, unit), Some(40), "the newer aura's Fall wins");
    let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
    assert!(player.is_playing_animation(nodes[&40]));
    for _ in 0..3 {
        app.update();
    }
    assert_eq!(gait_of(&app, unit), Some(40), "held while the aura lives");
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[STUN]);
    app.update();
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(14),
        "Parachute's removal returns the stun"
    );
    assert_eq!(
        pin_effects(&app, unit)
            .iter()
            .map(|e| e.spell_id)
            .collect::<Vec<_>>(),
        vec![STUN]
    );
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
    app.update();
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "no aura left: Stand");
}

/// A spell with a mount aura (78) in its third effect slot gives its state kit's effect `0x800000`
/// (`0x74544c`), which the override passes over (`0x71e423`) to the older stun beneath it.
#[test]
fn a_mount_auras_state_kit_anim_is_passed_over_by_the_body_override() {
    const STUN: u32 = 7922;
    const MOUNT: u32 = 458;
    let mut mount = PinSpell::state(MOUNT, 1, 193);
    mount.auras = [0, 0, benilla_formats::SPELL_AURA_MOUNTED];
    let mut app = pin_state_kit_app(&[PinSpell::state(STUN, 586, 14), mount]);
    let (unit, _) = spawn_mortal(&mut app, false, 0);
    app.update();
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[STUN]);
    app.update();
    app.update();
    assert_eq!(gait_of(&app, unit), Some(14));
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[STUN, MOUNT]);
    app.update();
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(14),
        "the mount aura's anim is skipped"
    );
    assert_eq!(pin_effects(&app, unit).len(), 2, "but its effect is listed");
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[MOUNT]);
    app.update();
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(0),
        "the mount aura alone overrides nothing"
    );
}

/// Kit flags `0x4` or `0x8` give the effect `0x1000000` (`0x7453b5`), so the override plays the
/// kit's own id (`0x71e4e1`); any other kit's anim resolves through the unit's tier (`0x7176f0`).
#[test]
fn a_raw_flagged_state_kit_keeps_its_id_and_another_resolves_through_the_tier() {
    use benilla_formats::kit_flag;
    const SPELL: u32 = 7922;
    let row = |behavior: u16, tier: u8| AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior,
        tier,
    };
    for (kit_flags, want) in [
        (kit_flag::RAW_ANIM, 14u16),
        (kit_flag::NO_TIER_RESOLVE, 14),
        (kit_flag::NO_SPECIAL_REMAP, 193),
        (0, 193),
    ] {
        let mut stun = PinSpell::state(SPELL, 586, 14);
        stun.kit_flags = kit_flags;
        let mut app = pin_state_kit_app(&[stun]);
        let (unit, nodes) = spawn_mortal(&mut app, false, 1);
        // 193 is 14's row on tier 1.
        app.insert_resource(AnimData(AnimDataCatalog::from_rows([
            (0, row(0, 0)),
            (1, row(1, 0)),
            (14, row(14, 0)),
            (193, row(14, 1)),
        ])));
        app.update();
        crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[SPELL]);
        app.update();
        app.update();
        assert_eq!(gait_of(&app, unit), Some(want), "kit flags {kit_flags:#x}");
        let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
        assert!(
            player.is_playing_animation(nodes[&want]),
            "kit flags {kit_flags:#x}"
        );
    }
}

/// The channel hold (`0x73b298`): a state play while the spell's cast kit anim plays on the torso
/// skips the first add (`0x73b2b9`) and adds the effect in the hold branch (`0x73b3fa`), once, behind
/// its re-pick (`0x73b34b`).
#[test]
fn a_channel_held_state_play_adds_its_effect_once() {
    const STUN: u32 = 7922;
    const CHANNEL: u32 = 75497;
    let mut channel = PinSpell::state(CHANNEL, 14667, 40);
    channel.cast_anim = Some(14);
    let mut app = pin_state_kit_app(&[PinSpell::state(STUN, 586, 14), channel]);
    let (unit, _) = spawn_mortal(&mut app, false, 0);
    app.update();
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[STUN]);
    app.update();
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(14),
        "the cast kit's anim on the torso"
    );
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[STUN, CHANNEL]);
    app.update();
    app.update();
    let spells: Vec<u32> = pin_effects(&app, unit).iter().map(|e| e.spell_id).collect();
    assert_eq!(
        spells,
        vec![CHANNEL, STUN],
        "the held play's effect, once, at the head"
    );
    assert_eq!(gait_of(&app, unit), Some(14), "re-picked ahead of it");
    let always = super::super::RepickBy {
        stand: false,
        always: true,
        enter: false,
    };
    always.stamp_at(app.world_mut(), unit, u64::MAX);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(40), "the next pick reads it");
}

/// A state play re-picks the base only when the torso plays another anim (`0x73b326`): a kit
/// whose anim is already on the torso adds its effect and sends no recompute.
#[test]
fn a_state_play_re_picks_the_base_only_when_the_torso_differs() {
    const STUN: u32 = 7922;
    const SAME: u32 = 7923;
    const OTHER: u32 = 37897;
    let mut app = pin_state_kit_app(&[
        PinSpell::state(STUN, 586, 14),
        PinSpell::state(SAME, 587, 14),
        PinSpell::state(OTHER, 8582, 40),
    ]);
    let (unit, _) = spawn_mortal(&mut app, false, 0);
    app.update();
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[STUN]);
    app.update();
    app.update();
    assert_eq!(gait_of(&app, unit), Some(14));
    let recomputes = |app: &mut App| -> Vec<u16> {
        app.world_mut()
            .resource_mut::<Messages<super::super::BaseAnimRecompute>>()
            .drain()
            .filter(|r| r.entity == unit)
            .map(|r| r.anim_id)
            .collect()
    };
    recomputes(&mut app);
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[STUN, SAME]);
    app.update();
    assert_eq!(
        recomputes(&mut app),
        Vec::<u16>::new(),
        "14 already on the torso"
    );
    assert_eq!(
        pin_effects(&app, unit).len(),
        2,
        "the effect is added all the same"
    );
    crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[STUN, SAME, OTHER]);
    app.update();
    assert_eq!(recomputes(&mut app), vec![40], "the torso plays 14, not 40");
}

/// CryptLord's submerge rows on real clip assets: Stand and Submerged (202) loop, Submerge (201),
/// optionally Birth (127) and Emerge (224) play once; standing (stand state 0).
fn spawn_submerger(
    app: &mut App,
    has_birth: bool,
    has_emerge: bool,
) -> (Entity, std::collections::HashMap<u16, AnimationNodeIndex>) {
    let mut rows: Vec<(u16, f32, bool)> =
        vec![(0, 4.0, true), (201, 2.367, false), (202, 2.0, true)];
    if has_birth {
        rows.push((127, 1.0, false));
    }
    if has_emerge {
        rows.push((224, 2.433, false));
    }
    spawn_timed(app, &rows)
}

/// A living unit with these `(anim, seconds, looping)` clips on a real graph, so they play out.
fn spawn_timed(
    app: &mut App,
    rows: &[(u16, f32, bool)],
) -> (Entity, std::collections::HashMap<u16, AnimationNodeIndex>) {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    app.insert_resource(death_catalog());
    let handles: Vec<_> = rows
        .iter()
        .map(|&(_, d, _)| {
            let mut c = AnimationClip::default();
            c.set_duration(d);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut animation_lookup = vec![0xffff; 512];
    let clips = rows
        .iter()
        .zip(&nodes)
        .enumerate()
        .map(|(i, (&(id, duration, looping), &node))| {
            animation_lookup[id as usize] = i as u16;
            AnimClip {
                node,
                duration,
                blend_time: 0.0,
                ..clip(id, 0, looping)
            }
        })
        .collect();
    let anims = ModelAnimations {
        graph: graph_handle.clone(),
        clips,
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup,
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            anims,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            crate::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_BYTES_1, 0),
            ])),
        ))
        .id();
    let by_id = rows.iter().map(|r| r.0).zip(nodes).collect();
    (unit, by_id)
}

/// `0x73f060`'s transitions from a standing unit: entering stand state 9 plays Submerge (201),
/// holding picks Submerged (202) from the stored state (`0x73acf1`), and leaving for 0 plays
/// Birth (127) when the model owns it, else Emerge (224) (`0x73f17a`-`0x73f199`), then Stand.
#[test]
fn the_submerge_stage_follows_stand_state_9_in_and_out() {
    for (has_birth, has_emerge, out) in
        [(true, true, 127u16), (false, true, 224), (true, false, 127)]
    {
        let mut app = app();
        let (unit, nodes) = spawn_submerger(&mut app, has_birth, has_emerge);
        let playing = |app: &App, id: u16| {
            app.world()
                .entity(unit)
                .get::<AnimationPlayer>()
                .unwrap()
                .is_playing_animation(nodes[&id])
        };
        app.update();
        assert_eq!(gait_of(&app, unit), Some(0), "standing");
        set_stand_state(&mut app, unit, 9);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(201), "entering 9");
        assert!(playing(&app, 201));
        advance(&mut app, 2500);
        app.update();
        assert!(playing(&app, 202), "holding 9");
        advance(&mut app, 2500);
        app.update();
        assert!(playing(&app, 202), "still holding 9");
        assert!(!playing(&app, 201) && !playing(&app, 0));
        set_stand_state(&mut app, unit, 0);
        app.update();
        assert_eq!(
            gait_of(&app, unit),
            Some(out),
            "leaving 9, emerge {has_emerge}"
        );
        assert!(playing(&app, out));
        advance(&mut app, 2500);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(0), "standing again");
    }
}

/// Leaving stand state 9 for a state other than 0 or 7 runs the chooser while the stored state is
/// still 9 (`0x73f1a0` before `0x73f1be`), so `0x71dff0` picks Emerge (224) when the model owns it,
/// else Birth (127) (`0x71e036`-`0x71e058`).
#[test]
fn leaving_stand_state_9_for_another_pose_picks_emerge_then_birth() {
    for (has_emerge, want) in [(true, 224u16), (false, 127)] {
        let mut app = app();
        let (unit, nodes) = spawn_submerge_unit(&mut app, true, has_emerge, 9);
        let playing = |app: &App, id: u16| {
            app.world()
                .entity(unit)
                .get::<AnimationPlayer>()
                .unwrap()
                .is_playing_animation(nodes[&id])
        };
        app.update();
        assert_eq!(gait_of(&app, unit), Some(201), "submerge");
        advance(&mut app, 2500);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(202), "submerged");
        set_stand_state(&mut app, unit, 2);
        app.update();
        assert_eq!(
            gait_of(&app, unit),
            Some(want),
            "leaving 9 into another state, emerge {has_emerge}"
        );
        assert!(playing(&app, want));
        assert_eq!(
            app.world()
                .entity(unit)
                .get::<AnimDriver>()
                .unwrap()
                .anim_stand_state,
            2,
            "the new state is stored after the pick"
        );
    }
}

/// A held Birth (`0x8`, set by the arm at `0x7380ad`) makes the submerge stage claim every pick
/// with no id (`0x71dffc`), so a movement event mid-clip re-picks nothing; its end clears the bit
/// and re-picks (`0x73b971`).
#[test]
fn a_held_birth_survives_a_re_pick_event_until_its_end_re_picks() {
    let mut app = app();
    let (unit, nodes) = spawn_submerger(&mut app, true, true);
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::FreshSpawn);
    let playing = |app: &App, id: u16| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .is_playing_animation(nodes[&id])
    };
    app.update();
    assert_eq!(gait_of(&app, unit), Some(127), "streamed in on Birth");
    assert!(playing(&app, 127));
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        ..Default::default()
    });
    advance(&mut app, 200);
    assert_eq!(
        gait_of(&app, unit),
        Some(127),
        "the move event re-picks nothing"
    );
    assert!(playing(&app, 127));
    advance(&mut app, 1000);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(4), "the end re-picks the walk");
    assert!(!playing(&app, 127));
}

/// A held Submerge (`0x400000`, `0x7380e7`) survives a re-pick event and a stand change out of 9
/// (`0x73f1a0`, claimed at `0x71dffc`), and its end plays Submerged (202) directly (`0x73b934`)
/// whatever the movement and the stand state, where a re-pick would walk.
#[test]
fn a_held_submerge_survives_a_re_pick_event_and_its_end_plays_submerged() {
    let mut app = app();
    let (unit, nodes) = spawn_submerger(&mut app, false, true);
    let playing = |app: &App, id: u16| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .is_playing_animation(nodes[&id])
    };
    app.update();
    set_stand_state(&mut app, unit, 9);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(201));
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        stand_state: 9,
        ..Default::default()
    });
    advance(&mut app, 500);
    assert_eq!(
        gait_of(&app, unit),
        Some(201),
        "the move event re-picks nothing"
    );
    assert!(playing(&app, 201));
    set_stand_state(&mut app, unit, 2);
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        stand_state: 2,
        ..Default::default()
    });
    advance(&mut app, 200);
    assert_eq!(
        gait_of(&app, unit),
        Some(201),
        "the stand change's re-pick is claimed"
    );
    assert!(playing(&app, 201));
    advance(&mut app, 1800);
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(202),
        "the end plays Submerged out of stand state 9"
    );
    assert!(playing(&app, 202));
    advance(&mut app, 500);
    assert_eq!(gait_of(&app, unit), Some(202), "no event, no pick");
}

/// Emerge (224) sets no hold bit (`0x737ef0` sets bits for behaviours 127 and 201 only): with no
/// event it plays on, since nothing re-runs the chooser between events, and the first event
/// re-picks over it (`0x73ac30` from the move event, `0x73edf1`).
#[test]
fn an_emerge_plays_on_between_events_and_the_next_event_re_picks_over_it() {
    let mut app = app();
    let (unit, nodes) = spawn_submerger(&mut app, false, true);
    let playing = |app: &App, id: u16| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .is_playing_animation(nodes[&id])
    };
    app.update();
    set_stand_state(&mut app, unit, 9);
    app.update();
    advance(&mut app, 2500);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(202));
    set_stand_state(&mut app, unit, 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(224), "leaving: Emerge");
    for _ in 0..5 {
        advance(&mut app, 100);
        assert_eq!(gait_of(&app, unit), Some(224), "no event, no pick");
        assert!(playing(&app, 224));
    }
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        ..Default::default()
    });
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(4),
        "the move event re-picks the walk"
    );
}

/// A base arm over a held Birth interrupts it: the bit clears with no re-pick (`0x73be5d`), so
/// the next event picks normally.
#[test]
fn an_arm_over_a_held_birth_clears_its_bit() {
    let mut app = app();
    let (unit, _) = spawn_submerger(&mut app, true, true);
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::FreshSpawn);
    let bits = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .arm
            .bits()
    };
    assert_eq!(bits(&app), 0x40, "seeded with 0x40 (0x73f882)");
    app.update();
    assert_eq!(bits(&app), 0x40 | 0x8, "Birth sets 0x8");
    set_stand_state(&mut app, unit, 9);
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(201),
        "the stand edge plays Submerge directly"
    );
    assert_eq!(
        bits(&app),
        0x40 | 0x40_0000,
        "the arm cleared 0x8; Submerge sets 0x400000"
    );
}

/// `0x73f088`-`0x73f0ba`: an observed unit with a drawn weapon stows it for any stand state but 0
/// or 2; the local player's posture path owns its own.
#[test]
fn an_observed_unit_stows_a_drawn_weapon_for_a_posed_stand_state() {
    let store = |stand: u32, sheath: u32| {
        crate::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_BYTES_1, stand),
            (benilla_protocol::field::FIELD_UNIT_BYTES_2, sheath),
        ]))
    };
    let sheath = |app: &App, unit: Entity| {
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .sheath_state()
    };
    // An observed unit sitting (1) with a drawn weapon stows it. A knockdown holds the base lock so
    // no play follows in the same frame: the play's remote reconcile would re-apply the server's
    // sheath byte (`0x738405`-`0x738420`).
    let row = |behavior: u16| AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior,
        tier: 0,
    };
    let mut sitting = app();
    let catalog = AnimData(AnimDataCatalog::from_rows([(0, row(0)), (121, row(121))]));
    let (unit, _) = spawn_on_clips(&mut sitting, catalog, &[(0, true), (121, false)]);
    sitting.world_mut().entity_mut(unit).insert(store(0, 1));
    sitting.update();
    assert_eq!(sheath(&sitting, unit), Some(1), "drawn while standing");
    sitting.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 121,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    sitting.update();
    sitting.world_mut().entity_mut(unit).insert(store(1, 1));
    sitting.update();
    assert_eq!(sheath(&sitting, unit), Some(0), "a sit stows the weapon");

    // The chair (2) is exempt.
    let mut chair = app();
    let (unit, _) = spawn_anim_probe(&mut chair, 0);
    chair.world_mut().entity_mut(unit).insert(store(0, 1));
    chair.update();
    chair.world_mut().entity_mut(unit).insert(store(2, 1));
    chair.update();
    assert_eq!(sheath(&chair, unit), Some(1), "stand state 2 keeps it");

    // The local player's posture path owns its own stow.
    let mut self_app = app();
    let (unit, _) = spawn_anim_probe(&mut self_app, 0);
    self_app
        .world_mut()
        .entity_mut(unit)
        .insert((store(0, 1), crate::net::SelfPlayer));
    self_app.update();
    self_app.world_mut().entity_mut(unit).insert(store(1, 1));
    self_app.update();
    assert_eq!(
        sheath(&self_app, unit),
        Some(1),
        "the self player's posture path stows its own"
    );
}

/// `0x73f0ba` stows through the setter `0x736d30`: a creature whose template type flags carry
/// `0x10000000` refuses the state change with no-send 0 (`0x736dd4`-`0x736deb`) and keeps its
/// weapon drawn when it sits.
#[test]
fn a_never_sheathe_creature_keeps_its_weapon_when_it_sits() {
    use crate::names::{type_flags::NEVER_SHEATHE, CreatureRecord};
    const OBJECT_FIELD_ENTRY: u16 = 3;
    const ENTRY: u32 = 3870;
    let store = |stand: u32| {
        crate::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_BYTES_1, stand),
            (benilla_protocol::field::FIELD_UNIT_BYTES_2, 1),
            (OBJECT_FIELD_ENTRY, ENTRY),
        ]))
    };
    let row = |behavior: u16| AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior,
        tier: 0,
    };
    let mut app = app();
    app.world_mut()
        .resource_mut::<crate::names::NameCache>()
        .insert_creature(
            ENTRY,
            Some(CreatureRecord {
                type_flags: NEVER_SHEATHE,
                ..Default::default()
            }),
        );
    let catalog = AnimData(AnimDataCatalog::from_rows([(0, row(0)), (121, row(121))]));
    let (unit, _) = spawn_on_clips(&mut app, catalog, &[(0, true), (121, false)]);
    app.world_mut().entity_mut(unit).insert(store(0));
    app.update();
    let sheath = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .sheath_state()
    };
    assert_eq!(sheath(&app), Some(1), "drawn while standing");
    // The knockdown holds the base lock so no play's remote reconcile re-applies the byte.
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 121,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    app.world_mut().entity_mut(unit).insert(store(1));
    app.update();
    assert_eq!(
        sheath(&app),
        Some(1),
        "the flagged creature keeps its weapon when it sits"
    );
}

/// A change of our own sheath byte applies only over the state it changed from (`0x737ae9`), so the
/// server's echo of an older ask does not undo a newer third state; another unit takes every change.
#[test]
fn an_echo_of_an_older_sheath_ask_leaves_our_newer_one_alone() {
    let store = |sheath: u32| {
        crate::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_BYTES_2, sheath),
        ]))
    };
    let row = AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior: 0,
        tier: 0,
    };
    // Ours holds its newer state through the echo of the first ask; another unit takes the byte.
    for (ours, want) in [(true, 2), (false, 1)] {
        let mut app = app();
        let catalog = AnimData(AnimDataCatalog::from_rows([(0, row)]));
        let (unit, _) = spawn_on_clips(&mut app, catalog, &[(0, true)]);
        app.world_mut().entity_mut(unit).insert(store(0));
        if ours {
            app.world_mut()
                .entity_mut(unit)
                .insert(crate::net::SelfPlayer);
        }
        app.update();
        let ask = |app: &mut App, state| {
            app.world_mut().write_message(SheathRequest {
                entity: unit,
                state,
            });
            app.update();
        };
        let sheath = |app: &App| app.world().get::<AnimDriver>(unit).unwrap().sheath_state();
        if ours {
            ask(&mut app, 1);
            ask(&mut app, 2);
            assert_eq!(sheath(&app), Some(2));
        }
        app.world_mut().entity_mut(unit).insert(store(1));
        app.update();
        assert_eq!(sheath(&app), Some(want), "ours {ours}");
        // The last ask's echo, then a change of the server's own, which holds nothing back.
        for byte in [2, 0] {
            app.world_mut().entity_mut(unit).insert(store(byte));
            app.update();
            assert_eq!(sheath(&app), Some(byte as u8), "ours {ours}");
        }
    }
}

/// The setter `0x736d30`'s `0x10000000` refusal (`0x736dd4`-`0x736deb`) is the setter's own, so
/// every no-send-0 request is refused for a creature whose template carries the flag, not only the
/// stand-state stow `0x73f0ba`: a weapon-effect stow (`0x73a728`, `0x73a7aa`), a ranged redraw
/// (`0x73b181`) and a swing's draw (`0x7568f6`).
#[test]
fn a_never_sheathe_creature_refuses_sheath_requests() {
    use crate::names::{type_flags::NEVER_SHEATHE, CreatureRecord};
    const OBJECT_FIELD_ENTRY: u16 = 3;
    const ENTRY: u32 = 3870;
    let store = |sheath: u32| {
        crate::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_BYTES_2, sheath),
            (OBJECT_FIELD_ENTRY, ENTRY),
        ]))
    };
    let row = |behavior: u16| AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior,
        tier: 0,
    };
    for (flagged, start, requested) in
        [(true, 1u8, 0u8), (true, 0, 1), (false, 1, 0), (false, 0, 1)]
    {
        let mut app = app();
        if flagged {
            app.world_mut()
                .resource_mut::<crate::names::NameCache>()
                .insert_creature(
                    ENTRY,
                    Some(CreatureRecord {
                        type_flags: NEVER_SHEATHE,
                        ..Default::default()
                    }),
                );
        }
        let catalog = AnimData(AnimDataCatalog::from_rows([(0, row(0)), (121, row(121))]));
        let (unit, _) = spawn_on_clips(&mut app, catalog, &[(0, true), (121, false)]);
        app.world_mut()
            .entity_mut(unit)
            .insert(store(u32::from(start)));
        app.update();
        let sheath = |app: &App| {
            app.world()
                .entity(unit)
                .get::<AnimDriver>()
                .unwrap()
                .sheath_state()
        };
        assert_eq!(sheath(&app), Some(start), "the server byte sets the state");
        app.world_mut().write_message(SheathRequest {
            entity: unit,
            state: requested,
        });
        app.update();
        let want = if flagged { start } else { requested };
        assert_eq!(
            sheath(&app),
            Some(want),
            "flagged {flagged}: request {start} -> {requested}"
        );
    }
}

/// The sheath reconcile inside every play routes its forced snap through the setter
/// (`0x738180`, its no-send-0 calls `0x738216`-`0x738420`), whose `0x10000000` refusal
/// (`0x736dd4`-`0x736deb`) keeps a flagged creature drawn when a clip's `WeaponFlags` `&4` stows.
#[test]
fn a_never_sheathe_creature_refuses_a_play_forced_stow() {
    use crate::names::{type_flags::NEVER_SHEATHE, CreatureRecord};
    const OBJECT_FIELD_ENTRY: u16 = 3;
    const ENTRY: u32 = 3870;
    for flagged in [true, false] {
        let mut app = app();
        if flagged {
            app.world_mut()
                .resource_mut::<crate::names::NameCache>()
                .insert_creature(
                    ENTRY,
                    Some(CreatureRecord {
                        type_flags: NEVER_SHEATHE,
                        ..Default::default()
                    }),
                );
        }
        let unit = app
            .world_mut()
            .spawn((
                caster_model(),
                AnimationPlayer::default(),
                AnimationTransitions::new(),
                AnimDriver::default(),
                Engaged(0),
                Wielded {
                    main: Some((2, 0xa)), // a staff
                    off: None,
                    ranged: None,
                    main_sheath: 2,
                    off_sheath: 0,
                    ..Default::default()
                },
                crate::net::ObjectStore(ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_BYTES_2, 1),
                    (OBJECT_FIELD_ENTRY, ENTRY),
                ])),
            ))
            .id();
        let sheath = |app: &App| {
            app.world()
                .entity(unit)
                .get::<AnimDriver>()
                .unwrap()
                .sheath_state()
        };
        app.update();
        assert_eq!(sheath(&app), Some(1), "drawn while standing");
        // ReadySpellDirected (51) carries WeaponFlags `&4`: the play's reconcile force-stows.
        starts(
            &mut app,
            unit,
            CastHold {
                ranged: false,
                start_anim: None,
                seq: 0,
                play: Default::default(),
                anim_id: 51,
                spell_id: 20793,
            },
        );
        app.update();
        let want = if flagged { 1 } else { 0 };
        assert_eq!(
            sheath(&app),
            Some(want),
            "flagged {flagged}: the clip's `&4` force-stow"
        );
    }
}

/// The bone keeps the id asked for (`0x832d6e`-`0x832d75`), which the override and the play compare
/// (`0x82673c`, `0x71e4d5`, `0x738000`), so a kit whose anim the model lacks starts its fallback once
/// and no base play starts it again, one for the torso (EmoteEat) neither.
#[test]
fn a_missing_kit_anim_runs_its_fallback_on_through_every_base_play() {
    for event in ["swing", "torso", "special", "stand_state"] {
        let mut app = app();
        let (unit, nodes) = spawn_anim_probe(&mut app, 0);
        // Kit anim 126 is non-raw; the model lacks it, so it plays its Stand fallback.
        app.world_mut().entity_mut(unit).insert(state_kit(126, 0));
        app.update();
        assert_eq!(gait_of(&app, unit), Some(126));
        advance(&mut app, 500);
        let seek = |app: &App| {
            app.world()
                .entity(unit)
                .get::<AnimationPlayer>()
                .unwrap()
                .animation(nodes[&0])
                .unwrap()
                .seek_time()
        };
        let before = seek(&app);
        assert!(before > 0.2, "{event}: the fallback played ({before})");
        match event {
            "swing" => probe_swing(&mut app, unit, 1),
            "torso" => {
                app.world_mut().write_message(EmoteAnim {
                    entity: unit,
                    anim_id: 61,
                    seq: 1,
                    via_player: false,
                    play: Default::default(),
                });
            }
            "special" => {
                app.world_mut().entity_mut(unit).insert(MovementState {
                    flags: move_flags::FALLING | move_flags::FALLING_FAR,
                    ..Default::default()
                });
            }
            _ => set_stand_state(&mut app, unit, 9),
        }
        app.update();
        let after = seek(&app);
        assert!(
            after >= before,
            "{event}: the fallback runs on ({before} -> {after})"
        );
        if event == "torso" {
            assert_eq!(driver(&app, unit).overlay.map(|ov| ov.id), Some(61));
        }
    }
}

/// A creature for the override and stand-state edges: Stand, Stun (14, SpineLow node 20),
/// AttackUnarmed (16), Fall (40), EmoteEat (61, SpineLow node 21), Submerge (201), Submerged
/// (202), Birth (127) and Emerge (224), with the authored-id table `owns` reads.
fn spawn_anim_probe(
    app: &mut App,
    stand_state: u32,
) -> (Entity, std::collections::HashMap<u16, AnimationNodeIndex>) {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    app.insert_resource(death_catalog());
    let rows: Vec<(u16, f32, bool)> = vec![
        (0, 4.0, true),
        (14, 4.0, true),
        (16, 1.0, false),
        (40, 4.0, true),
        (61, 4.0, true),
        (127, 1.0, false),
        (201, 2.0, false),
        (202, 2.0, true),
        (224, 2.0, false),
    ];
    let handles: Vec<_> = rows
        .iter()
        .map(|&(_, d, _)| {
            let mut c = AnimationClip::default();
            c.set_duration(d);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut animation_lookup = vec![0xffff; 512];
    let clips = rows
        .iter()
        .zip(&nodes)
        .enumerate()
        .map(|(i, (&(id, duration, looping), &node))| {
            animation_lookup[id as usize] = i as u16;
            let mut c = AnimClip {
                node,
                duration,
                blend_time: 0.0,
                ..clip(id, 0, looping)
            };
            match id {
                14 => c.upper_node = Some(AnimationNodeIndex::new(20)),
                61 => c.upper_node = Some(AnimationNodeIndex::new(21)),
                _ => {}
            }
            c
        })
        .collect();
    let anims = ModelAnimations {
        graph: graph_handle.clone(),
        clips,
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup,
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            anims,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            crate::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_BYTES_1, stand_state),
            ])),
        ))
        .id();
    let by_id = rows.iter().map(|r| r.0).zip(nodes).collect();
    (unit, by_id)
}

fn probe_swing(app: &mut App, unit: Entity, seq: u64) {
    app.world_mut().write_message(SwingMessage {
        attacker: unit,
        victim: None,
        hit_info: 0x2,
        victim_state: 1,
        damage: 1,
        displayed: true,
        school: 1,
        seq,
    });
}

/// A live state-kit override replaces a submerge-stage pick: entering 9 plays the kit's anim
/// over Submerge (201), holding 9 keeps it over Submerged (202), and the chooser picks Submerged
/// again once the effect leaves (`0x7385c0` through `0x71e400` after `0x71dff0`). A unit already
/// playing 202 has the stage claim the kit's re-pick with no id (`0x71e08f`), which plays nothing
/// (`0x73ac62`), so 202 holds.
#[test]
fn a_live_state_kit_replaces_the_submerge_pick() {
    let playing = |app: &App, unit: Entity, node: AnimationNodeIndex| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .is_playing_animation(node)
    };
    // Entering 9 with the effect present from the first frame: the picked 201 becomes 14.
    {
        let mut app = app();
        let (unit, nodes) = spawn_anim_probe(&mut app, 0);
        app.world_mut().entity_mut(unit).insert(state_kit(14, 0));
        set_stand_state(&mut app, unit, 9);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(14), "the kit's Stun over 201");
        assert!(playing(&app, unit, nodes[&14]));
        assert!(!playing(&app, unit, nodes[&201]));
        app.update();
        assert_eq!(
            gait_of(&app, unit),
            Some(14),
            "held while 9 holds and the effect lives"
        );
        assert!(!playing(&app, unit, nodes[&202]));
        // The effect leaves: the chooser picks Submerged (202) from `0x73acf1`'s stored state.
        end_kit(&mut app, unit);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(202));
        assert!(playing(&app, unit, nodes[&202]));
    }

    // A unit already playing 202: the kit's re-pick is claimed with no id and plays nothing.
    let mut held = app();
    let (unit, nodes) = spawn_anim_probe(&mut held, 9);
    held.update();
    assert_eq!(gait_of(&held, unit), Some(201));
    advance(&mut held, 2100);
    held.update();
    assert_eq!(gait_of(&held, unit), Some(202), "holding 9");
    assert!(playing(&held, unit, nodes[&202]));
    held.world_mut().entity_mut(unit).insert(state_kit(14, 0));
    held.update();
    assert_eq!(
        gait_of(&held, unit),
        Some(202),
        "the claim with no id keeps 202"
    );
    assert!(playing(&held, unit, nodes[&202]));
    assert!(!playing(&held, unit, nodes[&14]));
}

/// A stand state arriving mid-swing acts at once (`0x73f060`, `0x73f112`): the swing is replaced
/// by Submerge (201) and the state is stored, so the next pick holds Submerged (202) instead of
/// skipping 201.
#[test]
fn stand_state_9_mid_swing_plays_submerge_201() {
    let mut app = app();
    let (unit, nodes) = spawn_anim_probe(&mut app, 0);
    app.update();
    probe_swing(&mut app, unit, 1);
    app.update();
    assert!(
        matches!(
            app.world().entity(unit).get::<AnimDriver>().unwrap().mode,
            super::super::select::Mode::Swing { .. }
        ),
        "the swing is playing"
    );
    set_stand_state(&mut app, unit, 9);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(201), "entering 9 mid-swing");
    let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
    assert!(player.is_playing_animation(nodes[&201]));
    assert!(!player.is_playing_animation(nodes[&16]));
    advance(&mut app, 2100);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(202), "then holds Submerged");
}

/// `0x7385c0` runs the attachment override on every base play, not only the Gait pick: a swing
/// under a live effect keeps the kit's anim (`0x71e400`), and so does a Special's entry; the
/// override copies the playing sequence and keeps its time (`0x71e4ce`-`0x71e4da`), looping with
/// its own sequence flag.
#[test]
fn a_live_override_keeps_the_body_through_a_swing_and_a_special() {
    let playing = |app: &App, unit: Entity, node: AnimationNodeIndex| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .is_playing_animation(node)
    };
    let seek = |app: &App, unit: Entity, node: AnimationNodeIndex| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(node)
            .unwrap()
            .seek_time()
    };
    let repeating = |app: &App, unit: Entity, node: AnimationNodeIndex| {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .animation(node)
            .unwrap()
            .repeat_mode()
            == bevy::animation::RepeatAnimation::Forever
    };
    let mut app = app();
    let (unit, nodes) = spawn_anim_probe(&mut app, 0);
    app.world_mut().entity_mut(unit).insert(state_kit(14, 0));
    app.update();
    assert_eq!(gait_of(&app, unit), Some(14));
    assert!(repeating(&app, unit, nodes[&14]), "the loop stays a loop");
    advance(&mut app, 500);
    let before_swing = seek(&app, unit, nodes[&14]);
    assert!(before_swing > 0.0, "the override advanced ({before_swing})");

    probe_swing(&mut app, unit, 1);
    app.update();
    assert_eq!(
        app.world().entity(unit).get::<AnimDriver>().unwrap().mode,
        super::super::select::Mode::Swing {
            id: 14,
            under: None,
        },
        "the override replaces the swing's id"
    );
    assert!(playing(&app, unit, nodes[&14]), "the base plays Stun");
    assert!(!playing(&app, unit, nodes[&16]), "not the swing");
    let after_swing = seek(&app, unit, nodes[&14]);
    assert!(
        after_swing > before_swing,
        "the swing kept the override's time ({before_swing} -> {after_swing})"
    );
    assert!(
        repeating(&app, unit, nodes[&14]),
        "not re-armed as a one-shot"
    );

    advance(&mut app, 500);
    let before_special = seek(&app, unit, nodes[&14]);
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FALLING | move_flags::FALLING_FAR,
        ..Default::default()
    });
    app.update();
    assert!(playing(&app, unit, nodes[&14]), "the Special entry is Stun");
    assert!(!playing(&app, unit, nodes[&40]), "not Fall");
    let after_special = seek(&app, unit, nodes[&14]);
    assert!(
        after_special > before_special,
        "the Special entry kept the override's time ({before_special} -> {after_special})"
    );
    assert!(
        repeating(&app, unit, nodes[&14]),
        "the Special entry kept the loop"
    );
}

/// The spell's clear (`0x743b40`) of an effect the base plays through re-picks it at once
/// (`0x73c1e7`, `0x73c20b`), a swing's play of the effect's anim too.
#[test]
fn a_swings_override_gives_way_as_the_effect_leaves() {
    let mut app = app();
    app.add_message::<super::super::AnimKitEffectAdd>()
        .add_message::<super::super::SpellEffectClear>()
        .add_message::<super::super::KitEffectClear>()
        .add_message::<super::super::UnitEffectClear>()
        .add_systems(
            Update,
            super::super::spell_visual::apply_anim_kit_effects.before(drive_animations),
        );
    let (unit, nodes) = spawn_anim_probe(&mut app, 0);
    app.world_mut().entity_mut(unit).insert(state_kit(14, 0));
    app.update();
    probe_swing(&mut app, unit, 1);
    app.update();
    assert!(matches!(
        app.world().entity(unit).get::<AnimDriver>().unwrap().mode,
        super::super::select::Mode::Swing { id: 14, .. }
    ));
    // The aura's spell-keyed clear (`0x743b40`) drops the effect.
    app.world_mut()
        .write_message(super::super::SpellEffectClear {
            entity: unit,
            spell_id: 1,
        });
    app.update();
    assert!(
        app.world()
            .entity(unit)
            .get::<super::super::AnimKitEffects>()
            .unwrap()
            .0
            .is_empty(),
        "the production clear drops the effect"
    );
    assert_eq!(gait_of(&app, unit), Some(0));
    assert!(plays_node(&app, unit, nodes[&0]));
}

/// A base play that first arms a looping override anim loops it instead of playing one pass as a
/// one-shot (`0x71e400` writes the anim onto the sequence, whose own loop flag decides).
#[test]
fn a_swing_that_first_arms_a_looping_override_loops_it() {
    let mut app = app();
    let (unit, nodes) = spawn_anim_probe(&mut app, 0);
    app.update();
    app.world_mut().entity_mut(unit).insert(state_kit(14, 0));
    probe_swing(&mut app, unit, 1);
    app.update();
    assert_eq!(
        app.world().entity(unit).get::<AnimDriver>().unwrap().mode,
        super::super::select::Mode::Swing {
            id: 14,
            under: None,
        }
    );
    let active = app
        .world()
        .entity(unit)
        .get::<AnimationPlayer>()
        .unwrap()
        .animation(nodes[&14])
        .expect("the override plays");
    assert_eq!(
        active.repeat_mode(),
        bevy::animation::RepeatAnimation::Forever,
        "the kit anim is a loop"
    );
}

/// A masked one-shot has a free torso (`0x71e52c`) and the override's anim takes a live one
/// (`0x71e528`-`0x71e58c`): EmoteEat's request, then the next one's Stun (14) on its SpineLow node.
#[test]
fn a_live_override_takes_a_live_torso() {
    let mut app = app();
    let (unit, _) = spawn_anim_probe(&mut app, 0);
    app.world_mut()
        .entity_mut(unit)
        .insert((state_kit(14, 0), crate::net::FacingStep(0.3)));
    app.update();
    assert_eq!(gait_of(&app, unit), Some(14));
    for (seq, want) in [(2, 61), (3, 14)] {
        app.world_mut().write_message(EmoteAnim {
            entity: unit,
            anim_id: 61,
            seq,
            via_player: false,
            play: Default::default(),
        });
        app.update();
        assert_eq!(driver(&app, unit).overlay.map(|ov| ov.id), Some(want));
    }
    let overlay = app
        .world()
        .entity(unit)
        .get::<AnimDriver>()
        .unwrap()
        .overlay
        .expect("a masked key-bone play");
    assert_eq!(
        overlay.node,
        AnimationNodeIndex::new(20),
        "Stun's SpineLow node, not EmoteEat's"
    );
    let player = app.world().entity(unit).get::<AnimationPlayer>().unwrap();
    assert!(player.is_playing_animation(overlay.node));
}

/// A mount aura's state-kit `AnimID` becomes the mounted rider's animation: 91 by default
/// (`0x73f660`), the kit's id on the add edge (`0x724820`) for every unit, resolved through the
/// rider model's fallbacks (`0x7385c0`), and reset to 91 for our own player only on removal
/// (`0x71e930`).
mod mount_anim {
    use super::*;

    const FIELD_MOUNTDISPLAYID: u16 = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
    const MOUNT_ANIM: u16 = 91;
    const KIT_ANIM: u16 = 193;
    const MOUNT_SPELL: u32 = 458;
    const MOUNT_KIT: u32 = 1;

    fn rider_model(anim: Option<u16>) -> ModelAnimations {
        let mut clips = vec![clip(0, 1, true), clip(MOUNT_ANIM, 2, true)];
        if let Some(anim) = anim {
            clips.push(clip(anim, 3, true));
        }
        ModelAnimations {
            graph: Handle::default(),
            clips,
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    /// A mount spell carrying a mount aura (78) in its third effect slot.
    fn mount_pin(anim: Option<u16>) -> PinSpell {
        let mut s = match anim {
            Some(anim) => PinSpell::state(MOUNT_SPELL, MOUNT_KIT, anim),
            None => PinSpell::state_without_anim(MOUNT_SPELL, MOUNT_KIT),
        };
        s.auras = [0, 0, benilla_formats::SPELL_AURA_MOUNTED];
        s
    }

    fn spawn_rider(
        app: &mut App,
        mount_display: u32,
        self_player: bool,
        model: ModelAnimations,
    ) -> Entity {
        let mut e = app.world_mut().spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            crate::net::ObjectStore(ObjectFields::from_pairs(&[(
                FIELD_MOUNTDISPLAYID,
                mount_display,
            )])),
            MovementState::default(),
        ));
        if self_player {
            e.insert(crate::net::SelfPlayer);
        }
        e.id()
    }

    fn set_mount(app: &mut App, unit: Entity, display: u32) {
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::net::ObjectStore(ObjectFields::from_pairs(&[(
                FIELD_MOUNTDISPLAYID,
                display,
            )])));
    }

    fn mount_anim_of(app: &App, unit: Entity) -> u16 {
        app.world()
            .entity(unit)
            .get::<crate::entities::mount::MountAnim>()
            .expect("a unit has its mount animation")
            .0
    }

    fn playing(app: &App, unit: Entity, node: u32) -> bool {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .is_playing_animation(AnimationNodeIndex::new(node as usize))
    }

    /// The aura lands while on foot; mounting then seats the rider on the kit's anim (`0x73d5d0`).
    #[test]
    fn a_mount_auras_state_kit_anim_seats_the_rider_on_mount_up() {
        let mut app = pin_state_kit_app(&[mount_pin(Some(KIT_ANIM))]);
        let unit = spawn_rider(&mut app, 0, false, rider_model(Some(KIT_ANIM)));
        app.update();
        assert_eq!(gait_of(&app, unit), Some(0), "standing, unmounted");

        crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[MOUNT_SPELL]);
        app.update();
        app.update();
        assert_eq!(
            mount_anim_of(&app, unit),
            KIT_ANIM,
            "the kit AnimID is stored for every unit on the add edge"
        );
        assert_eq!(gait_of(&app, unit), Some(0), "unmounted: no seat pose");

        set_mount(&mut app, unit, 2404);
        app.update();
        assert_eq!(
            gait_of(&app, unit),
            Some(KIT_ANIM),
            "the mount attach seats the rider on the stored animation"
        );
        assert!(playing(&app, unit, 3), "the kit's clip");
    }

    /// The aura lands while mounted; the next base play re-points the rider (`0x7385c0`).
    #[test]
    fn a_mount_aura_arriving_while_mounted_repoints_the_rider() {
        let mut app = pin_state_kit_app(&[mount_pin(Some(KIT_ANIM))]);
        let unit = spawn_rider(&mut app, 2404, false, rider_model(Some(KIT_ANIM)));
        app.update();
        assert_eq!(gait_of(&app, unit), Some(MOUNT_ANIM));
        assert!(playing(&app, unit, 2), "Mount(91)");

        crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[MOUNT_SPELL]);
        app.update();
        app.update();
        assert_eq!(mount_anim_of(&app, unit), KIT_ANIM);
        assert_eq!(gait_of(&app, unit), Some(KIT_ANIM));
        assert!(playing(&app, unit, 3), "the kit's clip replaces Mount");
    }

    /// A state kit whose `AnimID` is `-1` stores nothing: the rider keeps Mount (91).
    #[test]
    fn a_mount_auras_minus_one_anim_keeps_mount() {
        let mut app = pin_state_kit_app(&[mount_pin(None)]);
        let unit = spawn_rider(&mut app, 2404, false, rider_model(Some(KIT_ANIM)));
        app.update();
        crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[MOUNT_SPELL]);
        app.update();
        app.update();
        assert_eq!(mount_anim_of(&app, unit), MOUNT_ANIM);
        assert_eq!(gait_of(&app, unit), Some(MOUNT_ANIM));
        assert!(playing(&app, unit, 2));
    }

    /// Removing the aura resets our own player's mount animation to 91; another unit keeps the
    /// kit's id, as 12340's active-player branch does (`0x71e930`).
    #[test]
    fn a_mount_auras_removal_resets_the_mount_anim_for_our_own_player_only() {
        let mut app = pin_state_kit_app(&[mount_pin(Some(KIT_ANIM))]);
        let me = spawn_rider(&mut app, 2404, true, rider_model(Some(KIT_ANIM)));
        let other = spawn_rider(&mut app, 2404, false, rider_model(Some(KIT_ANIM)));
        app.update();
        for unit in [me, other] {
            crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[MOUNT_SPELL]);
        }
        app.update();
        app.update();
        for unit in [me, other] {
            assert_eq!(gait_of(&app, unit), Some(KIT_ANIM));
        }

        for unit in [me, other] {
            crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[]);
        }
        app.update();
        app.update();
        assert_eq!(mount_anim_of(&app, me), MOUNT_ANIM);
        assert_eq!(gait_of(&app, me), Some(MOUNT_ANIM));
        assert!(playing(&app, me, 2), "our own player sits back in Mount");
        assert_eq!(
            mount_anim_of(&app, other),
            KIT_ANIM,
            "another unit keeps the kit's id"
        );
        assert_eq!(gait_of(&app, other), Some(KIT_ANIM));
        assert!(playing(&app, other, 3));
    }

    /// A rider model lacking the kit's anim plays its `AnimationData.dbc` fallback (`0x7385c0`).
    #[test]
    fn a_mount_auras_anim_resolves_through_the_rider_models_fallbacks() {
        let mut app = pin_state_kit_app(&[mount_pin(Some(KIT_ANIM))]);
        let row = |fallback: u16, behavior: u16| AnimEntry {
            weapon_flags: 0,
            fallback,
            flags: 0,
            behavior,
            tier: 0,
        };
        app.insert_resource(AnimData(AnimDataCatalog::from_rows([
            (0, row(0, 0)),
            (MOUNT_ANIM, row(0, 0)),
            (KIT_ANIM, row(MOUNT_ANIM, KIT_ANIM)),
        ])));
        let unit = spawn_rider(&mut app, 0, false, rider_model(None));
        crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[MOUNT_SPELL]);
        app.update();
        app.update();
        set_mount(&mut app, unit, 2404);
        app.update();
        assert_eq!(
            drv_of(&app, unit).gait,
            Some(KIT_ANIM),
            "the requested mount animation"
        );
        assert!(
            playing(&app, unit, 2),
            "the model lacks 193, so it plays 91's clip through the fallback"
        );
    }

    /// `0x738f0a`-`0x738f88`: a mounted torso holding the mount animation releases the key bone
    /// when the base holds it too.
    #[test]
    fn a_mounted_torso_holding_the_mount_anim_releases_the_key_bone() {
        const ANIM: u16 = 14; // the upper set (14..=36), never the full set
        let mut app = pin_state_kit_app(&[mount_pin(Some(ANIM))]);
        let mut upper = clip(ANIM, 3, true);
        upper.upper_node = Some(AnimationNodeIndex::new(20));
        let model = ModelAnimations {
            clips: vec![clip(0, 1, true), clip(MOUNT_ANIM, 2, true), upper],
            ..rider_model(None)
        };
        let unit = spawn_rider(&mut app, 2404, false, model);
        app.update();
        crate::unit_auras::set_auras_for_test(app.world_mut(), unit, &[MOUNT_SPELL]);
        app.update();
        app.update();
        assert_eq!(gait_of(&app, unit), Some(ANIM), "base holds the mount anim");
        assert!(playing(&app, unit, 3));

        // A torso play of that same animation arms the key bone, which the base play releases.
        app.world_mut().write_message(EmoteAnim {
            entity: unit,
            anim_id: ANIM,
            seq: 2,
            via_player: false,
            play: Default::default(),
        });
        app.update();
        assert!(
            drv_of(&app, unit).overlay.is_none(),
            "the torso key bone is unset when base and torso both hold the mount anim"
        );
        assert!(!playing(&app, unit, 20), "the upper node is stopped");
        assert_eq!(gait_of(&app, unit), Some(ANIM));
        assert!(playing(&app, unit, 3));
    }
}

/// The mount animation pins of #1866, on real mount spells' shapes: Flying Carpet's first visual's
/// state kit names 120 and Mechano-hog's 484 (`SpellVisualKit.AnimID`), each with its mount aura
/// (78) in the first effect slot.
mod mount_anim_pins {
    use super::*;
    use crate::entities::mount::MountAnim;

    const FIELD_MOUNTDISPLAYID: u16 = benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
    const MOUNT: u16 = 91;
    const CARPET: u32 = 61451;
    const CARPET_KIT: u32 = 8629;
    const CARPET_ANIM: u16 = 120;
    const HOG: u32 = 55531;
    const HOG_KIT: u32 = 13660;
    const HOG_ANIM: u16 = 484;
    /// A mount display, so the rider is mounted.
    const DISPLAY: u32 = 25871;

    fn mount_spell(spell: u32, kit: u32, anim: u16) -> PinSpell {
        let mut s = PinSpell::state(spell, kit, anim);
        s.auras = [benilla_formats::SPELL_AURA_MOUNTED, 0, 0];
        s
    }

    /// A rider model holding Stand, Mount and the given extra anims, each on node 10 + its index.
    fn rider(extra: &[u16]) -> ModelAnimations {
        let mut clips = vec![clip(0, 1, true), clip(MOUNT, 2, true)];
        for (i, &id) in extra.iter().enumerate() {
            clips.push(clip(id, 10 + i as u32, true));
        }
        ModelAnimations {
            graph: Handle::default(),
            clips,
            hand_close: [None, None],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    fn spawn(app: &mut App, model: ModelAnimations, ours: bool) -> Entity {
        let mut e = app.world_mut().spawn((
            model,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimDriver::default(),
            crate::net::ObjectStore(ObjectFields::from_pairs(&[(FIELD_MOUNTDISPLAYID, DISPLAY)])),
            MovementState::default(),
        ));
        if ours {
            e.insert(crate::net::SelfPlayer);
        }
        e.id()
    }

    fn auras(app: &mut App, unit: Entity, slots: &[(u8, u32, u8)]) {
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::unit_auras::UnitAuras::of(0, slots));
        app.update();
        app.update();
    }

    /// Folds an aura packet in through the production path, `UnitAuras::apply`.
    fn send_auras(
        app: &mut App,
        unit: Entity,
        slots: Vec<(u8, Option<benilla_protocol::messages::AuraRecord>)>,
    ) {
        let update = benilla_protocol::messages::AuraUpdate {
            unit: 0,
            all: false,
            slots,
        };
        app.world_mut()
            .entity_mut(unit)
            .entry::<crate::unit_auras::UnitAuras>()
            .or_default()
            .get_mut()
            .apply(&update, 0.0);
        app.update();
        app.update();
    }

    fn record(spell_id: u32, flags: u8) -> benilla_protocol::messages::AuraRecord {
        benilla_protocol::messages::AuraRecord {
            spell_id,
            flags,
            level: 80,
            stacks: 1,
            caster: None,
            duration_ms: None,
        }
    }

    fn stored(app: &App, unit: Entity) -> u16 {
        app.world().entity(unit).get::<MountAnim>().unwrap().0
    }

    fn plays(app: &App, unit: Entity, node: u32) -> bool {
        app.world()
            .entity(unit)
            .get::<AnimationPlayer>()
            .unwrap()
            .is_playing_animation(AnimationNodeIndex::new(node as usize))
    }

    /// `0x724a69`-`0x724acf`: a mount aura's state kit AnimID becomes the unit's mount animation,
    /// and a mounted rider's base play re-points onto it (`0x738b51`-`0x738b7a`).
    #[test]
    fn a_carpet_mount_aura_seats_a_mounted_rider_on_its_kit_anim() {
        let mut app = pin_state_kit_app(&[mount_spell(CARPET, CARPET_KIT, CARPET_ANIM)]);
        let unit = spawn(&mut app, rider(&[CARPET_ANIM]), false);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(MOUNT), "Mount before the aura");
        auras(&mut app, unit, &[(0, CARPET, 1)]);
        assert_eq!(stored(&app, unit), CARPET_ANIM);
        assert_eq!(gait_of(&app, unit), Some(CARPET_ANIM));
        assert!(plays(&app, unit, 10), "the carpet seat clip");
    }

    /// `0x724a3a`: only an aura-78 slot stores a mount animation; another aura's state kit AnimID
    /// leaves a mounted rider on Mount.
    #[test]
    fn a_non_mount_auras_kit_anim_never_becomes_the_mount_anim() {
        let mut s = PinSpell::state(CARPET, CARPET_KIT, CARPET_ANIM);
        s.auras = [4, 0, 0];
        let mut app = pin_state_kit_app(&[s]);
        let unit = spawn(&mut app, rider(&[CARPET_ANIM]), false);
        app.update();
        auras(&mut app, unit, &[(0, CARPET, 1)]);
        assert_eq!(stored(&app, unit), MOUNT);
        assert_eq!(gait_of(&app, unit), Some(MOUNT));
        assert!(plays(&app, unit, 2));
    }

    /// `0x724ac5`-`0x724acf`: the `>= 0` test keeps a state kit's AnimID 0, seating the rider on
    /// Stand (0) rather than leaving it on Mount (91).
    #[test]
    fn a_mount_kit_with_anim_zero_seats_the_rider_on_stand() {
        let mut app = pin_state_kit_app(&[mount_spell(CARPET, CARPET_KIT, 0)]);
        let unit = spawn(&mut app, rider(&[]), false);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(MOUNT), "Mount before the aura");
        auras(&mut app, unit, &[(0, CARPET, 1)]);
        assert_eq!(stored(&app, unit), 0, "AnimID 0 is stored, not read as -1");
        assert_eq!(gait_of(&app, unit), Some(0));
        assert!(plays(&app, unit, 1), "Stand's clip");
    }

    /// `0x72f7a1`-`0x72f7cc`: an unarmed active slot whose same spell turns inactive still calls
    /// the removal core (`0x71e930`), resetting our own player's mount animation to 91.
    #[test]
    fn an_unarmed_active_mount_slot_turning_inactive_resets_our_own_mount_anim() {
        let mut app = pin_state_kit_app(&[mount_spell(CARPET, CARPET_KIT, CARPET_ANIM)]);
        let ours = spawn(&mut app, rider(&[CARPET_ANIM]), true);
        app.update();
        send_auras(&mut app, ours, vec![(0, Some(record(CARPET, 1)))]);
        assert_eq!(stored(&app, ours), CARPET_ANIM);
        app.world_mut()
            .write_message(crate::creature_anim::ChannelSpellLeft {
                entity: ours,
                spell_id: CARPET,
            });
        app.update();
        send_auras(&mut app, ours, vec![(0, Some(record(CARPET, 0)))]);
        assert_eq!(stored(&app, ours), MOUNT, "the unarmed slot still resets");
        assert_eq!(gait_of(&app, ours), Some(MOUNT));
        assert!(plays(&app, ours, 2));
    }

    /// `0x72f7c8`-`0x72f7cc` calls the removal core when a touched slot's new spell is zero,
    /// whatever its old effect bits: an inactive mount slot stored by a display change
    /// (`0x728e70`) resets our own player's mount animation when it empties (`0x71e930`).
    #[test]
    fn an_inactive_mount_slots_removal_resets_our_own_mount_anim() {
        let mut app = pin_state_kit_app(&[mount_spell(CARPET, CARPET_KIT, CARPET_ANIM)]);
        let ours = spawn(&mut app, rider(&[CARPET_ANIM]), true);
        let other = spawn(&mut app, rider(&[CARPET_ANIM]), false);
        app.update();
        for unit in [ours, other] {
            send_auras(&mut app, unit, vec![(0, Some(record(CARPET, 0)))]);
            app.world_mut()
                .write_message(crate::entities::DisplaySwapped { entity: unit });
            app.update();
            assert_eq!(stored(&app, unit), CARPET_ANIM, "the re-add stores it");
        }
        send_auras(&mut app, ours, vec![(0, None)]);
        send_auras(&mut app, other, vec![(0, None)]);
        assert_eq!(stored(&app, ours), MOUNT, "our own player resets to 91");
        assert_eq!(gait_of(&app, ours), Some(MOUNT));
        assert!(plays(&app, ours, 2));
        assert_eq!(stored(&app, other), CARPET_ANIM, "another unit keeps 120");
        assert_eq!(gait_of(&app, other), Some(CARPET_ANIM));
    }

    /// `0x724ac5`-`0x724aca`: a mount aura whose state kit's AnimID is -1 stores nothing.
    #[test]
    fn a_mount_kit_with_no_anim_keeps_the_rider_on_mount() {
        let mut s = mount_spell(CARPET, CARPET_KIT, 0);
        s.anim = None;
        let mut app = pin_state_kit_app(&[s]);
        let unit = spawn(&mut app, rider(&[CARPET_ANIM]), false);
        app.update();
        auras(&mut app, unit, &[(0, CARPET, 1)]);
        assert_eq!(stored(&app, unit), MOUNT);
        assert_eq!(gait_of(&app, unit), Some(MOUNT));
        assert!(plays(&app, unit, 2));
    }

    /// `0x71e95d`-`0x71e9f4`: the removal resets the mount animation to 91 inside the active
    /// player's branch only; another rider keeps the kit's id.
    #[test]
    fn the_mount_auras_removal_returns_our_own_rider_to_mount_but_not_another() {
        let mut app = pin_state_kit_app(&[mount_spell(HOG, HOG_KIT, HOG_ANIM)]);
        let ours = spawn(&mut app, rider(&[HOG_ANIM]), true);
        let other = spawn(&mut app, rider(&[HOG_ANIM]), false);
        app.update();
        for unit in [ours, other] {
            app.world_mut()
                .entity_mut(unit)
                .insert(crate::unit_auras::UnitAuras::of(0, &[(0, HOG, 1)]));
        }
        app.update();
        app.update();
        assert_eq!(
            (stored(&app, ours), stored(&app, other)),
            (HOG_ANIM, HOG_ANIM)
        );
        auras(&mut app, ours, &[]);
        auras(&mut app, other, &[]);
        assert_eq!(stored(&app, ours), MOUNT, "our own player resets to 91");
        assert_eq!(gait_of(&app, ours), Some(MOUNT));
        assert!(plays(&app, ours, 2));
        assert_eq!(stored(&app, other), HOG_ANIM, "another unit keeps 484");
        assert_eq!(gait_of(&app, other), Some(HOG_ANIM));
        assert!(plays(&app, other, 10));
    }

    /// `0x71e9ec`-`0x71e9f2`: the reset runs only while the mount animation still equals the
    /// leaving aura's kit AnimID, so a later mount aura's anim survives an earlier one leaving.
    #[test]
    fn a_later_mount_auras_anim_survives_an_earlier_one_leaving() {
        let mut app = pin_state_kit_app(&[
            mount_spell(CARPET, CARPET_KIT, CARPET_ANIM),
            mount_spell(HOG, HOG_KIT, HOG_ANIM),
        ]);
        let ours = spawn(&mut app, rider(&[CARPET_ANIM, HOG_ANIM]), true);
        app.update();
        auras(&mut app, ours, &[(0, CARPET, 1)]);
        assert_eq!(stored(&app, ours), CARPET_ANIM);
        auras(&mut app, ours, &[(0, CARPET, 1), (1, HOG, 1)]);
        assert_eq!(stored(&app, ours), HOG_ANIM, "the newer add overwrites");
        auras(&mut app, ours, &[(1, HOG, 1)]);
        assert_eq!(stored(&app, ours), HOG_ANIM, "120 left, 484 is kept");
        assert_eq!(gait_of(&app, ours), Some(HOG_ANIM));
        assert!(plays(&app, ours, 11));
    }

    /// `0x738b5b`: a rider model lacking the kit's anim plays it through `AnimationData.dbc`'s
    /// fallback chain, not the Stand candidate.
    #[test]
    fn a_rider_model_without_the_kit_anim_plays_its_fallback() {
        let mut app = pin_state_kit_app(&[mount_spell(HOG, HOG_KIT, HOG_ANIM)]);
        let row = |fallback: u16| AnimEntry {
            weapon_flags: 0,
            fallback,
            flags: 0,
            behavior: 0,
            tier: 0,
        };
        app.insert_resource(AnimData(AnimDataCatalog::from_rows([
            (0, row(0)),
            (MOUNT, row(0)),
            (HOG_ANIM, row(MOUNT)),
        ])));
        let unit = spawn(&mut app, rider(&[]), false);
        app.update();
        auras(&mut app, unit, &[(0, HOG, 1)]);
        assert_eq!(stored(&app, unit), HOG_ANIM);
        assert!(plays(&app, unit, 2), "484 falls back to Mount's clip");
        assert!(!plays(&app, unit, 1), "not the Stand candidate");
    }

    /// `0x73d7d5`: the mount attach sets the rider's base sequence directly, past the base-animation
    /// lock a running `Knockdown` holds, so the rider sits on the stored mount animation at once.
    #[test]
    fn the_mount_attach_seats_the_rider_past_a_knockdown_lock() {
        let mut app = pin_state_kit_app(&[mount_spell(CARPET, CARPET_KIT, CARPET_ANIM)]);
        let mut model = rider(&[CARPET_ANIM]);
        model.clips.push(clip(121, 20, false)); // Knockdown, takes the lock
        let unit = spawn(&mut app, model, false);
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::net::ObjectStore(ObjectFields::from_pairs(&[(
                FIELD_MOUNTDISPLAYID,
                0,
            )])));
        app.update();
        auras(&mut app, unit, &[(0, CARPET, 1)]);
        assert_eq!(stored(&app, unit), CARPET_ANIM, "stored while on foot");
        app.world_mut().write_message(EmoteAnim {
            entity: unit,
            anim_id: 121,
            seq: 1,
            via_player: false,
            play: Default::default(),
        });
        app.update();
        assert!(plays(&app, unit, 20), "the Knockdown holds the base");
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::net::ObjectStore(ObjectFields::from_pairs(&[(
                FIELD_MOUNTDISPLAYID,
                DISPLAY,
            )])));
        app.update();
        assert_eq!(gait_of(&app, unit), Some(CARPET_ANIM));
        assert_eq!(
            app.world()
                .entity(unit)
                .get::<AnimationTransitions>()
                .unwrap()
                .get_main_animation(),
            Some(AnimationNodeIndex::new(10)),
            "the carpet seat takes the base from the locked Knockdown"
        );
    }

    /// `0x728e70` re-adds every slot through the applied core (`0x728f3e`), so an inactive
    /// (unfired) mount slot stores the kit's AnimID on a display change and seats the rider.
    #[test]
    fn a_display_change_stores_an_inactive_mount_slots_kit_anim() {
        let mut app = pin_state_kit_app(&[mount_spell(CARPET, CARPET_KIT, CARPET_ANIM)]);
        let unit = spawn(&mut app, rider(&[CARPET_ANIM]), false);
        app.update();
        send_auras(&mut app, unit, vec![(0, Some(record(CARPET, 0)))]);
        assert_eq!(stored(&app, unit), MOUNT, "an inactive slot never armed");
        assert_eq!(gait_of(&app, unit), Some(MOUNT));
        app.world_mut()
            .write_message(crate::entities::DisplaySwapped { entity: unit });
        app.update();
        assert_eq!(stored(&app, unit), CARPET_ANIM);
        assert_eq!(gait_of(&app, unit), Some(CARPET_ANIM));
        assert!(plays(&app, unit, 10), "the carpet seat clip");
    }

    /// `0x7248d6`-`0x724923`: an inactive slot stored by a display change (`0x728e70`) keeps its
    /// higher-priority spell when the same slot turns active with another mount spell, so the
    /// incoming aura's state kit AnimID never becomes the mount animation; a stored priority less
    /// than or equal to the incoming one yields (`0x724910` `jle`).
    #[test]
    fn a_higher_priority_stored_spell_keeps_the_slot_from_a_newer_mount_aura() {
        for (stored_priority, incoming_priority, replaces) in
            [(10, 5, false), (5, 5, true), (5, 10, true)]
        {
            let mut kept = mount_spell(CARPET, CARPET_KIT, CARPET_ANIM);
            kept.priority = stored_priority;
            let mut incoming = mount_spell(HOG, HOG_KIT, HOG_ANIM);
            incoming.priority = incoming_priority;
            let mut app = pin_state_kit_app(&[kept, incoming]);
            let unit = spawn(&mut app, rider(&[CARPET_ANIM, HOG_ANIM]), false);
            app.update();
            send_auras(&mut app, unit, vec![(0, Some(record(CARPET, 0)))]);
            app.world_mut()
                .write_message(crate::entities::DisplaySwapped { entity: unit });
            app.update();
            assert_eq!(stored(&app, unit), CARPET_ANIM, "the re-add stores Carpet");

            send_auras(&mut app, unit, vec![(0, Some(record(HOG, 1)))]);
            if replaces {
                assert_eq!(stored(&app, unit), HOG_ANIM, "the incoming spell stores");
                assert_eq!(gait_of(&app, unit), Some(HOG_ANIM));
                assert!(plays(&app, unit, 11), "the hog seat clip");
            } else {
                assert_eq!(
                    stored(&app, unit),
                    CARPET_ANIM,
                    "the higher-priority stored spell keeps the slot"
                );
                assert_eq!(gait_of(&app, unit), Some(CARPET_ANIM));
                assert!(plays(&app, unit, 10), "the carpet seat clip stays");
                assert!(!plays(&app, unit, 11), "the hog's clip never plays");
            }
        }
    }

    /// `0x72f5d0`'s add gate needs the new effect bits, so an inactive slot's spell change adds and
    /// stores nothing; the stored spell survives and a later display-change re-add (`0x728e70`)
    /// compares the live spell against it (`0x72490a`).
    #[test]
    fn an_inactive_slots_stored_spell_survives_a_new_inactive_spell() {
        for (stored_priority, incoming_priority, replaces) in [(10, 5, false), (5, 5, true)] {
            let mut kept = mount_spell(CARPET, CARPET_KIT, CARPET_ANIM);
            kept.priority = stored_priority;
            let mut incoming = mount_spell(HOG, HOG_KIT, HOG_ANIM);
            incoming.priority = incoming_priority;
            let mut app = pin_state_kit_app(&[kept, incoming]);
            let unit = spawn(&mut app, rider(&[CARPET_ANIM, HOG_ANIM]), false);
            app.update();
            send_auras(&mut app, unit, vec![(0, Some(record(CARPET, 0)))]);
            app.world_mut()
                .write_message(crate::entities::DisplaySwapped { entity: unit });
            app.update();
            assert_eq!(stored(&app, unit), CARPET_ANIM);

            send_auras(&mut app, unit, vec![(0, Some(record(HOG, 0)))]);
            assert_eq!(
                stored(&app, unit),
                CARPET_ANIM,
                "an inactive replacement stores nothing"
            );
            app.world_mut()
                .write_message(crate::entities::DisplaySwapped { entity: unit });
            app.update();
            if replaces {
                assert_eq!(
                    stored(&app, unit),
                    HOG_ANIM,
                    "the re-add replaces a lower-priority stored spell"
                );
                assert_eq!(gait_of(&app, unit), Some(HOG_ANIM));
                assert!(plays(&app, unit, 11));
            } else {
                assert_eq!(
                    stored(&app, unit),
                    CARPET_ANIM,
                    "the re-add keeps the higher-priority stored spell"
                );
                assert_eq!(gait_of(&app, unit), Some(CARPET_ANIM));
                assert!(plays(&app, unit, 10));
            }
        }
    }
}

/// The hold bits of the animation-state word `[unit+0xa38]` a unit carries.
fn hold_bits(app: &App, unit: Entity) -> u32 {
    app.world()
        .entity(unit)
        .get::<AnimDriver>()
        .unwrap()
        .arm
        .bits()
}

/// Whether `unit` plays `node`.
fn plays_node(app: &App, unit: Entity, node: AnimationNodeIndex) -> bool {
    app.world()
        .entity(unit)
        .get::<AnimationPlayer>()
        .unwrap()
        .is_playing_animation(node)
}

/// A base one-shot that sets no hold bit, Emerge (224) played on leaving stand state 9
/// (`0x73f194`), runs through idle frames untouched since no event re-picks (`0x73ac30` runs only
/// from its callers), and its end re-picks Stand (`0x73b510`, `0x73ba72`).
#[test]
fn an_unheld_one_shot_runs_through_idle_frames_and_its_end_re_picks() {
    let mut app = app();
    let (unit, nodes) = spawn_submerger(&mut app, false, true);
    app.update();
    set_stand_state(&mut app, unit, 9);
    app.update();
    advance(&mut app, 2500);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(202));
    set_stand_state(&mut app, unit, 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(224));
    assert_eq!(
        hold_bits(&app, unit) & 0x40_0008,
        0,
        "Emerge sets no hold bit"
    );
    for frame in 0..20 {
        advance(&mut app, 100);
        assert_eq!(gait_of(&app, unit), Some(224), "idle frame {frame}");
        assert!(plays_node(&app, unit, nodes[&224]));
    }
    advance(&mut app, 600);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "the end re-picks Stand");
    assert!(plays_node(&app, unit, nodes[&0]));
}

/// A Birth (127) the chooser picks on leaving stand state 9 for a pose without Emerge
/// (`0x71e053`) arms bit `0x8` (`0x7380ad`); a move event mid-clip re-picks, the submerge stage
/// claims it with no id (`0x71dffc`) and Birth plays on; its end clears `0x8` and re-picks
/// (`0x73b971`).
#[test]
fn a_chosen_birth_holds_through_a_move_event_until_its_end() {
    let mut app = app();
    let (unit, nodes) = spawn_submerge_unit(&mut app, true, false, 9);
    app.update();
    advance(&mut app, 2500);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(202));
    set_stand_state(&mut app, unit, 2);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(127), "the chooser's Birth");
    assert_eq!(hold_bits(&app, unit) & 0x8, 0x8, "Birth arms 0x8");
    app.world_mut().entity_mut(unit).insert(MovementState {
        flags: move_flags::FORWARD,
        stand_state: 2,
        ..Default::default()
    });
    advance(&mut app, 300);
    assert_eq!(gait_of(&app, unit), Some(127), "the move event is claimed");
    assert!(plays_node(&app, unit, nodes[&127]));
    advance(&mut app, 300);
    assert!(plays_node(&app, unit, nodes[&127]), "still Birth at 600 ms");
    advance(&mut app, 600);
    app.update();
    let after = gait_of(&app, unit);
    assert!(
        after.is_some_and(|g| g != 127),
        "the end re-picked: {after:?}"
    );
    assert_eq!(hold_bits(&app, unit) & 0x8, 0, "the end cleared 0x8");
}

/// Leaving stand state 9 for 0 plays Birth (127), or Emerge (224) on a model without it, directly
/// (`0x73f17a`-`0x73f199`), so a held Submerge (`0x400000`, `0x7380e7`) is cut at once and its bit
/// cleared by the interrupt (`0x73be6d`); a re-pick there would have been claimed (`0x71dffc`).
#[test]
fn leaving_stand_state_9_plays_its_anim_over_a_held_submerge() {
    for (has_birth, want) in [(true, 127u16), (false, 224)] {
        let mut app = app();
        let (unit, nodes) = spawn_submerger(&mut app, has_birth, true);
        app.update();
        set_stand_state(&mut app, unit, 9);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(201));
        assert_eq!(
            hold_bits(&app, unit) & 0x40_0000,
            0x40_0000,
            "Submerge arms"
        );
        advance(&mut app, 500);
        assert!(plays_node(&app, unit, nodes[&201]), "Submerge mid-clip");
        set_stand_state(&mut app, unit, 0);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(want), "birth {has_birth}");
        assert!(plays_node(&app, unit, nodes[&want]));
        assert!(!plays_node(&app, unit, nodes[&201]), "Submerge cut");
        let bits = hold_bits(&app, unit);
        assert_eq!(bits & 0x40_0000, 0, "the cut cleared 0x400000");
        assert_eq!(bits & 0x8, if want == 127 { 0x8 } else { 0 });
    }
}

/// Entering stand state 9 plays Submerge (201) directly (`0x73f112`), cutting a fresh spawn's held
/// Birth (`0x8`, `0x7380ad`) that a re-pick would leave playing (`0x71dffc`).
#[test]
fn entering_stand_state_9_plays_submerge_over_a_held_birth() {
    let mut app = app();
    let (unit, nodes) = spawn_submerger(&mut app, true, true);
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::FreshSpawn);
    app.update();
    assert!(plays_node(&app, unit, nodes[&127]), "streamed in on Birth");
    advance(&mut app, 200);
    set_stand_state(&mut app, unit, 9);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(201));
    assert!(plays_node(&app, unit, nodes[&201]));
    assert!(!plays_node(&app, unit, nodes[&127]), "Birth cut");
}

/// A stand change that is neither into nor out of 9 (here 0 to the low chair, 4) sets `0x40` and
/// re-picks (`0x73f1a0`) with no other input changing: the chair loop (102) is picked at once.
#[test]
fn a_chair_stand_change_re_picks_on_its_own() {
    let mut app = app();
    let (unit, nodes) = spawn_on_clips(
        &mut app,
        fallback_catalog(&[(0, 0, 0), (102, 0, 0)]),
        &[(0, true), (102, true)],
    );
    app.update();
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0));
    set_stand_state(&mut app, unit, 4);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(102), "the stand change re-picks");
    assert!(plays_node(&app, unit, nodes[&102]));
}

/// A state kit arriving on a standing unit re-picks the base (`0x73b34b`), which plays the kit's
/// anim; between events it holds; its effect leaving re-picks again (`0x73c20b`).
#[test]
fn a_kit_arriving_and_leaving_each_re_pick_the_base() {
    let mut app = app();
    let (unit, nodes) = spawn_anim_probe(&mut app, 0);
    app.update();
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0));
    app.world_mut().entity_mut(unit).insert(state_kit(14, 0));
    app.update();
    assert_eq!(gait_of(&app, unit), Some(14), "the kit play re-picks");
    assert!(plays_node(&app, unit, nodes[&14]));
    for _ in 0..3 {
        advance(&mut app, 100);
        assert_eq!(gait_of(&app, unit), Some(14));
    }
    end_kit(&mut app, unit);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "the effect leaving re-picks");
    assert!(plays_node(&app, unit, nodes[&0]));
}

/// The death play interrupts a held Birth: the interrupted end clears `0x8` with no re-pick
/// (`0x73be5d`), and the life change re-picks (`0x73d56a`), so life picks Stand unclaimed.
#[test]
fn a_death_over_a_held_birth_clears_its_bit() {
    let mut app = app();
    let (unit, nodes) = spawn_submerger(&mut app, true, false);
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::net::FreshSpawn);
    app.update();
    assert_eq!(hold_bits(&app, unit) & 0x8, 0x8, "Birth held");
    kill(&mut app, unit);
    app.update();
    assert_eq!(hold_bits(&app, unit) & 0x8, 0, "the death arm cleared 0x8");
    set_stand_state(&mut app, unit, 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(0), "life re-picks Stand");
    assert!(plays_node(&app, unit, nodes[&0]));
}

/// A living unit's descriptor store with the given extra fields.
fn alive_store(extra: &[(u16, u32)]) -> crate::net::ObjectStore {
    let mut pairs = vec![
        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
        (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
    ];
    pairs.extend_from_slice(extra);
    crate::net::ObjectStore(ObjectFields::from_pairs(&pairs))
}

/// Each pick input of `PickKey` is a caller of the re-pick `0x73ac30`: changing it alone re-picks a
/// settled loop, and the new pick then holds while the input stands still.
#[test]
fn each_pick_event_re_picks_a_settled_loop_and_holds() {
    type Edit = Box<dyn Fn(&mut App, Entity)>;
    let rows: &[(u16, bool)] = &[
        (0, true),    // Stand
        (4, true),    // Walk
        (5, true),    // Run
        (14, true),   // a state-kit anim
        (25, true),   // ReadyUnarmed
        (26, true),   // Ready1H
        (32, true),   // a cast hold anim
        (33, false),  // a precast start anim
        (34, false),  // another precast start anim
        (50, false),  // Loot
        (91, true),   // Mount
        (97, true),   // another mount animation
        (105, false), // LoadBow
        (120, true),  // StealthStand
        (121, true),  // a seat loop
        (135, true),  // Fly
        (235, true),  // a state-emote loop
    ];
    let cat_rows: Vec<(u16, u16, u32)> = rows.iter().map(|&(id, _)| (id, 0, 0)).collect();
    let cast = |start_anim: Option<u16>| CastHold {
        anim_id: 32,
        spell_id: 1,
        ranged: false,
        start_anim,
        seq: 1,
        play: Default::default(),
    };
    let cases: Vec<(&str, Option<Edit>, Edit, u16, u16)> = vec![
        (
            "move flags (0x740d30, 0x73ed10, 0x73d2b0, 0x73e3d1)",
            None,
            Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert(MovementState {
                    flags: move_flags::FORWARD,
                    speed: 0.0,
                    ..Default::default()
                });
            }),
            0,
            4,
        ),
        (
            "a speed packet (0x7409e8, 0x740b73)",
            Some(Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert(MovementState {
                    flags: move_flags::FORWARD,
                    speed: 3.0,
                    ..Default::default()
                });
            })),
            Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert((
                    MovementState {
                        flags: move_flags::FORWARD,
                        speed: 8.0,
                        ..Default::default()
                    },
                    crate::net::MoveEventCue::next(),
                ));
            }),
            4,
            5,
        ),
        (
            "a walk speed packet (0x7409e8, 0x740b73)",
            Some(Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert((
                    MovementState {
                        flags: move_flags::FORWARD,
                        speed: 6.0,
                        ..Default::default()
                    },
                    crate::net::UnitSpeeds(benilla_protocol::MoveSpeeds {
                        walk: 2.5,
                        ..Default::default()
                    }),
                ));
            })),
            Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert((
                    crate::net::UnitSpeeds(benilla_protocol::MoveSpeeds {
                        walk: 4.0,
                        ..Default::default()
                    }),
                    crate::net::MoveEventCue::next(),
                ));
            }),
            5,
            4,
        ),
        (
            "flying spline (0x740ba0, 0x73c8e0, 0x740cc5)",
            None,
            Box::new(|app, unit| {
                // Fly takes a move (`0x71705d`), which a path of some length sets.
                app.world_mut().entity_mut(unit).insert(crate::net::Spline {
                    points: vec![[0.0; 3], [7.0, 0.0, 0.0]],
                    start: std::time::Instant::now(),
                    duration: std::time::Duration::from_secs(1),
                    id: 1,
                    grounded: false,
                    deck: None,
                    arc: None,
                    facing_fixed: false,
                    fall_from: None,
                    catmull_rom: false,
                    end_facing: benilla_protocol::MonsterMoveFacing::None,
                    cycle: None,
                });
            }),
            0,
            135,
        ),
        (
            "creep vis flag (0x73c856)",
            None,
            Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert(alive_store(&[(
                    benilla_protocol::field::FIELD_UNIT_BYTES_1,
                    0x2_0000,
                )]));
            }),
            0,
            120,
        ),
        (
            "our melee enter (0x6e286d)",
            None,
            Box::new(|app, unit| {
                let world = app.world_mut();
                world.entity_mut(unit).insert(super::super::AttackSent);
                super::super::RepickBy::ENTER.stamp(world, unit);
            }),
            0,
            25,
        ),
        (
            "wielded ranged (0x6e2142)",
            Some(Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert((
                    crate::creature_anim::AutoRepeatArmed,
                    Wielded {
                        ranged: None,
                        ..Default::default()
                    },
                    alive_store(&[(benilla_protocol::field::FIELD_UNIT_BYTES_2, 2)]),
                ));
            })),
            Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert(Wielded {
                    ranged: Some((2, 0x2)),
                    ..Default::default()
                });
            }),
            25,
            105,
        ),
        (
            "loot flag (0x73c391)",
            None,
            Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert(alive_store(&[(
                    benilla_protocol::field::FIELD_UNIT_FLAGS,
                    0x400,
                )]));
            }),
            0,
            50,
        ),
        (
            "state emote (0x73f4d9)",
            None,
            Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert(alive_store(&[(
                    benilla_protocol::field::FIELD_UNIT_NPC_EMOTESTATE,
                    29,
                )]));
            }),
            0,
            235,
        ),
        (
            "a channel's hold (0x73eb50, 0x73b34b)",
            None,
            Box::new(move |app, unit| {
                let channel = benilla_protocol::field::FIELD_UNIT_CHANNEL_SPELL;
                app.world_mut()
                    .entity_mut(unit)
                    .insert((alive_store(&[(channel, 1)]), cast(None)));
            }),
            0,
            32,
        ),
        (
            "a precast start's own play (0x73b202)",
            Some(Box::new(move |app, unit| {
                starts(app, unit, cast(Some(33)));
            })),
            Box::new(move |app, unit| {
                starts(app, unit, cast(Some(34)));
            }),
            33,
            34,
        ),
        (
            "mount display (0x73d8f3, 0x73d9fd)",
            None,
            Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert(alive_store(&[(
                    benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID,
                    25871,
                )]));
            }),
            0,
            91,
        ),
        (
            "mount animation, with its state kit (0x73b34b)",
            Some(Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert((
                    alive_store(&[(benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID, 25871)]),
                    crate::entities::mount::MountAnim(91),
                ));
            })),
            Box::new(|app, unit| {
                app.world_mut()
                    .entity_mut(unit)
                    .insert(crate::entities::mount::MountAnim(97));
            }),
            91,
            97,
        ),
        (
            "seat pose (0x748e58)",
            None,
            Box::new(|app, unit| {
                app.world_mut()
                    .entity_mut(unit)
                    .insert(crate::vehicle::SeatPose {
                        lower: [None, Some(121)],
                        ..Default::default()
                    });
            }),
            0,
            121,
        ),
        (
            "state kit effect (0x73b34b, 0x73c20b)",
            None,
            Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert(state_kit(14, 0));
            }),
            0,
            14,
        ),
    ];
    for (name, init, change, from, to) in cases {
        let mut app = app();
        app.insert_resource(crate::sound::EmoteSounds(
            benilla_formats::EmoteSoundCatalog::default().with_row(29, 235, 0),
        ));
        let (unit, nodes) = spawn_on_clips(&mut app, fallback_catalog(&cat_rows), rows);
        if let Some(init) = init {
            init(&mut app, unit);
        }
        app.update();
        app.update();
        assert_eq!(gait_of(&app, unit), Some(from), "{name}: settled");
        change(&mut app, unit);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(to), "{name}: the change re-picks");
        assert!(plays_node(&app, unit, nodes[&to]), "{name}: plays {to}");
        app.update();
        assert_eq!(gait_of(&app, unit), Some(to), "{name}: holds with no event");
    }
}

/// The inputs no handler re-picks for: the base plays on through the change, and the next re-pick
/// reads it (`0x71e0e3`, `0x714f93`-`0x714fa6`).
#[test]
fn a_change_with_no_event_waits_for_the_next_re_pick() {
    let rows: &[(u16, bool)] = &[(0, true), (25, true), (26, true), (105, false)];
    let cat_rows: Vec<(u16, u16, u32)> = rows.iter().map(|&(id, ..)| (id, 0, 0)).collect();
    type Step = Box<dyn Fn(&mut App, Entity)>;
    let cases: Vec<(&str, Option<Step>, Step, u16, u16)> = vec![
        (
            "attack start (0x754ff0)",
            None,
            Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert(Engaged(0));
            }),
            0,
            25,
        ),
        (
            "attack stop (0x756770)",
            Some(Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert(Engaged(0));
            })),
            Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).remove::<Engaged>();
            }),
            25,
            0,
        ),
        (
            "main hand (0x6e2142 is the ranged slot's)",
            Some(Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert((
                    Engaged(0),
                    Wielded {
                        main: None,
                        ..Default::default()
                    },
                ));
            })),
            Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert(Wielded {
                    main: Some((2, 0x7)),
                    ..Default::default()
                });
            }),
            25,
            26,
        ),
        (
            "auto-repeat bit (0x715ac0)",
            Some(Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert((
                    Wielded {
                        ranged: Some((2, 0x2)),
                        ..Default::default()
                    },
                    alive_store(&[(benilla_protocol::field::FIELD_UNIT_BYTES_2, 2)]),
                ));
            })),
            Box::new(|app, unit| {
                app.world_mut()
                    .entity_mut(unit)
                    .insert(crate::creature_anim::AutoRepeatArmed);
            }),
            0,
            105,
        ),
        (
            "sheath state (0x736d30)",
            Some(Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert((
                    crate::creature_anim::AutoRepeatArmed,
                    Wielded {
                        ranged: Some((2, 0x2)),
                        ..Default::default()
                    },
                    alive_store(&[(benilla_protocol::field::FIELD_UNIT_BYTES_2, 0)]),
                ));
            })),
            Box::new(|app, unit| {
                app.world_mut().entity_mut(unit).insert(alive_store(&[(
                    benilla_protocol::field::FIELD_UNIT_BYTES_2,
                    2,
                )]));
            }),
            0,
            105,
        ),
    ];
    for (name, init, change, from, to) in cases {
        let mut app = app();
        let (unit, _) = spawn_on_clips(&mut app, fallback_catalog(&cat_rows), rows);
        if let Some(init) = init {
            init(&mut app, unit);
        }
        app.update();
        app.update();
        assert_eq!(gait_of(&app, unit), Some(from), "{name}: settled");
        change(&mut app, unit);
        app.update();
        app.update();
        assert_eq!(gait_of(&app, unit), Some(from), "{name}: no event");
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::net::MoveEventCue::next());
        app.update();
        assert_eq!(gait_of(&app, unit), Some(to), "{name}: the next re-pick");
    }
}

/// The interact target's set (`0x51fdaf`) and clear (`0x518db0`) both call the re-pick `0x73ac30`
/// for a creature whatever its state emote does: with no emote state to change, each cuts a
/// playing Emerge (224, which sets no hold bit) to Stand.
#[test]
fn the_interact_set_and_clear_re_pick_with_no_emote_state() {
    const GUID: u64 = 0xF130_0000_0000_0042;
    let prepare = |app: &mut App, unit: Entity| {
        app.init_resource::<crate::ui_session::InteractTarget>()
            .init_resource::<crate::ui_session::InteractRange>()
            .init_resource::<crate::net::GuidIndex>();
        app.world_mut()
            .resource_mut::<crate::net::GuidIndex>()
            .0
            .insert(GUID, unit);
    };
    let to_emerge = |app: &mut App, unit: Entity| {
        app.update();
        set_stand_state(app, unit, 9);
        app.update();
        advance(app, 2500);
        app.update();
        assert_eq!(gait_of(app, unit), Some(202));
        set_stand_state(app, unit, 0);
        app.update();
        assert_eq!(gait_of(app, unit), Some(224), "leaving 9 plays Emerge");
    };

    // The set at once.
    {
        let mut app = app();
        let (unit, nodes) = spawn_submerger(&mut app, false, true);
        prepare(&mut app, unit);
        to_emerge(&mut app, unit);
        crate::ui_session::set_interact_target(app.world_mut(), GUID);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(0), "the set re-pick cuts Emerge");
        assert!(plays_node(&app, unit, nodes[&0]));
    }

    // The clear at once, with the target held while the unit emerges.
    {
        let mut app = app();
        let (unit, nodes) = spawn_submerger(&mut app, false, true);
        prepare(&mut app, unit);
        app.update();
        set_stand_state(&mut app, unit, 9);
        app.update();
        advance(&mut app, 2500);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(202));
        crate::ui_session::set_interact_target(app.world_mut(), GUID);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(202), "holding 9 claims the set");
        set_stand_state(&mut app, unit, 0);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(224), "leaving 9 plays Emerge");
        crate::ui_session::clear_interact_target(app.world_mut(), GUID);
        app.update();
        assert_eq!(
            gait_of(&app, unit),
            Some(0),
            "the clear re-pick cuts Emerge"
        );
        assert!(plays_node(&app, unit, nodes[&0]));
    }
}

/// A living unit on real clips `rows` (id, duration, looping) with the authored-id table `owns`
/// reads (`0x825ee0`), in `stand_state` (`UNIT_FIELD_BYTES_1` byte 0).
fn spawn_lookup_unit(
    app: &mut App,
    rows: &[(u16, f32, bool)],
    stand_state: u32,
) -> (Entity, std::collections::HashMap<u16, AnimationNodeIndex>) {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    app.insert_resource(death_catalog());
    let handles: Vec<_> = rows
        .iter()
        .map(|&(_, d, _)| {
            let mut c = AnimationClip::default();
            c.set_duration(d);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph_handle = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut animation_lookup = vec![0xffff; 512];
    for (slot, &(id, _, _)) in rows.iter().enumerate() {
        animation_lookup[id as usize] = slot as u16;
    }
    let anims = ModelAnimations {
        graph: graph_handle.clone(),
        clips: rows
            .iter()
            .enumerate()
            .map(|(i, &(id, d, looping))| AnimClip {
                anim_id: id,
                node: nodes[i],
                duration: d,
                blend_time: 0.0,
                ..clip(id, 0, looping)
            })
            .collect(),
        hand_close: [None, None],
        playable_animation_lookup: Vec::new(),
        animation_lookup,
        global_bones: Vec::new(),
        first_seq: None,
        pose: Default::default(),
    };
    let unit = app
        .world_mut()
        .spawn((
            anims,
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph_handle),
            AnimDriver::default(),
            crate::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_BYTES_1, stand_state),
            ])),
        ))
        .id();
    let by_id = rows.iter().map(|r| r.0).zip(nodes).collect();
    (unit, by_id)
}

/// The move events play JumpStart (37) and Fall (40) directly through `0x7385c0`
/// (`0x73ed7f`, `0x73edab`, `0x73eedd`), not the chooser: a jump or fall during a held Birth
/// (`0x8`, `0x7380ad`) cuts it and clears the bit (`0x73be5d`), where the submerge stage's
/// claim (`0x71dffc`) would keep it.
#[test]
fn a_jump_or_fall_during_a_held_birth_cuts_it_and_clears_0x8() {
    use super::super::select::{Mode, Special};
    let rows = [
        (0u16, 4.0f32, true),
        (127, 1.0, false),
        (37, 1.0, false),
        (38, 4.0, true),
        (40, 4.0, true),
    ];
    // An upward launch enters JumpStart (37).
    {
        let mut app = app();
        let (unit, nodes) = spawn_lookup_unit(&mut app, &rows, 0);
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::net::FreshSpawn);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(127), "streamed in on Birth");
        assert_eq!(hold_bits(&app, unit) & 0x8, 0x8, "Birth arms 0x8");
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FALLING | move_flags::FORWARD,
            vertical_speed: 9.0,
            fall: Some(FallStart::Jump(1)),
            speed: 4.7,
            ..Default::default()
        });
        advance(&mut app, 100);
        assert_eq!(
            drv_of(&app, unit).mode,
            Mode::Entering(Special::Jump),
            "the jump enters JumpStart"
        );
        assert!(plays_node(&app, unit, nodes[&37]), "JumpStart plays");
        assert!(!plays_node(&app, unit, nodes[&127]), "Birth cut");
        assert_eq!(hold_bits(&app, unit) & 0x8, 0, "the jump cleared 0x8");
    }

    // FALLING_FAR latches Fall (40).
    {
        let mut app = app();
        let (unit, nodes) = spawn_lookup_unit(&mut app, &rows, 0);
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::net::FreshSpawn);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(127), "streamed in on Birth");
        assert_eq!(hold_bits(&app, unit) & 0x8, 0x8, "Birth arms 0x8");
        app.world_mut().entity_mut(unit).insert(MovementState {
            flags: move_flags::FALLING | move_flags::FALLING_FAR,
            speed: 4.7,
            ..Default::default()
        });
        advance(&mut app, 100);
        assert!(plays_node(&app, unit, nodes[&40]), "Fall plays");
        assert!(!plays_node(&app, unit, nodes[&127]), "Birth cut");
        assert_eq!(hold_bits(&app, unit) & 0x8, 0, "the fall cleared 0x8");
    }
}

/// The mount build plays the unit's mount animation directly (`0x73d7d5`, through `0x735820`),
/// interrupting a held Birth or Submerge (`0x73be5d`, `0x73be6d`) before the mount edge's re-pick
/// (`0x73d8f3`): both hand the base to Mount (91) and clear their bit.
#[test]
fn mounting_during_a_held_birth_or_submerge_interrupts_it() {
    let mount_it = |app: &mut App, unit: Entity, state: u32| {
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_BYTES_1, state),
                (benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID, 2404),
            ])));
    };
    // Birth (127) held on 0x8.
    {
        let mut app = app();
        let rows = [(0u16, 4.0f32, true), (127, 1.0, false), (91, 4.0, true)];
        let (unit, nodes) = spawn_lookup_unit(&mut app, &rows, 0);
        app.world_mut()
            .entity_mut(unit)
            .insert(crate::net::FreshSpawn);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(127));
        assert_eq!(hold_bits(&app, unit) & 0x8, 0x8, "Birth held");
        mount_it(&mut app, unit, 0);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(91), "the mount build plays Mount");
        assert!(plays_node(&app, unit, nodes[&91]));
        assert!(!plays_node(&app, unit, nodes[&127]), "Birth cut");
        assert_eq!(hold_bits(&app, unit) & 0x8, 0, "0x8 cleared");
    }
    // Submerge (201) held on 0x400000.
    {
        let mut app = app();
        let rows = [(0u16, 4.0f32, true), (201, 2.0, false), (91, 4.0, true)];
        let (unit, nodes) = spawn_lookup_unit(&mut app, &rows, 9);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(201), "entered Submerge");
        assert_eq!(
            hold_bits(&app, unit) & 0x40_0000,
            0x40_0000,
            "Submerge held"
        );
        mount_it(&mut app, unit, 9);
        app.update();
        assert_eq!(gait_of(&app, unit), Some(91), "the mount build plays Mount");
        assert!(plays_node(&app, unit, nodes[&91]));
        assert!(!plays_node(&app, unit, nodes[&201]), "Submerge cut");
        assert_eq!(hold_bits(&app, unit) & 0x40_0000, 0, "0x400000 cleared");
    }
}

/// The cast clear's re-pick (`0x7fec7a`) is an unconditional call to `0x73ac30` under the precast
/// kit's columns (`0x7fec68`): a kit with `rearms_base` and no CastHold (its start -1 and no
/// anim) still re-picks, cutting an unheld one-shot such as Emerge (224) to Stand.
#[test]
fn a_cast_clear_kit_with_no_casting_hold_re_picks_over_the_one_shot() {
    let mut app = app();
    let (unit, nodes) = spawn_submerger(&mut app, false, true);
    app.update();
    set_stand_state(&mut app, unit, 9);
    app.update();
    advance(&mut app, 2500);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(202));
    set_stand_state(&mut app, unit, 0);
    app.update();
    assert_eq!(gait_of(&app, unit), Some(224), "leaving 9 plays Emerge");
    assert_eq!(hold_bits(&app, unit) & 0x40_0008, 0, "Emerge holds nothing");
    assert!(
        app.world().entity(unit).get::<CastHold>().is_none(),
        "no cast hold"
    );
    super::super::RepickBy::ALWAYS.stamp_at(app.world_mut(), unit, 1);
    app.update();
    assert_eq!(
        gait_of(&app, unit),
        Some(0),
        "the cast clear re-picks Stand"
    );
    assert!(plays_node(&app, unit, nodes[&0]));
    assert!(!plays_node(&app, unit, nodes[&224]), "Emerge cut");
}

/// Stand, Run, a cast with its torso twin and a looping dance, each 1 s, on a real graph.
fn stand_kit_unit(app: &mut App) -> Entity {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    let clips = [(0, true), (5, true), (54, false), (69, true), (54, false)];
    let handles: Vec<_> = clips
        .iter()
        .map(|_| {
            let mut c = AnimationClip::default();
            c.set_duration(1.0);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut own: Vec<_> = clips[..4]
        .iter()
        .zip(&nodes)
        .map(|(&(id, looping), &node)| AnimClip {
            node,
            ..clip(id, 0, looping)
        })
        .collect();
    own[2].upper_node = Some(nodes[4]);
    let unit = app
        .world_mut()
        .spawn((
            ModelAnimations {
                graph: graph.clone(),
                clips: own,
                ..caster_model()
            },
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph),
            AnimDriver::default(),
            MovementState::default(),
        ))
        .id();
    app.update();
    unit
}

fn kit_anim(app: &mut App, unit: Entity, anim_id: u16, play: u8) {
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id,
        seq: 1,
        via_player: false,
        play: super::super::AnimPlayFlags(play),
    });
    app.update();
}

/// The clip on bone 0 and its elapsed time.
fn base_clip(app: &App, unit: Entity) -> (u16, f32) {
    let e = app.world().entity(unit);
    let node = e
        .get::<AnimationTransitions>()
        .unwrap()
        .get_main_animation()
        .unwrap();
    let anims = e.get::<ModelAnimations>().unwrap();
    let id = anims.clips.iter().find(|c| c.node == node).unwrap().anim_id;
    let player = e.get::<AnimationPlayer>().unwrap();
    (id, player.animation(node).unwrap().elapsed())
}

/// A play of the id already on bone 0 arms nothing (`0x738000`), so an idle unit's Stand runs on,
/// and the state stage's re-pick leaves the gait it picks again alone.
#[test]
fn a_kits_stand_leaves_a_standing_or_running_unit_on_its_clock() {
    let mut app = app();
    let unit = stand_kit_unit(&mut app);
    advance(&mut app, 300);
    kit_anim(&mut app, unit, 0, super::super::AnimPlayFlags::LATCHES);
    let (id, at) = base_clip(&app, unit);
    assert!(id == 0 && at > 0.3, "Stand at {at}");
    assert_eq!(driver(&app, unit).special_idle(), None, "no latch stays");

    drive(&mut app, unit);
    app.update();
    advance(&mut app, 300);
    app.world_mut()
        .write_message(super::super::BaseAnimRecompute {
            entity: unit,
            anim_id: 0,
            play: Default::default(),
        });
    app.update();
    app.update();
    let (id, at) = base_clip(&app, unit);
    assert!(id == 5 && at > 0.3, "Run at {at}");
}

/// The latch a cast kit's Stand takes (`0x73b397`) goes with that play (`0x73bcfa`), not with the
/// idle Stand after it, or no later cast would show its hold (`0x7224dc`).
#[test]
fn a_latched_stand_goes_with_its_own_play() {
    let mut app = app();
    let unit = stand_kit_unit(&mut app);
    kit_anim(&mut app, unit, 54, 0);
    kit_anim(&mut app, unit, 0, super::super::AnimPlayFlags::LATCHES);
    assert_eq!(driver(&app, unit).special_idle(), Some(0));
    for _ in 0..5 {
        advance(&mut app, 300);
    }
    assert_eq!(base_clip(&app, unit).0, 0);
    assert_eq!(driver(&app, unit).special_idle(), None);
}

/// Stand over a cast on the torso does not play: the cast moves down to bone 0 where it was
/// (`0x739067`).
#[test]
fn a_kits_stand_moves_a_torso_cast_down_to_the_base() {
    let mut app = app();
    let unit = stand_kit_unit(&mut app);
    drive(&mut app, unit);
    app.update();
    kit_anim(&mut app, unit, 54, 0);
    assert!(driver(&app, unit).overlay.is_some_and(|ov| ov.id == 54));
    advance(&mut app, 400);
    kit_anim(&mut app, unit, 0, 0);
    let (id, _) = base_clip(&app, unit);
    let e = app.world().entity(unit);
    let node = e
        .get::<AnimationTransitions>()
        .unwrap()
        .get_main_animation();
    let player = e.get::<AnimationPlayer>().unwrap();
    let at = player.animation(node.unwrap()).unwrap().seek_time();
    assert!(id == 54 && at > 0.4, "the cast at {at}");
    // The torso plays on beside it (`0x73908f`, `0x73804b`).
    assert!(driver(&app, unit).overlay.is_some_and(|ov| ov.id == 54));
}

/// A passenger whose seat has a lower anim keeps it under a kit's Stand (`0x738ee2`).
#[test]
fn a_kits_stand_leaves_a_seated_passenger_seated() {
    let mut app = app();
    let unit = stand_kit_unit(&mut app);
    // Stand with a torso twin too, as the characters have.
    let mut body = app.world_mut().entity_mut(unit);
    let mut anims = body.get_mut::<ModelAnimations>().unwrap();
    anims.clips[0].upper_node = anims.clips[2].upper_node;
    app.world_mut()
        .entity_mut(unit)
        .insert(crate::vehicle::SeatPose {
            lower: [None, Some(69)],
            seated_lower: true,
            ..Default::default()
        });
    app.update();
    app.update();
    assert_eq!(base_clip(&app, unit).0, 69);
    kit_anim(&mut app, unit, 0, 0);
    assert_eq!(base_clip(&app, unit).0, 69);
    assert!(driver(&app, unit).overlay.is_none());
}

/// The setter refuses state 2 for a player of a class flagged `0x8` (`0x736d75`-`0x736dc2`), the
/// server byte's call included (`0x737b05`): a paladin keeps state 1 and sends nothing, a warrior
/// takes it.
#[test]
fn a_relic_class_never_takes_the_ranged_state() {
    const PALADIN: u32 = 2;
    const WARRIOR: u32 = 1;
    let data = benilla_formats::wow_data_or_skip!();
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    let classes = benilla_formats::load_chr_classes(&mut chain).expect("ChrClasses");
    let store = |class: u32, sheath: u32| {
        crate::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (benilla_protocol::field::FIELD_UNIT_BYTES_0, class << 8),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_BYTES_2, sheath),
        ]))
    };
    for (class, ranged) in [(PALADIN, 1u8), (WARRIOR, 2)] {
        let mut app = app();
        let (tx, rx) = crossbeam_channel::unbounded();
        app.insert_resource(NetCommands(tx));
        app.insert_resource(crate::chr_classes::ChrClassTable(classes.clone()));
        let (unit, _) = spawn_on_clips(&mut app, catalog(), &[(0, true)]);
        app.world_mut()
            .entity_mut(unit)
            .insert((crate::net::SelfPlayer, store(class, 1)));
        app.update();
        let sheath = |app: &App| {
            app.world()
                .entity(unit)
                .get::<AnimDriver>()
                .unwrap()
                .sheath_state()
        };
        app.world_mut().write_message(SheathRequest {
            entity: unit,
            state: 2,
        });
        app.update();
        assert_eq!(sheath(&app), Some(ranged), "class {class}: the request");
        let sent: Vec<u32> = rx
            .try_iter()
            .filter_map(|c| match c {
                crate::net::ClientCommand::SetSheathed { state } => Some(state),
                _ => None,
            })
            .collect();
        assert_eq!(sent, if ranged == 2 { vec![2] } else { vec![] });
        // The byte changes away and back to 2.
        for byte in [1, 2] {
            app.world_mut().entity_mut(unit).insert(store(class, byte));
            app.update();
        }
        assert_eq!(sheath(&app), Some(ranged), "class {class}: the server byte");
    }
}

/// While the base plays an unarmed anim the setter resolves a stow of a held weapon back to melee
/// (`0x736d39`-`0x736d6f`), so the request changes nothing.
#[test]
fn an_unarmed_anim_keeps_the_weapon_drawn_through_a_stow() {
    let row = |behavior: u16| AnimEntry {
        weapon_flags: 0,
        fallback: 0,
        flags: 0,
        behavior,
        tier: 0,
    };
    // AttackUnarmed, or Attack1H, which is not an unarmed anim with the main hand full.
    for (anim, want) in [(16u16, 1u8), (17, 0)] {
        let mut app = app();
        let catalog = AnimData(AnimDataCatalog::from_rows([(0, row(0)), (anim, row(anim))]));
        let (unit, _) = spawn_on_clips(&mut app, catalog, &[(0, true), (anim, false)]);
        app.world_mut().entity_mut(unit).insert((
            Wielded {
                main: Some((2, 7)),
                ..Default::default()
            },
            crate::net::ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_BYTES_2, 1),
            ])),
        ));
        app.update();
        app.world_mut().write_message(EmoteAnim {
            entity: unit,
            anim_id: anim,
            seq: 1,
            via_player: false,
            play: Default::default(),
        });
        app.update();
        app.world_mut().write_message(SheathRequest {
            entity: unit,
            state: 0,
        });
        app.update();
        let drv = app.world().entity(unit).get::<AnimDriver>().unwrap();
        assert_eq!(drv.sheath_anim(), Some(anim), "the clip is still playing");
        assert_eq!(drv.sheath_state(), Some(want), "anim {anim}");
    }
}

/// The reconcile's calls reach the setter for the state already held (`0x7383cf`): AttackUnarmed's
/// `0x10` stow of a sheathed sword is rewritten to melee there and draws it.
#[test]
fn an_unarmed_anims_stow_draws_a_sheathed_weapon() {
    let row = |behavior: u16, weapon_flags: u32| AnimEntry {
        weapon_flags,
        fallback: 0,
        flags: 0,
        behavior,
        tier: 0,
    };
    let mut app = app();
    let catalog = AnimData(AnimDataCatalog::from_rows([
        (0, row(0, 0)),
        (16, row(16, 0x10)),
    ]));
    let (unit, _) = spawn_on_clips(&mut app, catalog, &[(0, true), (16, false)]);
    app.world_mut().entity_mut(unit).insert((
        Wielded {
            main: Some((2, 7)),
            ..Default::default()
        },
        crate::net::ObjectStore(ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_HEALTH,
            100,
        )])),
    ));
    app.update();
    let sheath = |app: &App| {
        app.world()
            .entity(unit)
            .get::<AnimDriver>()
            .unwrap()
            .sheath_state()
    };
    assert_eq!(sheath(&app), Some(0), "stowed on Stand");
    app.world_mut().write_message(EmoteAnim {
        entity: unit,
        anim_id: 16,
        seq: 1,
        via_player: false,
        play: Default::default(),
    });
    app.update();
    assert_eq!(sheath(&app), Some(1));
}

/// Adds the scene's key walk after the clocks' advance to a driver harness, with what it reads.
fn walk_keys(app: &mut App) {
    app.init_asset::<benilla_assets::WmoModel>()
        .init_resource::<benilla_world::occlusion::WorldCulling>()
        .init_resource::<benilla_world::schedule::WorldLive>()
        .init_resource::<benilla_world::view::ViewDistance>()
        .add_message::<crate::creature_anim::AnimSoundEvent>();
    crate::scene_keys::plugin(app);
    app.configure_sets(
        PostUpdate,
        crate::go_anim::AnimKeyFire
            .after(bevy::animation::transition::expire_completed_transitions),
    );
}

/// The keys fired since the last call.
fn keys_fired(app: &mut App) -> Vec<[u8; 4]> {
    app.world_mut()
        .resource_mut::<Messages<crate::creature_anim::AnimSoundEvent>>()
        .drain()
        .map(|k| k.ident)
        .collect()
}

/// One key of a clip at `time`.
fn key(time: f32, ident: &[u8; 4]) -> benilla_assets::ClipEvent {
    benilla_assets::ClipEvent {
        time,
        ident: *ident,
        data: 0,
        bone: 0,
        offset: Vec3::ZERO,
        point: Vec3::ZERO,
    }
}

/// A unit whose looping Stand (0) and one-shot cast (54), with its masked twin, are a second long with keys at 0 and 0.5.
fn keyed_unit(app: &mut App) -> (Entity, Vec<AnimationNodeIndex>) {
    use bevy::animation::graph::{AnimationGraph, AnimationGraphHandle};
    use bevy::animation::AnimationClip;

    let handles: Vec<_> = (0..3)
        .map(|_| {
            let mut c = AnimationClip::default();
            c.set_duration(1.0);
            app.world_mut()
                .resource_mut::<Assets<AnimationClip>>()
                .add(c)
        })
        .collect();
    let (graph, nodes) = AnimationGraph::from_clips(handles);
    let graph = app
        .world_mut()
        .resource_mut::<Assets<AnimationGraph>>()
        .add(graph);
    let mut stand = clip(0, 0, true);
    stand.node = nodes[0];
    stand.replay = (1, 1);
    stand.events = vec![key(0.0, b"$CSS"), key(0.5, b"$CAH")].into();
    let mut cast = clip(54, 0, false);
    cast.node = nodes[1];
    cast.upper_node = Some(nodes[2]);
    cast.events = vec![key(0.0, b"$CSS"), key(0.5, b"$CAH")].into();
    let unit = app
        .world_mut()
        .spawn((
            ModelAnimations {
                graph: graph.clone(),
                clips: vec![stand, cast],
                hand_close: [None, None],
                playable_animation_lookup: Vec::new(),
                animation_lookup: Vec::new(),
                global_bones: Vec::new(),
                first_seq: None,
                pose: Default::default(),
            },
            AnimationPlayer::default(),
            AnimationTransitions::new(),
            AnimationGraphHandle(graph),
            AnimDriver::default(),
            GlobalTransform::default(),
        ))
        .id();
    (unit, nodes)
}

/// A loop re-picked to the variation it was playing fires each key clear of the end once a pass (`0x826bf4`).
#[test]
fn a_loop_repicked_to_the_same_variation_fires_each_key_once_a_pass() {
    // Even steps, and steps whose wrap lands past the next frame's, which reads as a wrap again.
    for steps in [&[16u64][..], &[33, 7, 21, 5]] {
        let mut app = app();
        walk_keys(&mut app);
        let (unit, nodes) = keyed_unit(&mut app);
        let (mut fired, mut arms, mut last) = (Vec::new(), 0, f32::MAX);
        for step in steps.iter().cycle().take(6000 / steps.len()) {
            advance(&mut app, *step);
            fired.extend(keys_fired(&mut app));
            let player = app.world().get::<AnimationPlayer>(unit).unwrap();
            let elapsed = player.animation(nodes[0]).unwrap().elapsed();
            arms += u32::from(elapsed < last);
            last = elapsed;
        }
        assert!(arms > 10, "the node is armed again each window: {arms}");
        let count = |ident: &[u8; 4]| fired.iter().filter(|k| *k == ident).count();
        assert!(fired.len() > 20, "{} keys", fired.len());
        for pair in fired.chunks(2) {
            assert_eq!(pair[0], *b"$CSS", "a pass opens with its head key");
            assert!(pair.len() < 2 || pair[1] == *b"$CAH", "then its hit key");
        }
        assert!(count(b"$CSS").abs_diff(arms as usize) <= 1, "one a pass");
    }
}

/// Gives the keyed unit's Stand the keys `times`, `$CSS` at 0 and `$CAH` elsewhere.
fn rekey(app: &mut App, unit: Entity, times: &[f32]) {
    let mut anims = app.world_mut().get_mut::<ModelAnimations>(unit).unwrap();
    let keys = times
        .iter()
        .map(|&t| key(t, if t == 0.0 { b"$CSS" } else { b"$CAH" }));
    anims.clips[0].events = keys.collect::<Vec<_>>().into();
}

/// A pass's end drops the keys of its frame (`0x82e7d6`) but one on the end's own millisecond (`0x832384`).
#[test]
fn a_pass_end_drops_the_keys_of_its_frame() {
    for (time, kept) in [(0.95, false), (0.999, true), (0.89, true)] {
        let mut app = app();
        walk_keys(&mut app);
        let (unit, _) = keyed_unit(&mut app);
        rekey(&mut app, unit, &[time]);
        app.update();
        let fired: usize = (0..50)
            .map(|_| {
                advance(&mut app, 100);
                keys_fired(&mut app).len()
            })
            .sum();
        assert_eq!(fired > 0, kept, "a key at {time}: {fired}");
        assert!(!kept || fired >= 4, "one a pass at {time}: {fired}");
    }
}

/// A re-picked loop's head key fires in its new arm's frame (`0x826bde`), each frame for a clip shorter than one.
#[test]
fn a_repicked_loop_fires_its_head_key_in_its_arms_frame() {
    for (step, short) in [(100, false), (1200, true)] {
        let mut app = app();
        walk_keys(&mut app);
        let (unit, nodes) = keyed_unit(&mut app);
        rekey(&mut app, unit, &[0.0]);
        app.update();
        app.update();
        keys_fired(&mut app);
        let (mut arms, mut last) = (0, f32::MAX);
        for frame in 0..30 {
            advance(&mut app, step);
            let player = app.world().get::<AnimationPlayer>(unit).unwrap();
            let elapsed = player.animation(nodes[0]).unwrap().elapsed();
            let armed = short || elapsed < last;
            last = elapsed;
            let heads = keys_fired(&mut app).len();
            if frame > 0 {
                assert_eq!(heads, usize::from(armed), "frame {frame} of {step} ms");
                arms += u32::from(armed);
            }
        }
        assert!(arms > 1, "{arms} arms");
    }
}

/// A loop played reversed (`0x826b00` mode 1) fires each key once a pass, over its window's end too.
#[test]
fn a_reversed_loop_fires_each_key_once_a_pass() {
    use super::super::AnimPlayFlags as P;
    let mut app = app();
    walk_keys(&mut app);
    let catalog = fallback_catalog(&[(0, 0, 0), (50, 0, 0), (189, 50, 0x10)]);
    let (unit, nodes) = spawn_on_clips(&mut app, catalog, &[(0, true), (50, true)]);
    let mut anims = app.world_mut().get_mut::<ModelAnimations>(unit).unwrap();
    anims.clips[1].events = vec![key(0.3, b"$CAH"), key(0.6, b"$CSS")].into();
    app.world_mut().entity_mut(unit).insert((
        state_kit(189, P::RAW | P::NO_TIER),
        GlobalTransform::default(),
    ));
    app.update();
    app.update();
    keys_fired(&mut app);
    let mut fired = Vec::new();
    for _ in 0..300 {
        advance(&mut app, 16);
        fired.extend(keys_fired(&mut app));
    }
    let (speed, _) = speed_and_time(&app, unit, nodes[&50]).expect("the fallback plays");
    assert!(speed < 0.0, "reversed: {speed}");
    assert!(fired.len() >= 8, "{fired:?}");
    for pair in fired.chunks(2) {
        assert_eq!(pair[0], *b"$CSS", "{fired:?}");
        assert!(pair.len() < 2 || pair[1] == *b"$CAH", "{fired:?}");
    }
}

/// The keys of a little under a second of frames.
fn play_out(app: &mut App) -> Vec<[u8; 4]> {
    let mut fired = Vec::new();
    for _ in 0..60 {
        advance(app, 16);
        fired.extend(keys_fired(app));
    }
    fired
}

/// A clip moved to a key bone played before goes on from its place (`0x739067`): only the keys ahead fire, once.
#[test]
fn a_clip_moved_onto_a_used_key_bone_fires_only_the_keys_ahead() {
    // Where the moved clip stands, and the `$CAH` keys (at 0.5 s) still to come.
    for (at, ahead) in [(0.71, 0), (0.1, 1), (0.499, 1)] {
        let mut app = app();
        walk_keys(&mut app);
        let (unit, nodes) = keyed_unit(&mut app);
        app.world_mut()
            .entity_mut(unit)
            .remove::<AnimationTransitions>();
        // The key bone's earlier play, scanned most of its way.
        let arm = |app: &mut App, from_base: Option<f32>| {
            let mut e = app.world_mut().entity_mut(unit);
            let anims = e.get::<ModelAnimations>().unwrap().clone();
            let mut drv = e.take::<AnimDriver>().unwrap();
            let mut player = e.take::<AnimationPlayer>().unwrap();
            drv.overlay = None;
            let mut tr = AnimationTransitions::new();
            let base = tr.play(&mut player, nodes[1], std::time::Duration::ZERO);
            base.seek_to(from_base.unwrap_or(0.0));
            let split = super::select::SplitState::default();
            let moved = super::transplant_up(
                &mut drv,
                &mut player,
                &tr,
                &anims,
                None,
                unit,
                54,
                5,
                &split,
            );
            assert!(moved, "the cast moves up");
            player.stop(nodes[1]);
            e.insert((drv, player));
        };
        arm(&mut app, None);
        assert_eq!(play_out(&mut app), [*b"$CSS", *b"$CAH"], "the first play");
        arm(&mut app, Some(at));
        assert_eq!(play_out(&mut app), vec![*b"$CAH"; ahead], "moved at {at} s");
    }
}

/// A one-shot armed again in mid-clip starts its keys over, and none it had yet to reach fires at the cut.
#[test]
fn a_clip_restarted_in_mid_play_fires_no_key_it_never_reached() {
    let mut app = app();
    walk_keys(&mut app);
    let (unit, nodes) = keyed_unit(&mut app);
    let mut e = app.world_mut().entity_mut(unit);
    let mut tr = e.take::<AnimationTransitions>().unwrap();
    e.insert(AnimDriver::playing_gait(54));
    let restart = |app: &mut App, tr: &mut AnimationTransitions| {
        let mut player = app.world_mut().get_mut::<AnimationPlayer>(unit).unwrap();
        tr.play(&mut player, nodes[1], std::time::Duration::ZERO);
    };
    let mut fired = Vec::new();
    for _ in 0..4 {
        restart(&mut app, &mut tr);
        for _ in 0..20 {
            advance(&mut app, 16);
            fired.extend(keys_fired(&mut app));
        }
    }
    assert_eq!(fired, [*b"$CSS"; 4], "cut at 0.32 s, short of the hit key");
    fired.clear();
    restart(&mut app, &mut tr);
    fired.extend(play_out(&mut app));
    assert_eq!(fired, [*b"$CSS", *b"$CAH"]);
}

/// The key bone's blended re-arm meets 12340's one cross-fade rule (`0x826c95`-`0x826d45`): a
/// running fade whose λ is above one half keeps its outgoing pose and window, and one at one half
/// takes the live primary as its outgoing pose over the incoming clip's window. The pane's turn
/// meets the same rule ([`super::super::select::keeps_running_fade`]).
#[test]
fn a_key_bone_re_arm_keeps_a_fade_above_half_and_reseeds_one_at_half() {
    use super::super::{Overlay, OverlayFade};
    let node = AnimationNodeIndex::new;
    let overlay = |n| Overlay {
        node: node(n),
        id: 0,
        looping: false,
        passes: 1,
        picked: false,
        kit: false,
        lifted: false,
    };
    let mut player = AnimationPlayer::default();
    // 90% of the window left: λ = (3 − 1.8)·0.81 = 0.972.
    let mut drv = AnimDriver {
        overlay: Some(overlay(2)),
        overlay_fade: Some(OverlayFade {
            out: Some(node(1)),
            left: 0.9,
            total: 1.0,
        }),
        ..Default::default()
    };
    super::retire_overlay(&mut drv, &mut player, 0.25);
    let kept = drv.overlay_fade.expect("the running fade stays");
    assert_eq!(kept.out, Some(node(1)), "the old outgoing pose stays");
    assert_eq!(
        (kept.left, kept.total),
        (0.9, 1.0),
        "and so does its window"
    );

    // Half the window left: λ = (3 − 1)·0.25 = 0.5, which re-seeds.
    let mut drv = AnimDriver {
        overlay: Some(overlay(3)),
        overlay_fade: Some(OverlayFade {
            out: Some(node(1)),
            left: 0.5,
            total: 1.0,
        }),
        ..Default::default()
    };
    super::retire_overlay(&mut drv, &mut player, 0.25);
    let seeded = drv.overlay_fade.expect("a new fade");
    assert_eq!(
        seeded.out,
        Some(node(3)),
        "the live primary is the outgoing pose"
    );
    assert_eq!((seeded.left, seeded.total), (0.25, 0.25));
}
