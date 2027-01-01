//! What a unit's key starts is started in the key's handler (`0x732650`), inside the scene's time
//! advance (`0x81c9c0` at `0x79ac08`): it plays from the frame's own time, in the frame that the
//! walk crosses the key.

use super::*;
use crate::units::creature_anim::{AnimSoundEvent, KeyEffects, SpellVisuals};
use crate::units::entities::spell_fx::{FxAttached, SpellFx};
use benilla_session::net::NetEntity;

const SWING: u16 = 16;
const DODGE: u16 = 30;
const WOUND: u16 = 9;
const SPURT: &str = "Particles\\Spurt.mdx";
const DISPLAY: u32 = 1;

/// A swing's outcome.
#[derive(Clone, Copy)]
struct Outcome {
    hit_info: u32,
    victim_state: u32,
    damage: u32,
}

const HIT: Outcome = Outcome {
    hit_info: 0x2,
    victim_state: 1,
    damage: 40,
};
const DODGED: Outcome = Outcome {
    hit_info: 0x2,
    victim_state: 2,
    damage: 0,
};

struct Duel {
    app: App,
    attacker: Entity,
    victim: Entity,
}

impl Duel {
    /// An attacker whose swing keys `$CPP` at 0.25 s and `$CAH` at 0.5 s, and its victim.
    fn of(outcome: Outcome) -> Self {
        let mut app = app();
        walk_keys(&mut app);
        let mut swing = clip(SWING, 1, false);
        swing.events = vec![key(0.25, b"$CPP"), key(0.5, b"$CAH")].into();
        let clips = vec![
            clip(0, 0, true),
            swing,
            clip(DODGE, 2, false),
            clip(WOUND, 3, false),
        ];
        let mut fighter = || {
            app.world_mut()
                .spawn((
                    ModelAnimations {
                        clips: clips.clone(),
                        playable_animation_lookup: Vec::new(),
                        animation_lookup: Vec::new(),
                        global_bones: Vec::new(),
                        first_seq: None,
                        pose: upper_pose(),
                    },
                    AnimPlayer::default(),
                    AnimDriver::default(),
                    crate::units::creature_anim::UnitAnimRng::default(),
                    Engaged(0),
                    NetEntity {
                        kind: benilla_protocol::EntityKind::Unit,
                        display_id: Some(DISPLAY),
                        scale: 1.0,
                    },
                    Transform::default(),
                    GlobalTransform::default(),
                ))
                .id()
        };
        let (attacker, victim) = (fighter(), fighter());
        app.update();
        let Outcome {
            hit_info,
            victim_state,
            damage,
        } = outcome;
        let swing = SwingMessage {
            attacker,
            victim: Some(victim),
            hit_info,
            victim_state,
            damage,
            blocked: 0,
            displayed: true,
            school: 1,
            seq: 1,
        };
        crate::units::creature_anim::impact::cache_swing(
            &mut app.world_mut().resource_mut(),
            swing,
        );
        app.world_mut().write_message(swing);
        Self {
            app,
            attacker,
            victim,
        }
    }

    /// Runs up to the frame that crosses `ident`, no further.
    fn until(&mut self, ident: &[u8; 4]) {
        keys_fired(&mut self.app);
        for _ in 0..60 {
            advance(&mut self.app, 16);
            if keys_fired(&mut self.app).contains(ident) {
                return;
            }
        }
        panic!("the swing never crossed {}", String::from_utf8_lossy(ident));
    }

    /// The start of each of `unit`'s plays of `anim`.
    fn starts(&self, unit: Entity, anim: u16) -> Vec<i64> {
        let unit = self.app.world().entity(unit);
        let clips = &unit.get::<ModelAnimations>().unwrap().clips;
        let player = unit.get::<AnimPlayer>().unwrap();
        player
            .armed_bones()
            .iter()
            .flat_map(|(_, bone)| [bone.current, bone.outgoing])
            .filter(|play| {
                play.clip
                    .is_some_and(|c| clips[usize::from(c)].anim_id == anim)
            })
            .map(|play| play.start_ms)
            .collect()
    }
}

#[test]
fn a_defense_plays_from_its_keys_own_frame() {
    let mut duel = Duel::of(DODGED);
    duel.until(b"$CPP");
    let now = clock_now(&duel.app);
    assert_eq!(duel.starts(duel.victim, DODGE), [now]);
}

#[test]
fn a_whiff_slows_its_swing_in_its_keys_own_frame() {
    let mut duel = Duel::of(DODGED);
    duel.until(b"$CPP");
    let rate = |duel: &Duel| speed_and_time(&duel.app, duel.attacker, 1).unwrap().0;
    assert_eq!(rate(&duel), 1.0);
    duel.until(b"$CAH");
    assert_eq!(rate(&duel), 0.5);
}

#[test]
fn a_hit_flinches_its_victim_in_its_keys_own_frame() {
    let mut duel = Duel::of(HIT);
    duel.until(b"$CPP");
    assert_eq!(duel.starts(duel.victim, WOUND), [] as [i64; 0]);
    duel.until(b"$CAH");
    let now = clock_now(&duel.app);
    assert_eq!(duel.starts(duel.victim, WOUND), [now]);
}

/// The spurt hangs on the victim in the key's frame, its model's sequence on the frame's time, and
/// that sequence's first key fires in the same walk (`0x832450`).
#[test]
fn a_hits_blood_is_on_its_victim_in_its_keys_own_frame() {
    use std::collections::HashMap;
    const SPURT_ID: u32 = 109;
    let mut duel = Duel::of(HIT);
    let app = &mut duel.app;
    crate::units::entities::spell_fx::attach_for_tests(app);
    crate::units::entities::key_effects(app);
    app.add_message::<crate::units::creature_anim::KeyWound>();
    app.world_mut()
        .entity_mut(duel.victim)
        .insert(crate::units::entities::VisualAttached);
    let mut pass = clip(0, 0, false);
    pass.events = vec![key(0.0, b"$SND")].into();
    app.world_mut()
        .resource_mut::<SpellFx>()
        .load_clips_for_tests(SPURT, vec![pass]);
    app.insert_resource(crate::units::creature_anim::blood::BloodTables(
        benilla_formats::BloodCatalog::from_rows([(1, [0, 2, 1])], [(1, [SPURT_ID; 4])]),
    ));
    app.insert_resource(SpellVisuals(
        benilla_formats::SpellVisualCatalog::from_tables_with_paths(
            HashMap::new(),
            HashMap::new(),
            HashMap::from([(SPURT_ID, SPURT.into())]),
        ),
    ));
    app.insert_resource(crate::units::entities::Creatures::from_catalog(
        benilla_formats::CreatureCatalog::from_footfalls([(DISPLAY, 0, -1, 0)]),
    ));
    app.configure_sets(PostUpdate, KeyEffects.before(step_player_clocks));
    duel.until(b"$CPP");
    assert!(!duel
        .app
        .world()
        .entity(duel.victim)
        .contains::<FxAttached>());
    let mut heard = duel
        .app
        .world()
        .resource::<Messages<AnimSoundEvent>>()
        .get_cursor_current();
    for _ in 0..60 {
        advance(&mut duel.app, 16);
        let keys = duel.app.world().resource::<Messages<AnimSoundEvent>>();
        let fired: Vec<_> = heard.read(keys).map(|k| (k.entity, k.ident)).collect();
        if fired.is_empty() {
            continue;
        }
        let victim = duel.app.world().entity(duel.victim);
        let root = victim
            .get::<FxAttached>()
            .and_then(FxAttached::first_root_for_tests)
            .expect("attached in the key's own step");
        let player = duel.app.world().get::<AnimPlayer>(root).unwrap();
        let start = player.root().unwrap().current.start_ms;
        assert_eq!(start, clock_now(&duel.app));
        // An effect's key is heard as its unit's (`0x6f7b00`).
        assert_eq!(fired, [(duel.attacker, *b"$CAH"), (duel.victim, *b"$SND")]);
        return;
    }
    panic!("the swing never landed");
}
