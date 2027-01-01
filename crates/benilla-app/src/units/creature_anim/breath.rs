//! Breath: what a unit puffs from its mouth on `$BTH`, drunk bubbles, underwater bubbles or cold
//! vapour.
//!
//! The classifier (`0x71fa90`) runs on every unit and caches its verdict for 10 s
//! ([`classify_breath`]): submerged when the surface is more than `5.0 + boxHeight × scale` over
//! the feet, with the height of the unit's M2 header box (`0x713f69`, not the collision box), else
//! cold in a cold area (`AreaTable.Flags & 0x1`, inherited one hop from the parent zone unless the
//! leaf sets `0x2`; weather and indoors play no part). On `$BTH` the handler (`0x732cc9`) runs
//! `drunk → underwater → cold → nothing`, exclusively ([`fire_breath`]), testing drunk then and
//! there; each effect is a one-shot at the mouth. `$BTH` is authored across the idle family and
//! nothing latches it, so the effect recurs with every idle loop. The handler's first gate
//! (`0x4d37c0` is 1) never closes: the object manager is only ever made with 0 there (`0x4d778c`).
//!
//! Not built: a WMO interior area for any unit but the player.
//!
//! Deviation: a new puff inside the last one's clip is declined instead of replacing it, because
//! one-shot effects carry no reap key; either way two of one effect never overlap.

use std::collections::HashMap;

use benilla_protocol::{EntityKind, ObjectFields};
use benilla_world::world_point::Subject;
use bevy::prelude::*;

use crate::game_world::area::AreaTableRes;
use crate::units::entities::spell_fx::{KeyKitFx, SpellFx};
use crate::units::entities::{BoneAttach, Creatures};
use crate::units::unit_liquid::UnitLiquids;
use benilla_session::net::{NetEntity, ObjectStore, SelfPlayer};

use super::events::AnimSoundEvent;
use super::spell_visual::{FxClass, FxSlot, FxStage, SpellKitFx, SpellVisuals};

/// The breath event.
const BTH: [u8; 4] = *b"$BTH";

/// Hardcoded effects 7, 2 and 3 (`0xada764`): `SpellVisualEffectName` rows 1223
/// (`Spells\\Bubble_Drunk`), 108 (`Particles\\Bubbles`) and 107 (`Particles\\ColdBreath`).
const DRUNK_EFFECT: &str = "HARDCODED Inebriated Bubbles";
const UNDERWATER_EFFECT: &str = "HARDCODED Breath Underwater";
const COLD_EFFECT: &str = "HARDCODED Breath Cold";

/// The attach tag of all three (`0xa32af4`), a raw M2 `AttachmentID`: resolve it through the
/// model's `attachment_lookup`, never use it as an index (17 on HumanMale, 2 on Wolf).
const BREATH_ATTACH: u16 = 0x11;

/// A model without the mouth takes the effect at its base (`0x6f92e6`-`0x6f9302`).
const BASE_ATTACH: u16 = 0x13;

/// `[unit+0x9bc] = now + 0x2710`: a unit is reclassified at most every 10 s.
const RECLASSIFY_SECS: f32 = 10.0;

/// The surface is strictly more than this plus the unit's height over its feet (`0x9ebf34`).
const SUBMERGED_OVER: f32 = 5.0;

/// The larger of the drunk byte and `PLAYER_FAKE_INEBRIATION`, capped at 100, times `0.01f`
/// (`0x4f7290`), is not under 0.5 (`0x732d09`): in the client's double precision 50 falls short.
fn drunk(player: &ObjectFields) -> bool {
    let byte = i32::from(player.player_drunk_byte().unwrap_or(0));
    let value = byte.max(player.player_fake_inebriation()).min(100);
    f64::from(value) * f64::from(0.01_f32) >= 0.5
}

/// The client's `[unit+0xa30]` breath bits, at most one set.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Breath {
    /// Bit `0x20`: deep under a liquid.
    Underwater,
    /// Bit `0x40`: a cold area.
    Cold,
    /// Neither bit.
    None,
}

/// A unit's cached classification and its `[unit+0x9bc]` expiry.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(crate) struct BreathEnv {
    kind: Breath,
    stale_at: f32,
}

/// When each model's last puff of each effect started: the overlap guard.
#[derive(Resource, Default)]
pub(super) struct LastPuff(HashMap<(Entity, u32), f32>);

/// The classifier for each unit whose stamp expired; a new unit classifies at once.
pub(super) fn classify_breath(
    mut commands: Commands,
    time: Res<Time>,
    units: Query<(Entity, &NetEntity, Option<&BreathEnv>)>,
    self_units: Query<(), With<SelfPlayer>>,
    areas: Option<Res<AreaTableRes>>,
    world: benilla_world::world_point::WorldPoint,
    // A mount hangs under its rider, whose place alone the pre-animate sets.
    placed: benilla_world::rig_anim::AskedPlace,
    liquids: UnitLiquids,
    creatures: Option<Res<Creatures>>,
) {
    let Some(areas) = areas else {
        return; // no client data
    };
    let now = time.elapsed_secs();
    for (entity, net, env) in &units {
        // Units alone are classified, from their own update (`0x73dadc`).
        let unit = matches!(net.kind, EntityKind::Unit | EntityKind::Player);
        if !unit || env.is_some_and(|e| now < e.stale_at) {
            continue;
        }
        let Some(at) = placed.of(entity) else {
            continue;
        };
        let feet = at.translation();
        let depth = liquids
            .of_at(&world, Subject::Unit(entity), entity, feet)
            .map(|l| l.surface - feet.y);
        let submerged = match depth {
            Some(depth) if depth > SUBMERGED_OVER => {
                // The unit's own model and scale, mounted or not (`0x71fabf`); until it loads
                // the unit stays unclassified.
                let Some([min, max]) = net
                    .display_id
                    .and_then(|d| creatures.as_deref()?.loaded_box(d))
                else {
                    continue;
                };
                let scale = at.to_scale_rotation_translation().0.x;
                depth > SUBMERGED_OVER + (max.y - min.y) * scale
            }
            _ => false,
        };
        // The player's area includes the WMO interior claim; other units get the terrain's.
        let area = if self_units.contains(entity) {
            world.area()
        } else {
            world.area_id_under(feet)
        };
        // A submerged unit is not tested for cold (`0x71fb0f`).
        let kind = match area {
            _ if submerged => Breath::Underwater,
            Some(id) if areas.0.is_cold(id) => Breath::Cold,
            _ => Breath::None,
        };
        // try_insert: a streamed unit can despawn before the commands apply.
        commands.entity(entity).try_insert(BreathEnv {
            kind,
            stale_at: now + RECLASSIFY_SECS,
        });
    }
}

/// The `$BTH` handler. The puff goes on the model that fired the event (a rider's body, not the
/// mount), while the ladder reads the composite root's state.
pub(super) fn fire_breath(
    mut events: MessageReader<AnimSoundEvent>,
    time: Res<Time>,
    models: Query<&NetEntity>,
    parents: Query<&ChildOf>,
    roots: Query<(Option<&NetEntity>, Option<&ObjectStore>, Option<&BreathEnv>)>,
    bones: Query<&BoneAttach>,
    fx_models: Option<Res<SpellFx>>,
    visuals: Option<Res<SpellVisuals>>,
    creatures: Option<Res<Creatures>>,
    mut last: ResMut<LastPuff>,
    mut fx: MessageWriter<KeyKitFx>,
) {
    if events.is_empty() {
        return;
    }
    let (Some(visuals), Some(creatures)) = (visuals, creatures) else {
        return;
    };
    let now = time.elapsed_secs();
    for ev in events.read() {
        if ev.ident != BTH {
            continue;
        }
        // `CreatureModelData.Flags & 0x2` never breathes (skeletons, elementals, totems).
        let breathes = models
            .get(ev.entity)
            .ok()
            .and_then(|n| n.display_id)
            .is_none_or(|d| creatures.breathes(d));
        if !breathes {
            continue;
        }
        let mut root = ev.entity;
        while let Ok(child_of) = parents.get(root) {
            root = child_of.parent();
        }
        let Ok((net, store, env)) = roots.get(root) else {
            continue;
        };
        // The drunk test is a player's (`0x732cf5`) and made at the key; the other two are the
        // classifier's last verdict.
        let player = net.is_some_and(|n| n.kind == EntityKind::Player);
        let name = if player && store.is_some_and(|s| drunk(&s.0)) {
            DRUNK_EFFECT
        } else {
            match env.map(|e| e.kind) {
                Some(Breath::Underwater) => UNDERWATER_EFFECT,
                Some(Breath::Cold) => COLD_EFFECT,
                _ => continue,
            }
        };
        let Some((effect, path)) = visuals.0.hardcoded_effect(name) else {
            continue; // no such row, no breath
        };
        // The clip is one pass of the effect model's sequence; none is known until the model loads.
        let clip = fx_models
            .as_deref()
            .and_then(|f| f.pass_of(path))
            .unwrap_or(0.0);
        let key = (ev.entity, effect);
        if last.0.get(&key).is_some_and(|&t| now - t < clip) {
            continue;
        }
        last.0.insert(key, now);
        debug!("anim: $BTH — {path} at the mouth ({})", ev.entity);
        let tag = match bones.get(ev.entity) {
            Ok(b) if !b.points.contains_key(&BREATH_ATTACH) => BASE_ATTACH,
            _ => BREATH_ATTACH,
        };
        fx.write(KeyKitFx(SpellKitFx::Begin {
            entity: ev.entity,
            spell_id: 0,
            persistent: false,
            class: FxClass::Hold,
            // Destroyed at its first completion.
            stage: FxStage::OneShot,
            effects: vec![FxSlot {
                tag,
                effect,
                path: path.to_string(),
                scale: 1.0,
                attach: None,
                own_alpha: false,
                kit_id: 0,
                kit_anim: None,
            }],
        }));
    }
    // Forget despawned units.
    last.0.retain(|(e, _), _| models.contains(*e));
}

/// The overlap guard's resource; the systems run in `creature_anim`'s own chain.
pub(super) fn register(app: &mut App) {
    app.init_resource::<LastPuff>();
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::{AreaTableCatalog, AreaTableRow, CreatureCatalog, SpellVisualCatalog};
    use benilla_protocol::field::{FIELD_PLAYER_BYTES_3, FIELD_PLAYER_FAKE_INEBRIATION};
    use benilla_world::terrain_stream::CurrentArea;
    use std::time::Duration;

    const COLD_AREA: u32 = 1;
    const WARM_AREA: u32 = 2;
    /// The rows' ids, which tell the effects apart.
    const DRUNK: u32 = 1223;
    const UNDER: u32 = 108;
    const COLD: u32 = 107;

    /// Both systems over one display, 2 yd high, and a still liquid whose surface is at 0.
    struct Rig {
        world: World,
        schedule: Schedule,
    }

    impl Rig {
        fn new(area: u32) -> Self {
            let row = |flags| AreaTableRow {
                map_id: 0,
                zone_id: 0,
                explore_flag: 0,
                flags,
                faction_group_mask: 0,
                exploration_level: 0,
                name: String::new(),
                ambient_multiplier: 0.0,
            };
            let visuals = SpellVisualCatalog::from_tables(HashMap::new(), HashMap::new())
                .with_hardcoded(DRUNK_EFFECT, DRUNK, "drunk")
                .with_hardcoded(UNDERWATER_EFFECT, UNDER, "bubbles")
                .with_hardcoded(COLD_EFFECT, COLD, "cold");
            let mut world = World::new();
            benilla_world::world_point::init_world_point_resources(&mut world);
            benilla_world::world_point::lay_liquid_for_tests(
                &mut world,
                benilla_formats::LiquidKind::Still,
                0.0,
            );
            world.insert_resource(CurrentArea(Some(area)));
            world.insert_resource(AreaTableRes(AreaTableCatalog::from_rows(vec![
                (COLD_AREA, row(0x1)),
                (WARM_AREA, row(0)),
            ])));
            world.insert_resource(SpellVisuals(visuals));
            world.insert_resource(Creatures::sized_for_tests(
                CreatureCatalog::from_effect_scales([(1, 1.0, 1.0)]),
                [(1, [Vec3::ZERO, Vec3::new(1.0, 2.0, 1.0)])],
            ));
            world.init_resource::<Time>();
            world.init_resource::<LastPuff>();
            world.init_resource::<Messages<AnimSoundEvent>>();
            world.init_resource::<Messages<KeyKitFx>>();
            let mut schedule = Schedule::default();
            schedule.add_systems((classify_breath, fire_breath).chain());
            Self { world, schedule }
        }

        /// A body of `kind` with its feet `depth` under the surface.
        fn unit(&mut self, kind: EntityKind, depth: f32, fields: &[(u16, u32)]) -> Entity {
            let net = NetEntity {
                kind,
                display_id: Some(1),
                scale: 1.0,
            };
            let at = Transform::from_xyz(0.0, -depth, 0.0);
            let store = ObjectStore(ObjectFields::from_pairs(fields));
            // Ours, so the cold test reads the current area.
            self.world
                .spawn((net, at, GlobalTransform::from(at), store, SelfPlayer))
                .id()
        }

        fn player(&mut self, depth: f32, fields: &[(u16, u32)]) -> Entity {
            self.unit(EntityKind::Player, depth, fields)
        }

        /// The effect and attach tag each `$BTH` of `unit` plays.
        fn key(&mut self, unit: Entity) -> Option<(u32, u16)> {
            self.world.write_message(AnimSoundEvent {
                entity: unit,
                ident: BTH,
                data: 0,
                anim_id: 0,
                pos: None,
                effect: None,
            });
            self.schedule.run(&mut self.world);
            self.world
                .resource_mut::<Messages<AnimSoundEvent>>()
                .clear();
            let mut played = self.world.resource_mut::<Messages<KeyKitFx>>();
            let effects: Vec<_> = played
                .drain()
                .map(|fx| match fx.0 {
                    SpellKitFx::Begin { effects, .. } => (effects[0].effect, effects[0].tag),
                    _ => panic!("a breath only begins"),
                })
                .collect();
            assert!(effects.len() <= 1, "one rung: {effects:?}");
            effects.first().copied()
        }

        fn wait(&mut self, secs: f32) {
            let mut time = self.world.resource_mut::<Time>();
            time.advance_by(Duration::from_secs_f32(secs));
        }
    }

    fn byte(value: u32) -> (u16, u32) {
        (FIELD_PLAYER_BYTES_3, value << 8)
    }

    fn fake(value: i32) -> (u16, u32) {
        (FIELD_PLAYER_FAKE_INEBRIATION, value as u32)
    }

    #[test]
    fn each_rung_plays_its_own_effect_at_the_mouth() {
        let mouth = |effect| Some((effect, 0x11));
        let mut warm = Rig::new(WARM_AREA);
        let dry = warm.player(0.0, &[]);
        assert_eq!(warm.key(dry), None);
        let deep = warm.player(20.0, &[]);
        assert_eq!(warm.key(deep), mouth(UNDER));
        let drunk = warm.player(0.0, &[byte(80)]);
        assert_eq!(warm.key(drunk), mouth(DRUNK));
        let mut cold = Rig::new(COLD_AREA);
        let dry = cold.player(0.0, &[]);
        assert_eq!(cold.key(dry), mouth(COLD));
        // A submerged unit is not cold.
        let deep = cold.player(20.0, &[]);
        assert_eq!(cold.key(deep), mouth(UNDER));
    }

    #[test]
    fn a_drunk_player_shows_only_the_drunk_bubbles() {
        let mut rig = Rig::new(COLD_AREA);
        for depth in [0.0, 20.0] {
            let player = rig.player(depth, &[byte(80)]);
            assert_eq!(rig.key(player), Some((DRUNK, 0x11)), "{depth}");
        }
    }

    /// The larger of the byte and the fake value, over `50 * 0.01f`, which is under 0.5.
    #[test]
    fn either_drunk_value_counts_from_51() {
        let mut rig = Rig::new(WARM_AREA);
        for (fields, bubbles) in [
            (vec![byte(50)], false),
            (vec![byte(51)], true),
            (vec![fake(50)], false),
            (vec![fake(51)], true),
            (vec![byte(20), fake(80)], true),
            (vec![byte(80), fake(-100)], true),
            (vec![fake(300)], true),
        ] {
            let player = rig.player(0.0, &fields);
            assert_eq!(rig.key(player).is_some(), bubbles, "{fields:?}");
        }
    }

    #[test]
    fn a_creature_with_a_drunk_byte_does_not_bubble() {
        let mut rig = Rig::new(WARM_AREA);
        let creature = rig.unit(EntityKind::Unit, 0.0, &[byte(80), fake(80)]);
        assert_eq!(rig.key(creature), None);
    }

    /// 5 yd plus the 2 yd box at the unit's scale, strictly.
    #[test]
    fn submerged_is_strictly_deeper_than_five_yards_and_the_scaled_box() {
        let mut rig = Rig::new(COLD_AREA);
        for (scale, limit) in [(1.0, 7.0), (2.0, 9.0)] {
            for (depth, effect) in [(limit, COLD), (limit + 0.01, UNDER)] {
                let player = rig.player(depth, &[]);
                let at = Transform::from_xyz(0.0, -depth, 0.0).with_scale(Vec3::splat(scale));
                let mut unit = rig.world.entity_mut(player);
                unit.insert((at, GlobalTransform::from(at)));
                assert_eq!(rig.key(player), Some((effect, 0x11)), "{scale} {depth}");
            }
        }
    }

    /// Drunk is read at the key; the other two keep their verdict for 10 s.
    #[test]
    fn drunk_is_read_at_the_key_and_the_cold_verdict_is_kept() {
        let mut rig = Rig::new(COLD_AREA);
        let player = rig.player(0.0, &[]);
        assert_eq!(rig.key(player), Some((COLD, 0x11)));
        rig.world.insert_resource(CurrentArea(Some(WARM_AREA)));
        rig.wait(9.0);
        assert_eq!(rig.key(player), Some((COLD, 0x11)), "still cached");
        let mut store = rig.world.get_mut::<ObjectStore>(player).unwrap();
        store.0 = ObjectFields::from_pairs(&[byte(80)]);
        assert_eq!(rig.key(player), Some((DRUNK, 0x11)));
        let mut store = rig.world.get_mut::<ObjectStore>(player).unwrap();
        store.0 = ObjectFields::from_pairs(&[]);
        rig.wait(1.5);
        assert_eq!(rig.key(player), None, "reclassified");
    }

    #[test]
    fn no_second_puff_inside_the_pass_of_the_effect_played() {
        let mut rig = Rig::new(WARM_AREA);
        let mut fx = SpellFx::default();
        fx.load_for_tests("drunk", 2.0);
        fx.load_for_tests("bubbles", 3.333);
        rig.world.insert_resource(fx);
        for (depth, fields, pass) in [(0.0, vec![byte(80)], 2.0), (20.0, vec![], 3.333)] {
            let player = rig.player(depth, &fields);
            assert!(rig.key(player).is_some());
            rig.wait(pass - 0.1);
            assert_eq!(rig.key(player), None, "{pass}");
            rig.wait(0.2);
            assert!(rig.key(player).is_some(), "{pass}");
        }
    }

    #[test]
    fn a_model_without_the_mouth_takes_it_at_the_base() {
        let mut rig = Rig::new(COLD_AREA);
        for (points, tag) in [(vec![0x11, 0x13], 0x11), (vec![0xf, 0x13], 0x13)] {
            let player = rig.player(0.0, &[]);
            rig.world.entity_mut(player).insert(BoneAttach {
                points: points.iter().map(|&p| (p, (0, Vec3::ZERO))).collect(),
                markers: Default::default(),
            });
            assert_eq!(rig.key(player), Some((COLD, tag)));
        }
    }
}
