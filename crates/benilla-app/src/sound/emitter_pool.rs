//! The loops of placed models: a doodad's or a GameObject's `$DSL`, and a GameObject's looping
//! display slot. Each owner holds one sound (doodad `+0x158`), started by its key while none plays,
//! at the key's place, and never moved. A key beside a sounding copy of its kit starts nothing, so
//! a row of torches that touch is one fire (`0x4cfe00`).
//!
//! A loop past its range stops here and starts again in range; the reference mutes it
//! ([`super::kit`]).

use std::collections::HashSet;

use bevy::ecs::entity::EntityHashMap;
use bevy::prelude::*;

use benilla_assets::WorldAssets;
use benilla_world::schedule::WorldStage;

use super::advanced::Player;
use super::chunk_sound::ChunkSounds;
use super::kit::{
    self, let_go, play_kit_ext, too_close, ChannelFade, KitRef, Latch, PlayExtras, SoundCategory,
    SoundKits, NEAR_SQ,
};
use super::{math, AudioListener, SoundConfig, SoundOutput};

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
        let live = false;
        let held = Held {
            kit,
            pos,
            lane,
            live,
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
        let extras = PlayExtras {
            source: Some(owner),
            latch: Latch::ObjectLoop,
            // These arms always loop, whatever the kit's flag (`0x4c6dcc`).
            force_loop: true,
            fixed_position: true,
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

/// End the loops of despawned owners.
fn release_emitters_on_despawn(
    mut doodads: RemovedComponents<benilla_world::doodad_anim::DoodadAnimHost>,
    mut gos: RemovedComponents<crate::go_anim::GoAnim>,
    // A transport's model fires the doodad keys too ([`crate::scene_keys`]).
    mut transports: RemovedComponents<crate::transport::Transport>,
    mut pool: ResMut<AmbientEmitterPool>,
    mut out: NonSendMut<SoundOutput>,
) {
    for entity in doodads.read().chain(gos.read()).chain(transports.read()) {
        pool.release(&mut out, entity);
    }
}

pub(super) fn plugin(app: &mut App) {
    app.init_resource::<AmbientEmitterPool>().add_systems(
        PostUpdate,
        (
            // The despawn release, then the keys, then the plays, then the frame pump: an arbitrary
            // order would cost a frame of latency on a stop.
            release_emitters_on_despawn.before(super::SoundPlays),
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

    /// The `$DSL` of a doodad on a kit whose row plays once: the caller's loop mode makes it a loop
    /// (`0x4c6e4e`), and its `$DSE` fades it out over its own 3 s and takes it off the list
    /// (`0x7bd5f2`).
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
