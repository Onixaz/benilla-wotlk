//! Our cast's tracking, the auto-move's mode 0: from the start of a spell with
//! [`ATTR_TRACK_TARGET`] our mover keeps turning toward the cast's unit, and pitches toward it
//! afloat ([`super::approach`]'s step, `0x7317a0`), until the cast ends. It shares the auto-move's
//! one cell, so whatever clears a walk or a follow clears it, and its arm ends either.

use bevy::prelude::*;

use crate::ui_host::script_calls::step_ran;
use benilla_session::net::{GuidIndex, ObjectStore, SelfPlayer};

use super::approach::{Approach, AutoMove};
use super::mover_sync::end_auto_move;

/// `Attributes`: the caster tracks its target through the cast (`0x806a16`).
pub(crate) const ATTR_TRACK_TARGET: u32 = 0x0040_0000;

/// Our start's tail (`0x806a10`-`0x806a55`): track the start's unit target, else the locked target.
pub(crate) fn start(world: &mut World, unit: Option<u64>) {
    let locked = world
        .get_resource::<crate::target::Selection>()
        .and_then(|s| s.guid);
    if let Some(guid) = unit.or(locked) {
        step_ran(world.run_system_cached_with(arm, guid));
    }
}

/// `0x72b4a0`'s target gate for type 0: in view and a unit (`0x72b4eb`, `0x72b50e`).
fn arm(
    In(guid): In<u64>,
    mut auto: AutoMove,
    index: Res<GuidIndex>,
    units: Query<(&Transform, &ObjectStore)>,
) {
    let unit = index.0.get(&guid).and_then(|&e| units.get(e).ok());
    if let Some((tf, _)) = unit.filter(|(_, s)| s.0.is_unit()) {
        auto.track_cast(guid, tf.translation);
    }
}

/// The running cast's interrupt (`0x72ed80`): its mask `[0xadac18]` is 1, mode 0 alone, so a walk
/// or a follow stands.
pub(crate) fn interrupted(world: &mut World) {
    if target(world).is_some() {
        end_auto_move(world);
    }
}

/// The end of our cast state of `spell_id`, launched or failed (`0x72e430`): with no channel on us
/// (`0x7fec09`) and the unit in view the tracking becomes one turn to where it stands
/// (`0x72e48f`-`0x72e500`), else it clears (`0x72e574` -> `0x72affa`), but not for the running
/// auto-repeat spell (`0x72e56e`).
pub(crate) fn cast_ended(world: &mut World, spell_id: u32) {
    let Some(guid) = target(world) else {
        return;
    };
    let channelling = world
        .query_filtered::<&ObjectStore, With<SelfPlayer>>()
        .iter(world)
        .any(|s| s.0.unit_channel_spell() != 0);
    if !channelling {
        step_ran(world.run_system_cached_with(face_once, guid));
    }
    let repeats = world
        .get_resource::<crate::spell::AutoRepeatActive>()
        .is_some_and(|a| a.0 == Some(spell_id));
    if target(world).is_some() && !repeats {
        end_auto_move(world);
    }
}

fn face_once(
    In(guid): In<u64>,
    mut auto: AutoMove,
    index: Res<GuidIndex>,
    places: Query<&Transform>,
) {
    if let Some(tf) = index.0.get(&guid).and_then(|&e| places.get(e).ok()) {
        auto.turn_to(tf.translation);
    }
}

fn target(world: &World) -> Option<u64> {
    world.get_resource::<Approach>()?.cast_target()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use benilla_protocol::messages::ObjectFields;
    use benilla_protocol::{field, EntityKind, SessionEvent};
    use bevy::time::{Real, TimeUpdateStrategy};

    use super::super::follow::{self, FollowState};
    use super::super::movement_net::{Outgoing, Sent};
    use super::super::{approach, mover_sync, Player};
    use super::*;
    use crate::spell::{AutoRepeatActive, PendingCast, PendingRecord};
    use benilla_session::net::{Embodied, Guid, MoveKind, NetEntity, SelfGuid};

    const ME: u64 = 0x10;
    const MOB: u64 = 0xF130_0000_0000_0099;
    const LOCKED: u64 = 0xF130_0000_0000_0077;
    const CHEST: u64 = 0xF110_0000_0000_0055;
    const TRACKS: u32 = 56641;
    const PLAIN: u32 = 133;
    const UNIT: u32 = 0x2;

    struct Rig {
        app: App,
        me: Entity,
    }

    fn unit(pairs: &[(u16, u32)]) -> ObjectStore {
        let mut all = vec![
            (field::FIELD_OBJECT_TYPE, 0x9),
            (field::FIELD_UNIT_HEALTH, 100),
            (field::FIELD_UNIT_MAXHEALTH, 100),
        ];
        all.extend_from_slice(pairs);
        ObjectStore(ObjectFields::from_pairs(&all))
    }

    impl Rig {
        /// The client with our body at the origin facing -Z, a unit to its right, a locked target
        /// to its left, and a chest.
        fn new() -> Self {
            let mut app = crate::game_plugins::schedule_tests::headless_client();
            let world = app.world_mut();
            world.insert_resource(TimeUpdateStrategy::ManualDuration(Duration::ZERO));
            let (tx, _) = crossbeam_channel::unbounded();
            world.insert_resource(benilla_session::net::NetCommands(tx));
            world.insert_resource(SelfGuid(Some(ME)));
            let row = |attributes| benilla_formats::SpellDisplay {
                attributes,
                ..Default::default()
            };
            let mut spells = crate::frames::action::Spells::empty_for_tests();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [(TRACKS, row(ATTR_TRACK_TARGET)), (PLAIN, row(0))]
                    .into_iter()
                    .collect(),
            );
            world.insert_resource(spells);
            let mut player = Player::default();
            super::super::driven::stand_at(&mut player, [0.0; 3]);
            world.insert_resource(player);
            world.init_resource::<super::super::camera::CameraControl>();
            world.init_resource::<super::super::view_subject::ViewSubject>();
            world.insert_resource(super::super::MoveSpeed {
                value: 7.0,
                env_override: false,
            });
            let me = world
                .spawn((
                    SelfPlayer,
                    Embodied,
                    Guid(ME),
                    Transform::default(),
                    unit(&[]),
                ))
                .id();
            world.resource_mut::<GuidIndex>().0.insert(ME, me);
            let mut rig = Self { app, me };
            rig.spawn(MOB, EntityKind::Unit, Vec3::new(10.0, 0.0, 0.0), unit(&[]));
            rig.spawn(
                LOCKED,
                EntityKind::Unit,
                Vec3::new(-10.0, 0.0, 0.0),
                unit(&[]),
            );
            let chest = ObjectStore(ObjectFields::from_pairs(&[(
                field::FIELD_OBJECT_TYPE,
                0x21,
            )]));
            rig.spawn(
                CHEST,
                EntityKind::GameObject,
                Vec3::new(5.0, 0.0, 0.0),
                chest,
            );
            rig
        }

        fn world(&mut self) -> &mut World {
            self.app.world_mut()
        }

        fn spawn(&mut self, guid: u64, kind: EntityKind, at: Vec3, store: ObjectStore) {
            let net = NetEntity {
                kind,
                display_id: None,
                scale: 1.0,
            };
            let world = self.world();
            let e = world
                .spawn((Guid(guid), net, Transform::from_translation(at), store))
                .id();
            world.resource_mut::<GuidIndex>().0.insert(guid, e);
        }

        fn lock(&mut self, guid: u64) {
            self.world().resource_mut::<crate::target::Selection>().guid = Some(guid);
        }

        fn place(&mut self, guid: u64, at: Vec3) {
            let e = self.world().resource::<GuidIndex>().0[&guid];
            self.world().get_mut::<Transform>(e).unwrap().translation = at;
        }

        fn store(&mut self, guid: u64, store: ObjectStore) {
            let e = self.world().resource::<GuidIndex>().0[&guid];
            self.world().entity_mut(e).insert(store);
        }

        fn packet(&mut self, ev: SessionEvent) {
            crate::net::handlers::dispatch(self.world(), vec![ev]);
        }

        fn start_with(&mut self, spell_id: u32, cast_flags: u32, target: Option<u64>, mask: u32) {
            self.packet(SessionEvent::SpellStart {
                caster: ME,
                cast_count: 4,
                spell_id,
                cast_flags,
                cast_time_ms: 2000,
                target,
                target_mask: mask,
                power: None,
                ammo_display_id: None,
                immunities: None,
            });
        }

        fn start(&mut self) {
            self.start_with(TRACKS, 0, Some(MOB), UNIT);
        }

        fn go(&mut self, cast_count: u8, cast_flags: u32) {
            self.packet(SessionEvent::SpellGo {
                caster: ME,
                cast_count,
                spell_id: TRACKS,
                cast_flags,
                server_time: 0,
                hits: vec![],
                misses: vec![],
                reflects: vec![],
                target: Some(MOB),
                go_target: None,
                target_mask: UNIT,
                src: None,
                dest: None,
                power: None,
                ammo: None,
                item_caster: None,
                trajectory: None,
                dest_counter: 0,
                points: vec![],
            });
        }

        fn fail(&mut self, other: bool) {
            self.packet(SessionEvent::SpellFailed {
                other,
                caster: ME,
                cast_count: 4,
                spell_id: TRACKS,
                reason: 0x28,
                wire_reason: 0x28,
            });
        }

        /// One 16 ms frame: the steers in the plugin's order, then the move queue to its packets.
        fn frame(&mut self) -> Vec<Outgoing> {
            let world = self.world();
            let step = Duration::from_millis(16);
            world.resource_mut::<Time<Real>>().advance_by(step);
            world.resource_mut::<Time>().advance_by(step);
            follow::steer_follow(world);
            approach::steer_approach(world);
            mover_sync::sync_tracking_bits(world);
            let now = crate::runtime::async_clock::now(world);
            super::super::driven::run_queue(&mut world.resource_mut::<Player>(), now).0
        }

        fn tracked(&self) -> Option<u64> {
            self.app.world().resource::<Approach>().cast_target()
        }

        fn faces_once(&self) -> bool {
            let approach = self.app.world().resource::<Approach>();
            approach.active() && approach.tracked().is_none()
        }

        fn active(&self) -> bool {
            self.app.world().resource::<Approach>().active()
        }

        fn player(&self) -> &Player {
            self.app.world().resource::<Player>()
        }

        fn yaw(&self) -> f32 {
            self.player().face_yaw
        }
    }

    fn off(yaw: f32, delta: Vec3) -> f32 {
        crate::units::creature_anim::wrap_pi(yaw - follow::bearing_to(delta)).abs()
    }

    fn kinds(out: &[Outgoing]) -> Vec<MoveKind> {
        out.iter()
            .filter_map(|o| match o.kind {
                Sent::Move(kind) => Some(kind),
                Sent::Ack(_) => None,
            })
            .collect()
    }

    /// The start's unit counts with its mask's unit bit, else the locked target (`0x806a25`); a
    /// hidden start arms too, a spell without the attribute never.
    #[test]
    fn a_start_tracks_its_unit_else_the_locked_target() {
        for (spell, flags, target, mask, want) in [
            (TRACKS, 0, Some(MOB), UNIT, Some(MOB)),
            (TRACKS, 1, Some(MOB), UNIT, Some(MOB)),
            (TRACKS, 0, Some(MOB), 0, Some(LOCKED)),
            (TRACKS, 0, None, UNIT, Some(LOCKED)),
            (PLAIN, 0, Some(MOB), UNIT, None),
        ] {
            let mut rig = Rig::new();
            rig.lock(LOCKED);
            rig.start_with(spell, flags, target, mask);
            assert_eq!(
                rig.tracked(),
                want,
                "{spell} {flags:#x} {target:x?} {mask:#x}"
            );
        }
        let mut rig = Rig::new();
        rig.start_with(TRACKS, 0, None, 0);
        assert!(!rig.active(), "nothing locked");
    }

    /// The arm's refusals (`0x72b4a0`): ourselves, another mover, a dead player, a unit not in
    /// view, no unit. Each leaves a running follow alone.
    #[test]
    fn a_refused_arm_leaves_the_running_follow() {
        let refused = |set: fn(&mut Rig), target: u64| {
            let mut rig = Rig::new();
            rig.world().resource_mut::<FollowState>().start(LOCKED, 0);
            set(&mut rig);
            rig.start_with(TRACKS, 0, Some(target), UNIT);
            assert_eq!(rig.tracked(), None);
            let follow = rig.app.world().resource::<FollowState>().guid;
            assert_eq!(follow, Some(LOCKED));
        };
        refused(|_| (), ME);
        refused(|_| (), CHEST);
        refused(|_| (), 0xDEAD);
        refused(
            |r| r.world().resource_mut::<Player>().foreign_mover = Some(MOB),
            MOB,
        );
        refused(|r| r.store(ME, unit(&[(field::FIELD_UNIT_HEALTH, 0)])), MOB);
    }

    /// The turn steps at 800 °/s (`0x731650`) and keeps after a unit that moves, each 0.1 rad a
    /// `SET_FACING`, with no walk and no turn start on the wire.
    #[test]
    fn the_cast_turns_after_a_moving_unit_by_facing_packets() {
        let mut rig = Rig::new();
        rig.start();
        let first = kinds(&rig.frame());
        assert!((rig.yaw().abs() - 800f32.to_radians() * 0.016).abs() < 1e-3);
        assert_eq!(first, [MoveKind::SetFacing]);
        for _ in 0..20 {
            rig.frame();
        }
        assert!(off(rig.yaw(), Vec3::X) < 1e-3);
        assert!(rig.frame().is_empty(), "lined up");

        let mut sent = Vec::new();
        for i in 1..=50 {
            let at = Quat::from_rotation_y(0.02 * i as f32) * Vec3::X * 10.0;
            rig.place(MOB, at);
            sent.extend(kinds(&rig.frame()));
            assert!(off(rig.yaw(), at) < 1e-3, "frame {i}");
            assert!(!rig.player().auto_forward);
        }
        assert!((8..=10).contains(&sent.len()), "{}", sent.len());
        assert!(sent.iter().all(|k| *k == MoveKind::SetFacing), "{sent:?}");
        assert_eq!(rig.tracked(), Some(MOB));
    }

    /// Afloat the pitch goes too, at π rad/s (`0x72f1f0`); on foot it stays.
    #[test]
    fn the_cast_pitches_afloat_alone() {
        for flying in [false, true] {
            let mut rig = Rig::new();
            rig.place(MOB, Vec3::new(0.0, 10.0, -10.0));
            rig.world().resource_mut::<Player>().flying = flying;
            rig.start();
            rig.frame();
            let want = if flying {
                std::f32::consts::PI * 0.016
            } else {
                0.0
            };
            let pitch = rig.player().mover_pitch;
            assert!((pitch - want).abs() < 1e-4, "{pitch} vs {want}");
        }
    }

    /// A unit gone, dead or on a taxi ends it with no turn (`0x731834`-`0x731863`); distance never.
    #[test]
    fn a_unit_gone_dead_or_on_a_taxi_ends_the_tracking() {
        let ended = |set: fn(&mut Rig)| {
            let mut rig = Rig::new();
            rig.start();
            set(&mut rig);
            rig.frame();
            (!rig.active(), rig.yaw() == 0.0)
        };
        assert_eq!(
            ended(|r| {
                r.world().resource_mut::<GuidIndex>().0.remove(&MOB);
            }),
            (true, true)
        );
        assert_eq!(
            ended(|r| r.store(MOB, unit(&[(field::FIELD_UNIT_HEALTH, 0)]))),
            (true, true)
        );
        assert_eq!(
            ended(|r| {
                let taxi = super::super::UNIT_FLAG_TAXI_FLIGHT;
                r.store(MOB, unit(&[(field::FIELD_UNIT_FLAGS, taxi)]));
            }),
            (true, true)
        );
        assert_eq!(
            ended(|r| r.place(MOB, Vec3::new(200.0, 0.0, 0.0))),
            (false, false)
        );
    }

    /// The go turns it into one turn to where the unit stands then (`0x72e48f`), which ends lined
    /// up; a hidden go and another cast's leave it (`0x80e747`, `0x7fed81`).
    #[test]
    fn the_go_faces_the_unit_once() {
        let mut rig = Rig::new();
        rig.start();
        rig.go(4, 1);
        rig.go(5, 0);
        assert_eq!(rig.tracked(), Some(MOB));
        rig.go(4, 0);
        assert!(rig.faces_once());
        rig.place(MOB, Vec3::new(-10.0, 0.0, 0.0));
        for _ in 0..20 {
            rig.frame();
        }
        assert!(off(rig.yaw(), Vec3::X) < 1e-3, "where it stood");
        assert!(!rig.active());
    }

    /// With a channel on us or the unit gone the end clears with no turn (`0x72e574`), but not for
    /// the running auto-repeat spell (`0x72e56e`).
    #[test]
    fn a_channel_or_a_missing_unit_clears_at_the_go() {
        for repeats in [false, true] {
            let mut rig = Rig::new();
            rig.start();
            rig.store(ME, unit(&[(field::FIELD_UNIT_CHANNEL_SPELL, TRACKS)]));
            rig.world().resource_mut::<AutoRepeatActive>().0 = repeats.then_some(TRACKS);
            rig.go(4, 0);
            assert_eq!(rig.tracked(), repeats.then_some(MOB));
            assert_eq!(rig.active(), repeats);
        }
        let mut rig = Rig::new();
        rig.start();
        rig.world().resource_mut::<GuidIndex>().0.remove(&MOB);
        rig.go(4, 0);
        assert!(!rig.active());
    }

    /// `SMSG_SPELL_FAILURE` interrupts, a clear (`0x809d7c`); the other failures end the cast, one
    /// turn (`0x806bb0`, `0x808b75`), as a local cancel does (`0x806358`).
    #[test]
    fn an_interrupt_clears_and_another_end_faces() {
        let mut rig = Rig::new();
        rig.start();
        rig.fail(false);
        assert!(!rig.active(), "interrupted");

        let mut rig = Rig::new();
        rig.start();
        rig.fail(true);
        assert!(rig.faces_once(), "failed for others");

        let mut rig = Rig::new();
        rig.start();
        rig.packet(SessionEvent::CastResult {
            cast_count: 4,
            spell_id: TRACKS,
            success: false,
            reason: Some(0x28),
            arg: None,
            arg2: None,
            wire_reason: Some(0x28),
        });
        assert!(rig.faces_once(), "cast failed");

        let mut rig = Rig::new();
        rig.start();
        rig.world()
            .resource_mut::<PendingCast>()
            .file(PendingRecord {
                target: MOB,
                ..PendingRecord::player(TRACKS, 4, ME)
            });
        crate::spell::cancel_casts_at(rig.world(), MOB);
        assert!(rig.faces_once(), "cancelled here");
    }

    /// The melee enter interrupts the running cast (`0x6e2853`).
    #[test]
    fn the_melee_enter_clears_the_tracking() {
        let mut rig = Rig::new();
        rig.start();
        assert_eq!(rig.tracked(), Some(MOB));
        let me = rig.me;
        crate::spell::auto_combat::enter_melee(rig.world(), me, MOB);
        assert!(!rig.active());
    }

    /// The arm ends a running follow or walk for good (`0x727400`); an interrupt or end of a cast
    /// that tracks nothing leaves either running (`0xadac18`).
    #[test]
    fn a_tracking_start_ends_a_follow_or_walk_and_a_plain_cast_does_not() {
        for (spell, tracks) in [(TRACKS, true), (PLAIN, false)] {
            let mut rig = Rig::new();
            rig.world().resource_mut::<FollowState>().start(LOCKED, 0);
            rig.frame();
            assert!(rig.player().auto_forward || rig.player().auto_turning);
            rig.start_with(spell, 0, Some(MOB), UNIT);
            let follow = rig.app.world().resource::<FollowState>().guid;
            assert_eq!(follow, (!tracks).then_some(LOCKED));
            assert_eq!(rig.tracked(), tracks.then_some(MOB));
            rig.frame();
            assert_eq!(rig.player().auto_forward, !tracks);

            let mut rig = Rig::new();
            walk(&mut rig);
            rig.start_with(spell, 0, Some(MOB), UNIT);
            interrupted(rig.world());
            cast_ended(rig.world(), spell);
            rig.frame();
            assert_eq!(rig.player().auto_forward, !tracks);
        }
    }

    fn walk(rig: &mut Rig) {
        use bevy::ecs::system::RunSystemOnce;
        rig.world().resource_mut::<Approach>().enabled = true;
        let at = Vec3::new(0.0, 0.0, -20.0);
        let subject = approach::Subject::Unit { dead: false };
        rig.place(LOCKED, at);
        rig.world()
            .run_system_once(move |mut auto: AutoMove| {
                auto.start(approach::ApproachVerb::Talk, LOCKED, subject, at, 2.75)
            })
            .unwrap()
            .unwrap();
        rig.frame();
        assert!(rig.player().auto_forward);
    }
}
