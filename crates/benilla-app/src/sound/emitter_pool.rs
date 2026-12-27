//! The loops of placed models: a doodad's or a GameObject's `$DSL`, and a GameObject's looping
//! display slot. Each owner holds one sound (doodad `+0x158`), started at its key's place while none
//! plays and no copy sounds beside it (`0x4cfe00`), and moved with a GameObject (`0x70b24e`) or a
//! moving map object (`0x7c15dc`). Out of range it stops here, where the reference mutes it.

use std::collections::HashSet;

use bevy::ecs::entity::EntityHashMap;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_assets::WorldAssets;
use benilla_world::doodad_anim::{MoverGate, ObjectProp};
use benilla_world::rig_anim::AskedPlace;
use benilla_world::schedule::WorldStage;

use super::advanced::Player;
use super::chunk_sound::ChunkSounds;
use super::kit::{
    self, let_go, play_kit_ext, too_close, within, ChannelFade, Follow, KitRef, Latch, PlayExtras,
    SoundCategory, SoundKits, NEAR_SQ,
};
use super::{math, AudioListener, SoundConfig, SoundOutput};
use crate::transport::Transport;

/// Which arm starts a loop, for its fades in and out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lane {
    /// A placed model's `$DSL` (`0x7bd729`).
    Doodad,
    /// A GameObject's `$DSL` (`0x70c25e`).
    GameObject,
    /// A GameObject's looping display slot (`0x70c002`).
    DisplaySlot,
}

impl Lane {
    fn fade(self) -> Option<ChannelFade> {
        match self {
            Lane::Doodad => Some(ChannelFade::from_silence(3.0, 0.0)),
            Lane::GameObject => Some(ChannelFade::from_silence(1.0, 1.0)),
            Lane::DisplaySlot => None,
        }
    }
}

/// One owner's loop.
#[derive(Debug, Clone, Copy)]
struct Held {
    kit: u32,
    pos: Vec3,
    lane: Lane,
    /// How far its kit is heard, 0 for any distance and for an advanced sound, which stays listed.
    range: f32,
    /// The kit's advanced row, 0 for none.
    row: u32,
    /// A channel or an advanced sound plays it, read off the output each frame.
    live: bool,
}

/// The loops by owner.
#[derive(Resource, Default)]
pub(super) struct AmbientEmitterPool {
    held: EntityHashMap<Held>,
    /// Kit ids already warned about; a `$DSL` re-fires every animation cycle.
    complained: HashSet<u32>,
}

impl AmbientEmitterPool {
    /// Give `owner` the loop of `kit` at `pos`, unless it holds one or a copy sounds too close.
    pub(super) fn start(
        &mut self,
        out: &SoundOutput,
        kits: &SoundKits,
        owner: Entity,
        kit: u32,
        pos: Vec3,
        lane: Lane,
    ) {
        if self.held.contains_key(&owner) {
            return; // `0x7bd706`, `0x70c243`, `0x70bff2`
        }
        let Some(row) = kits.catalog().get(kit) else {
            if self.complained.insert(kit) {
                warn!("doodad loop kit {kit}: no SoundEntries row");
            }
            return;
        };
        // `0x4c6c63`: such a kit plays once anywhere.
        let single = row.flags & benilla_formats::sound_kit_flags::NO_DUPLICATES != 0;
        let taken = |h: &Held| h.kit == kit && (single || math::dist_sq(h.pos, pos) < NEAR_SQ);
        if self.held.values().any(taken) || too_close(out, kit, pos) {
            return; // `0x7bd71c`, `0x70c251`, `0x70c000`
        }
        let plain = row.advanced_id == 0;
        let held = Held {
            kit,
            pos,
            lane,
            range: if plain { row.distance_cutoff } else { 0.0 },
            row: row.advanced_id,
            live: false,
        };
        self.held.insert(owner, held);
    }

    /// End `owner`'s loop over its own fade (`0x7bd5f2`, `0x710bcb`).
    pub(super) fn release(&mut self, out: &mut SoundOutput, owner: Entity) {
        if self.held.remove(&owner).is_some() {
            let_go(out, None, |t| {
                t.latch == Latch::ObjectLoop && t.source == Some(owner)
            });
        }
    }
}

/// A map object's doodad, which rides it or is listed by its groups.
type ObjectDoodad = Or<(With<MoverGate>, With<ObjectProp>)>;

/// Where the owners of the loops are.
#[derive(SystemParam)]
struct Owners<'w, 's> {
    placed: AskedPlace<'w, 's>,
    /// The doodads of the GameObjects that are map objects.
    props: Query<'w, 's, (Ref<'static, Transform>, &'static ChildOf), ObjectDoodad>,
    hulls: Query<'w, 's, (Ref<'static, Transform>, Has<Transport>)>,
}

impl Owners<'_, '_> {
    /// Where `owner` takes its loop this frame; `None` leaves the loop where it is, as a lift's or a
    /// tram's own model does: its move (`0x7b5870`) sets no sound.
    fn place(&self, owner: Entity, lane: Lane) -> Option<Vec3> {
        if lane == Lane::Doodad {
            // A ship or a lift is placed every frame, docked or not (`0x71365a`, `0x713312`), a
            // building only while it rises or sinks (`0x70e750`).
            let (prop, hull) = self.props.get(owner).ok()?;
            let (at, transport) = self.hulls.get(hull.parent()).ok()?;
            if !transport && !at.is_changed() && !prop.is_changed() {
                return None;
            }
        }
        self.placed.of(owner).map(|t| t.translation())
    }
}

/// Play every loop in range that has no sound yet, or lost it out of range, and the map's own
/// sounds.
pub(super) fn pump_emitters(
    mut chunks: ChunkSounds,
    mut pool: ResMut<AmbientEmitterPool>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    chunks.collect(&mut out);
    // With no device a start cannot succeed; retrying it per frame would flood the log.
    if out.mixer.is_none() || config.world_hold {
        return;
    }
    let (Some(mut kits), Some(assets)) = (kits, assets) else {
        return;
    };
    let mut player = Player {
        kits: &mut kits,
        assets: &assets,
        config: &config,
        listener: listener.pos,
    };
    chunks.play(&mut out, &mut player);
    if pool.held.is_empty() {
        return;
    }
    let AmbientEmitterPool { held, complained } = &mut *pool;
    for h in held.values_mut() {
        h.live = false;
    }
    let channels = out.channels.iter().map(|c| c.tag());
    let sounds = out.advanced.sounds().iter().map(|s| s.tag);
    for tag in channels.chain(sounds) {
        if tag.latch == Latch::ObjectLoop {
            if let Some(h) = tag.source.and_then(|s| held.get_mut(&s)) {
                h.live = true;
            }
        }
    }
    for (&owner, h) in held.iter().filter(|(_, h)| !h.live) {
        // What the play would refuse, without its variation spent (`0x4ca130`).
        if !within(listener.pos, h.pos, h.range) || h.row != 0 && out.advanced.beside(h.row, h.pos)
        {
            continue;
        }
        let extras = PlayExtras {
            source: Some(owner),
            latch: Latch::ObjectLoop,
            // These arms always loop, whatever the kit's flag (`0x4c6dcc`).
            force_loop: true,
            follow: Follow::Stay,
            fade: h.lane.fade(),
            ..default()
        };
        if let Err(err) = play_kit_ext(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener.pos,
            KitRef::Id(h.kit),
            Some(h.pos),
            SoundCategory::Sfx,
            extras,
        ) {
            if complained.insert(h.kit) {
                warn!("doodad loop kit {}: {err:#}", h.kit);
            }
        }
    }
}

/// End the loops of despawned owners, a GameObject's at its disable (`0x70c362`), and take the others
/// to their owners (`0x4c5b90`), advanced sounds too (`0x4c5ba4`).
fn follow_and_release_emitters(
    mut doodads: RemovedComponents<benilla_world::doodad_anim::DoodadAnimHost>,
    mut gos: RemovedComponents<crate::go_anim::GoAnim>,
    mut disabled: RemovedComponents<crate::net::Guid>,
    // A transport's model fires the doodad keys too ([`crate::scene_keys`]).
    mut transports: RemovedComponents<Transport>,
    owners: Owners,
    mut pool: ResMut<AmbientEmitterPool>,
    mut out: NonSendMut<SoundOutput>,
) {
    for entity in doodads.read().chain(gos.read()).chain(transports.read()) {
        pool.release(&mut out, entity);
    }
    for entity in disabled.read() {
        // A transport's own model keeps its loop until it is gone, as a doodad does (`0x7c025d`).
        if !owners.hulls.get(entity).is_ok_and(|(_, t)| t) {
            pool.release(&mut out, entity);
        }
    }
    let mut moved = false;
    for (&owner, h) in &mut pool.held {
        if let Some(pos) = owners.place(owner, h.lane).filter(|&p| p != h.pos) {
            h.pos = pos;
            moved = true;
        }
    }
    if !moved {
        return;
    }
    let place = |tag: &kit::Tag| {
        let own = tag.latch == Latch::ObjectLoop;
        let held = tag.source.filter(|_| own).and_then(|s| pool.held.get(&s));
        held.map(|h| h.pos)
    };
    for c in &mut out.channels {
        if let Some(pos) = place(&c.tag()) {
            c.place(pos);
        }
    }
    for s in out.advanced.sounds_mut() {
        if let Some(pos) = place(&s.tag) {
            s.pos = pos;
        }
    }
}

pub(super) fn plugin(app: &mut App) {
    app.init_resource::<AmbientEmitterPool>().add_systems(
        PostUpdate,
        (
            // The world update's moves (`0x4f69ca`) and releases, then the keys, then the plays, then
            // the frame pump.
            follow_and_release_emitters.before(super::SoundPlays),
            pump_emitters
                .in_set(super::EmitterPump)
                .after(super::SoundPlays)
                .before(kit::pump_channels),
        )
            .in_set(WorldStage::Present),
    );
}

#[cfg(test)]
mod tests {
    use super::super::test_rig::{self, Rig};
    use super::*;
    use benilla_formats::{sound_kit_flags, SoundKitCatalog};

    const FIRE: u32 = 3378;
    const LAMP: u32 = 8681;

    fn kits() -> SoundKits {
        SoundKits::new(SoundKitCatalog::from_rows([
            test_rig::kit(FIRE, 30.0),
            benilla_formats::SoundKit {
                flags: sound_kit_flags::NO_DUPLICATES,
                ..test_rig::kit(LAMP, 30.0)
            },
        ]))
    }

    fn owner(n: u32) -> Entity {
        Entity::from_raw_u32(n).expect("valid entity id")
    }

    fn at(x: f32) -> Vec3 {
        Vec3::new(x, 0.0, 0.0)
    }

    /// Every doodad holds its own loop, but one beside a copy of its kit starts none.
    #[test]
    fn a_doodad_too_close_to_a_copy_of_its_loop_starts_none() {
        let (mut rig, kits) = (Rig::new(), kits());
        let mut pool = AmbientEmitterPool::default();
        for (n, x) in [(1, 0.0), (2, 2.4), (3, 2.5)] {
            pool.start(rig.out(), &kits, owner(n), FIRE, at(x), Lane::Doodad);
        }
        assert!(pool.held.contains_key(&owner(1)));
        assert!(
            !pool.held.contains_key(&owner(2)),
            "2.4 yd squared is under 6"
        );
        assert!(pool.held.contains_key(&owner(3)));
    }

    /// A frame of the owners, the emitters and the pump; where the one channel sounds, if one does.
    fn frame(rig: &mut Rig) -> Option<Vec3> {
        follow(rig);
        play(rig)
    }

    fn follow(rig: &mut Rig) {
        let followed = rig.world.run_system_cached(follow_and_release_emitters);
        followed.expect("the owners' moves");
    }

    /// The frame past its keys.
    fn play(rig: &mut Rig) -> Option<Vec3> {
        let played = rig.world.run_system_cached(pump_emitters);
        played.expect("the plays");
        rig.frame(0.1);
        let channels = &rig.out().channels;
        assert!(channels.len() < 2, "one loop");
        channels.first().map(|c| c.pos().expect("placed"))
    }

    /// A rig over [`FIRE`] and [`LAMP`], the lamp's row advanced, with `owner` holding a loop of
    /// `kit` from a key at `key`, where it sounds in the key's frame.
    fn rig_with(kit: u32, lane: Lane, key: Vec3, owner: impl Fn(&mut World) -> Entity) -> Rig {
        let advanced = benilla_formats::SoundKit {
            advanced_id: 1,
            ..test_rig::kit(LAMP, 30.0)
        };
        let row = benilla_formats::SoundAdvancedRow {
            id: 1,
            duck: [1.0; 3],
            ..Default::default()
        };
        let mut rig = Rig::with([test_rig::kit(FIRE, 30.0), advanced], [row]);
        rig.world.init_resource::<AmbientEmitterPool>();
        let owner = owner(&mut rig.world);
        follow(&mut rig);
        let mut pool = rig.world.remove_resource::<AmbientEmitterPool>().unwrap();
        pool.start(rig.out(), &kits(), owner, kit, key, lane);
        rig.world.insert_resource(pool);
        assert_eq!(play(&mut rig), Some(key), "{kit} at its key");
        rig
    }

    /// A root as the step that moves it leaves it.
    fn placed(pos: Vec3) -> (Transform, GlobalTransform) {
        let at = Transform::from_translation(pos);
        (at, at.into())
    }

    fn move_to(rig: &mut Rig, entity: Entity, pos: Vec3) {
        rig.world.entity_mut(entity).insert(placed(pos));
    }

    /// A GameObject's loop starts at its key and is at the object from the next frame on, in range
    /// again once it comes back (`0x70b24e`), on both kinds of kit (`0x4c5ba4`).
    #[test]
    fn a_gameobjects_loop_rides_the_object() {
        for (kit, lane) in [
            (FIRE, Lane::GameObject),
            (FIRE, Lane::DisplaySlot),
            (LAMP, Lane::GameObject),
        ] {
            let go = std::cell::Cell::new(Entity::PLACEHOLDER);
            let mut rig = rig_with(kit, lane, at(7.0), |world| {
                go.set(world.spawn(placed(at(5.0))).id());
                go.get()
            });
            let go = go.get();
            assert_eq!(frame(&mut rig), Some(at(5.0)), "{kit} at the object");
            move_to(&mut rig, go, at(20.0));
            assert_eq!(frame(&mut rig), Some(at(20.0)), "{kit} rides");
            move_to(&mut rig, go, at(90.0));
            assert_eq!(frame(&mut rig), None, "{kit} rode out of range");
            move_to(&mut rig, go, at(10.0));
            assert_eq!(frame(&mut rig), Some(at(10.0)), "{kit} rode back in");
        }
    }

    /// A GameObject's loop ends with the packet that ends it (`0x70c362`), its model still fading; a
    /// transport's own model keeps its loop until it is gone.
    #[test]
    fn a_gone_gameobjects_loop_ends_from_the_packet() {
        use benilla_protocol::{EntityKind, SessionEvent};
        for (transport, lane) in [(false, Lane::GameObject), (true, Lane::Doodad)] {
            let mut rig = Rig::in_client([test_rig::kit(FIRE, 30.0)], []);
            let go = rig.object(9, EntityKind::GameObject, None);
            let at_five = placed(at(5.0));
            rig.world.entity_mut(go).insert(at_five);
            if transport {
                rig.world.entity_mut(go).insert(Transport::parked());
            }
            follow(&mut rig);
            let mut pool = rig.world.remove_resource::<AmbientEmitterPool>().unwrap();
            pool.start(rig.out(), &kits(), go, FIRE, at(5.0), lane);
            rig.world.insert_resource(pool);
            assert_eq!(play(&mut rig), Some(at(5.0)));
            rig.end_object(go, SessionEvent::ObjectDestroyed(9));
            follow(&mut rig);
            let owned = rig.out().channels.iter().any(|c| c.source() == Some(go));
            assert_eq!(owned, transport);
        }
    }

    /// A `kind` of prop of a map object at 5 yards, 1 yard from it.
    fn prop(world: &mut World, kind: impl Bundle) -> (Entity, Entity) {
        let hull = world.spawn(placed(at(5.0))).id();
        let place = (Transform::from_translation(at(1.0)), ChildOf(hull));
        (hull, world.spawn((place, kind)).id())
    }

    /// The loop of a ship's prop is at the prop from the next frame on, docked or under way
    /// (`0x71365a` -> `0x7c15dc`); both kinds of kit.
    #[test]
    fn a_ships_props_loop_rides_the_ship() {
        for kit in [FIRE, LAMP] {
            let ship = std::cell::Cell::new(Entity::PLACEHOLDER);
            let mut rig = rig_with(kit, Lane::Doodad, at(7.0), |world| {
                let (hull, prop) = prop(world, MoverGate::staged());
                world.entity_mut(hull).insert(Transport::parked());
                ship.set(hull);
                prop
            });
            assert_eq!(frame(&mut rig), Some(at(6.0)), "{kit} docked");
            move_to(&mut rig, ship.get(), at(20.0));
            assert_eq!(frame(&mut rig), Some(at(21.0)), "{kit} under way");
        }
    }

    /// The loop of a still map object's prop stays at its key until the object moves, as a building
    /// does while it rises (`0x70e750`).
    #[test]
    fn a_buildings_props_loop_moves_with_the_building() {
        let house = std::cell::Cell::new(Entity::PLACEHOLDER);
        let mut rig = rig_with(FIRE, Lane::Doodad, at(7.0), |world| {
            let (hull, prop) = prop(world, ObjectProp::staged());
            house.set(hull);
            prop
        });
        for _ in 0..3 {
            assert_eq!(frame(&mut rig), Some(at(7.0)));
        }
        move_to(&mut rig, house.get(), at(4.0));
        assert_eq!(frame(&mut rig), Some(at(5.0)));
    }

    /// A lift's own model leaves its loop where it started (`0x7b5870`).
    #[test]
    fn a_lifts_own_loop_stays_where_it_started() {
        let car = std::cell::Cell::new(Entity::PLACEHOLDER);
        let mut rig = rig_with(FIRE, Lane::Doodad, at(7.0), |world| {
            car.set(world.spawn((placed(at(5.0)), Transport::parked())).id());
            car.get()
        });
        move_to(&mut rig, car.get(), at(20.0));
        assert_eq!(frame(&mut rig), Some(at(7.0)));
    }

    /// A doodad's key beside a loop that moved there starts none (`0x7bd71c`).
    #[test]
    fn a_moved_loop_counts_where_it_is() {
        let go = std::cell::Cell::new(Entity::PLACEHOLDER);
        let mut rig = rig_with(FIRE, Lane::GameObject, at(5.0), |world| {
            go.set(world.spawn(placed(at(5.0))).id());
            go.get()
        });
        frame(&mut rig);
        move_to(&mut rig, go.get(), at(15.0));
        frame(&mut rig);
        let mut pool = rig.world.remove_resource::<AmbientEmitterPool>().unwrap();
        pool.start(rig.out(), &kits(), owner(900), FIRE, at(15.0), Lane::Doodad);
        pool.start(rig.out(), &kits(), owner(901), FIRE, at(5.0), Lane::Doodad);
        assert!(!pool.held.contains_key(&owner(900)));
        assert!(pool.held.contains_key(&owner(901)));
    }

    /// A key that fires again moves nothing and swaps nothing.
    #[test]
    fn an_owner_keeps_the_loop_it_holds() {
        let (mut rig, kits) = (Rig::new(), kits());
        let mut pool = AmbientEmitterPool::default();
        pool.start(rig.out(), &kits, owner(1), FIRE, at(0.0), Lane::GameObject);
        pool.start(rig.out(), &kits, owner(1), LAMP, at(9.0), Lane::GameObject);
        let held = pool.held[&owner(1)];
        assert_eq!((held.kit, held.pos), (FIRE, at(0.0)));
    }

    /// A kit with flag 0x20 plays once, however far its second doodad stands.
    #[test]
    fn a_loop_that_does_not_double_plays_once_anywhere() {
        let mut rig = Rig::new();
        let kits = kits();
        let mut pool = AmbientEmitterPool::default();
        pool.start(rig.out(), &kits, owner(1), LAMP, at(0.0), Lane::Doodad);
        pool.start(rig.out(), &kits, owner(2), LAMP, at(500.0), Lane::Doodad);
        assert_eq!(pool.held.len(), 1);
        pool.release(rig.out(), owner(1));
        pool.start(rig.out(), &kits, owner(2), LAMP, at(500.0), Lane::Doodad);
        assert!(pool.held.contains_key(&owner(2)));
    }

    /// A loop refused a voice, or kept out by a listed sound of its row beside it, spends none of its
    /// variations and starts once it can (`0x4ca130`).
    #[test]
    fn a_refused_loop_spends_no_variation() {
        let of = |id, advanced_id| benilla_formats::SoundKit {
            advanced_id,
            files: (0..3).map(|i| (format!("{id}{i}.wav"), 1)).collect(),
            ..test_rig::kit(id, 30.0)
        };
        let row = benilla_formats::SoundAdvancedRow {
            id: 1,
            duck: [1.0; 3],
            ..Default::default()
        };
        const OTHER: u32 = 77;
        let kits_of = |row| [of(FIRE, row), of(OTHER, row)];
        for row_id in [0, 1] {
            let mut rig = Rig::with(kits_of(row_id), [row]);
            let doodad = rig.world.spawn_empty().id();
            let looping = PlayExtras {
                force_loop: true,
                ..default()
            };
            assert!(rig.play(OTHER, Some(at(6.0)), looping));
            rig.frame(0.1);
            rig.out().engine.voices = 1;
            let kits = SoundKits::new(benilla_formats::SoundKitCatalog::from_rows(kits_of(row_id)));
            let mut pool = AmbientEmitterPool::default();
            pool.start(rig.out(), &kits, doodad, FIRE, at(5.0), Lane::Doodad);
            assert!(pool.held.contains_key(&doodad));
            rig.world.insert_resource(pool);
            let mut frames = |n| {
                for _ in 0..n {
                    let pumped = rig.world.run_system_cached(pump_emitters);
                    pumped.expect("the emitters");
                    rig.frame(0.1);
                }
                let live = rig.out().channels.iter().any(|c| c.kit == FIRE);
                let left = rig.world.resource::<SoundKits>().picks_left(FIRE);
                (live, left)
            };
            assert_eq!(frames(10), (false, None), "{row_id}: refused");
            kit::stop_all(rig.out());
            kit::clear_advanced(rig.out());
            let pumped = rig.world.run_system_cached(pump_emitters);
            pumped.expect("the emitters");
            rig.frame(0.1);
            assert!(rig.out().channels.iter().any(|c| c.kit == FIRE), "{row_id}");
        }
    }

    /// A doodad's `$DSL` on a kit whose row plays once is a loop all the same (`0x4c6e4e`), and its
    /// `$DSE` fades it out over 3 s, off the list (`0x7bd5f2`).
    #[test]
    fn a_doodads_advanced_loop_fades_out_over_its_own_three_seconds() {
        let torch = benilla_formats::SoundKit {
            advanced_id: 1,
            ..test_rig::kit(FIRE, 30.0)
        };
        let row = benilla_formats::SoundAdvancedRow {
            id: 1,
            usage: 2,
            duck: [1.0; 3],
            ..Default::default()
        };
        let mut rig = Rig::with([torch], [row]);
        let doodad = rig.world.spawn_empty().id();
        let mut pool = AmbientEmitterPool::default();
        pool.start(rig.out(), &kits(), doodad, FIRE, at(5.0), Lane::Doodad);
        rig.world.insert_resource(pool);
        let frames = |rig: &mut Rig, n| {
            for _ in 0..n {
                let pumped = rig.world.run_system_cached(pump_emitters);
                pumped.expect("the emitters");
                rig.frame(0.1);
            }
            let out = rig.out();
            (out.channels.len(), out.advanced.sounds().len())
        };
        assert_eq!(frames(&mut rig, 50), (1, 1), "it loops, once");
        let mut pool = rig.world.remove_resource::<AmbientEmitterPool>().unwrap();
        pool.release(rig.out(), doodad);
        rig.world.insert_resource(pool);
        assert_eq!(frames(&mut rig, 25), (1, 0), "2.5 s into its fade");
        assert_eq!(frames(&mut rig, 10), (0, 0));
    }

    /// A doodad beside the same kit played by something else starts nothing (`0x7bd71c`).
    #[test]
    fn a_doodad_beside_anothers_sound_of_its_kit_starts_none() {
        let (mut rig, kits) = (Rig::with([test_rig::kit(FIRE, 30.0)], []), kits());
        rig.play(FIRE, Some(at(5.0)), PlayExtras::default());
        let mut pool = AmbientEmitterPool::default();
        pool.start(rig.out(), &kits, owner(1), FIRE, at(6.0), Lane::Doodad);
        pool.start(rig.out(), &kits, owner(2), FIRE, at(9.0), Lane::Doodad);
        assert!(!pool.held.contains_key(&owner(1)));
        assert!(pool.held.contains_key(&owner(2)));
    }
}
