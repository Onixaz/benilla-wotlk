//! The sounds the map places in its chunks (`0x7c6060`): each plays from the load of its tile to
//! the unload (`0x7c3370`), at its place, facing its own way. A plain
//! kit loops whatever its flags (`0x7c6114`); one with a row plays by it ([`super::advanced`]).

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_assets::coords::wow_to_bevy;
use benilla_formats::{sound_kit_flags, SoundEmitter};
use benilla_world::terrain_stream::TileSounds;

use super::kit::{
    drop_handles, play_kit_ext, within, Follow, KitRef, Latch, PlayExtras, SoundCategory,
};
use super::{advanced::Player, SoundOutput};

/// One plain loop of a loaded tile, started again when it comes back in range.
struct Loop {
    tile: Entity,
    index: u32,
    emitter: SoundEmitter,
    /// How far its kit is heard, 0 for any distance.
    range: f32,
}

/// The tiles' sounds as they come and go.
#[derive(SystemParam)]
pub(super) struct ChunkSounds<'w, 's> {
    tiles: Query<'w, 's, &'static TileSounds>,
    added: Query<'w, 's, Entity, Added<TileSounds>>,
    removed: RemovedComponents<'w, 's, TileSounds>,
    /// The tiles whose sounds wait for the loading screen's end.
    waiting: Local<'s, Vec<Entity>>,
    loops: Local<'s, Vec<Loop>>,
}

impl ChunkSounds<'_, '_> {
    /// Let go of the unloaded tiles' sounds and take in the new tiles.
    pub(super) fn collect(&mut self, out: &mut SoundOutput) {
        for tile in self.removed.read() {
            self.loops.retain(|l| l.tile != tile);
            drop_handles(out, |t| {
                matches!(t.latch, Latch::Chunk(_)) && t.source == Some(tile)
            });
        }
        self.waiting.extend(&self.added);
    }

    /// Start the new tiles' sounds, once each, and the plain loops that lost their channel.
    pub(super) fn play(&mut self, out: &mut SoundOutput, player: &mut Player) {
        for tile in self.waiting.drain(..) {
            let Ok(sounds) = self.tiles.get(tile) else {
                continue; // unloaded under the loading screen
            };
            for (index, &emitter) in (0..).zip(&sounds.0) {
                let Some(kit) = player.kits.catalog().get(emitter.kit) else {
                    continue; // `0x4c6a67`
                };
                let new = Loop {
                    tile,
                    index,
                    emitter,
                    range: kit.distance_cutoff,
                };
                // The forced loop is the plain play's alone (`0x4c6dcc`, `0x4c6e4e`).
                if kit.advanced_id != 0 {
                    start(out, player, &new, false);
                    continue;
                }
                let single = kit.flags & sound_kit_flags::NO_DUPLICATES != 0;
                if !single || self.loops.iter().all(|l| l.emitter.kit != emitter.kit) {
                    self.loops.push(new);
                }
            }
        }
        let listener = player.listener;
        let heard = |l: &&Loop| within(listener, wow_to_bevy(l.emitter.position), l.range);
        let heard = self.loops.iter().filter(heard);
        for l in heard {
            let own = (Some(l.tile), Latch::Chunk(l.index));
            let mut live = out.channels.iter().map(|c| c.tag());
            if !live.any(|t| (t.source, t.latch) == own) {
                start(out, player, l, true);
            }
        }
    }
}

fn start(out: &mut SoundOutput, player: &mut Player, l: &Loop, force_loop: bool) {
    let extras = PlayExtras {
        source: Some(l.tile),
        latch: Latch::Chunk(l.index),
        follow: Follow::Stay,
        force_loop,
        facing: wow_to_bevy(l.emitter.direction),
        ..default()
    };
    if let Err(e) = play_kit_ext(
        player.kits,
        player.assets,
        out,
        player.config,
        player.listener,
        KitRef::Id(l.emitter.kit),
        Some(wow_to_bevy(l.emitter.position)),
        SoundCategory::Sfx,
        extras,
    ) {
        debug!("chunk sound {}: {e:#}", l.emitter.kit);
    }
}

#[cfg(test)]
mod tests {
    use super::super::emitter_pool::{pump_emitters, AmbientEmitterPool};
    use super::super::test_rig::{kit, Rig};
    use super::super::SoundConfig;
    use super::*;
    use benilla_formats::{SoundAdvancedRow, SoundKit};

    fn rig() -> Rig {
        let row = SoundAdvancedRow {
            id: 1,
            ..Default::default()
        };
        let advanced = SoundKit {
            advanced_id: 1,
            ..kit(1, 50.0)
        };
        let looping = SoundKit {
            flags: sound_kit_flags::LOOPING,
            ..kit(2, 50.0)
        };
        let mut rig = Rig::with([advanced, looping, kit(3, 50.0)], [row]);
        rig.world.init_resource::<AmbientEmitterPool>();
        rig
    }

    /// Kits 1 to 3 at `x` yards north of the origin.
    fn tile(rig: &mut Rig, x: f32) -> Entity {
        let emitter = |kit| SoundEmitter {
            kit,
            position: [x, 0.0, 0.0],
            direction: [0.0, 1.0, 0.0],
        };
        rig.world
            .spawn(TileSounds([1, 2, 3].map(emitter).to_vec()))
            .id()
    }

    /// A frame of the emitters and the pump; the kits that sound after it.
    fn frame(rig: &mut Rig, secs: f32) -> Vec<u32> {
        rig.world
            .run_system_cached(pump_emitters)
            .expect("the emitters");
        rig.frame(secs);
        let mut kits: Vec<_> = rig.out().channels.iter().map(|c| c.kit).collect();
        kits.sort_unstable();
        kits
    }

    /// A tile's sounds loop while it is loaded, a plain kit without the flag too (`0x7c6114`).
    #[test]
    fn a_tiles_sounds_play_while_it_is_loaded() {
        let mut rig = rig();
        let tile = tile(&mut rig, 5.0);
        assert_eq!(frame(&mut rig, 0.1), [1, 2, 3]);
        for _ in 0..4 {
            frame(&mut rig, 0.5);
        }
        assert_eq!(frame(&mut rig, 0.1), [1, 2, 3]);
        assert!(rig.out().channels.iter().all(|c| c.loops()));
        rig.world.despawn(tile);
        assert_eq!(frame(&mut rig, 0.1), [1, 2, 3], "they fade");
        for _ in 0..3 {
            frame(&mut rig, 0.3);
        }
        assert!(frame(&mut rig, 0.1).is_empty());
        assert!(rig.out().advanced.sounds().is_empty());
    }

    /// Out of range nothing sounds, and the loops come when the listener does.
    #[test]
    fn a_tiles_loops_wait_for_the_listener() {
        let mut rig = rig();
        tile(&mut rig, 80.0);
        assert!(frame(&mut rig, 0.1).is_empty());
        rig.listen_at(wow_to_bevy([60.0, 0.0, 0.0]));
        assert_eq!(frame(&mut rig, 0.1), [1, 2, 3]);
        rig.listen_at(Vec3::ZERO);
        assert!(frame(&mut rig, 0.1).is_empty());
        rig.listen_at(wow_to_bevy([60.0, 0.0, 0.0]));
        assert_eq!(frame(&mut rig, 0.1), [1, 2, 3]);
    }

    /// The forced loop does not reach a kit with an advanced row (`0x4c6e4e`).
    #[test]
    fn a_tiles_advanced_sound_keeps_its_rows_usage() {
        let row = SoundAdvancedRow {
            id: 1,
            usage: super::super::advanced::USAGE_ONCE,
            duck: [1.0; 3],
            ..Default::default()
        };
        let once = SoundKit {
            advanced_id: 1,
            ..kit(1, 50.0)
        };
        let mut rig = Rig::with([once, kit(3, 50.0)], [row]);
        rig.world.init_resource::<AmbientEmitterPool>();
        let emitter = |kit| SoundEmitter {
            kit,
            position: [5.0, 0.0, 0.0],
            direction: [0.0, 1.0, 0.0],
        };
        rig.world.spawn(TileSounds([1, 3].map(emitter).to_vec()));
        assert_eq!(frame(&mut rig, 0.1), [1, 3]);
        (0..4).for_each(|_| drop(frame(&mut rig, 0.5)));
        assert_eq!(frame(&mut rig, 0.1), [3]);
    }

    /// A tile that loads under the loading screen sounds once it is gone.
    #[test]
    fn a_tile_under_the_loading_screen_waits() {
        let mut rig = rig();
        rig.world.resource_mut::<SoundConfig>().world_hold = true;
        tile(&mut rig, 5.0);
        assert!(frame(&mut rig, 0.1).is_empty());
        rig.world.resource_mut::<SoundConfig>().world_hold = false;
        assert_eq!(frame(&mut rig, 0.1), [1, 2, 3]);
    }

    /// A chunk's sound faces the way its entry says (`0x7c610a`): behind it the listener hears the
    /// row's outside volume, before it the whole.
    #[test]
    fn a_tiles_sound_faces_its_entrys_way() {
        let row = SoundAdvancedRow {
            id: 1,
            duck: [1.0; 3],
            cone_angles: [90.0, 180.0],
            cone_outside_volume: 0.25,
            ..Default::default()
        };
        let falls = SoundKit {
            advanced_id: 1,
            ..kit(1, 50.0)
        };
        let mut rig = Rig::with([falls], [row]);
        rig.world.init_resource::<AmbientEmitterPool>();
        let emitter = SoundEmitter {
            kit: 1,
            position: [10.0, 0.0, 0.0],
            direction: [1.0, 0.0, 0.0],
        };
        rig.world.spawn(TileSounds(vec![emitter]));
        let mut heard = |north: f32| {
            rig.listen_at(wow_to_bevy([north, 0.0, 0.0]));
            (0..4).for_each(|_| drop(frame(&mut rig, 1.0)));
            rig.out().channels[0].mixed().2
        };
        let (before, behind) = (heard(20.0), heard(0.0));
        assert!((before - 1.0).abs() < 1e-3, "{before}");
        assert!((behind - 0.25).abs() < 1e-3, "{behind}");
    }
}
