//! Projectile flight sound: the `SpellVisual` field 10 loop a missile carries in flight. The
//! reference's first flight step starts it (handle at the missile's `+0x44`), each later step moves
//! it, and arrival fades it out. Here it is a channel tagged to the missile entity from
//! [`MissileSound::Start`] to [`MissileSound::Stop`]. Force-looped: the loop handle makes it loop,
//! not the kit's `0x200` flag.

use bevy::prelude::*;

use crate::entities::MissileSound;
use benilla_assets::WorldAssets;
use benilla_world::schedule::WorldStage;

use super::kit::{let_go, play_kit_ext, KitRef, PlayExtras, SoundCategory, SoundKits};
use super::{AudioListener, SoundConfig, SoundOutput};

/// The fade a flight's loop ends with (`0x9f23d4`).
const STOP_FADE_SECS: f32 = 0.15;

fn route_missile_sounds(
    mut events: MessageReader<MissileSound>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    if events.is_empty() {
        return;
    }
    let (Some(mut kits), Some(assets)) = (kits, assets) else {
        return;
    };
    let listener = listener.pos;
    for ev in events.read() {
        match *ev {
            MissileSound::Start {
                entity,
                kit_sound,
                pos,
            } => {
                if let Err(e) = play_kit_ext(
                    &mut kits,
                    &assets,
                    &mut out,
                    &config,
                    listener,
                    KitRef::Id(kit_sound),
                    Some(pos),
                    SoundCategory::Sfx,
                    PlayExtras {
                        // the pump follows the tagged loop in flight
                        source: Some(entity),
                        force_loop: true,
                        ..default()
                    },
                ) {
                    warn!("missile flight sound {kit_sound}: {e:#}");
                }
            }
            // `0x70354c` at the target, `0x702239` at the missile's end.
            MissileSound::Stop { entity } => {
                let_go(&mut out, Some(STOP_FADE_SECS), |t| t.source == Some(entity));
            }
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_systems(PostUpdate, route_missile_sounds.in_set(WorldStage::Present));
}

#[cfg(test)]
mod tests {
    use super::super::test_rig::{kit, Rig};
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    /// A flight's end frees a kit that does not double at once, before its loop has faded
    /// (`0x4c63de`): a flight that starts then sounds, and no third until that one ends too.
    #[test]
    fn a_flight_sounds_over_the_fading_one_of_its_kit() {
        const KIT: u32 = 700;
        for advanced_id in [0, 1] {
            let row = benilla_formats::SoundAdvancedRow {
                id: 1,
                duck: [1.0; 3],
                ..Default::default()
            };
            let whoosh = benilla_formats::SoundKit {
                advanced_id,
                flags: benilla_formats::sound_kit_flags::NO_DUPLICATES,
                ..kit(KIT, 50.0)
            };
            let mut rig = Rig::with([whoosh], [row]);
            rig.world.init_resource::<Messages<MissileSound>>();
            let flights = [(); 3].map(|()| rig.world.spawn(Transform::default()).id());
            let start = |at: usize| MissileSound::Start {
                entity: flights[at],
                kit_sound: KIT,
                // Apart, so no advanced one is beside another.
                pos: Vec3::X * 10.0 * at as f32,
            };
            let stop = |at: usize| MissileSound::Stop {
                entity: flights[at],
            };
            let mut route = |msgs: &[MissileSound], secs: f32| {
                for msg in msgs {
                    rig.world.write_message(msg.clone());
                }
                let ran = rig.world.run_system_once(route_missile_sounds);
                ran.expect("the router");
                rig.world.resource_mut::<Messages<MissileSound>>().clear();
                rig.frame(secs);
                rig.out().channels.len()
            };
            assert_eq!(route(&[start(0)], 0.1), 1);
            assert_eq!(route(&[], 3.0), 1, "at its full level: {advanced_id}");
            assert_eq!(route(&[start(1)], 0.1), 1, "refused: {advanced_id}");
            assert_eq!(route(&[stop(0), start(1)], 0.05), 2, "{advanced_id}");
            assert_eq!(route(&[], 0.2), 1, "the first has faded: {advanced_id}");
            assert_eq!(route(&[start(2)], 0.1), 1, "refused: {advanced_id}");
        }
    }

    /// A flight's end fades its loop over 0.15 s, whatever the row's own fade, with the missile gone
    /// (`0x70354c`, `0x702239`).
    #[test]
    fn a_flights_end_fades_its_loop() {
        const KIT: u32 = 700;
        for advanced in [false, true] {
            let row = benilla_formats::SoundAdvancedRow {
                id: 1,
                duck: [1.0; 3],
                ..Default::default()
            };
            let whoosh = benilla_formats::SoundKit {
                advanced_id: u32::from(advanced),
                ..kit(KIT, 50.0)
            };
            let mut rig = Rig::with([whoosh], [row]);
            rig.world.init_resource::<Messages<MissileSound>>();
            let missile = rig.world.spawn(Transform::default()).id();
            let route = |rig: &mut Rig, msg| {
                rig.world.write_message(msg);
                let ran = rig.world.run_system_once(route_missile_sounds);
                ran.expect("the router");
                rig.world.resource_mut::<Messages<MissileSound>>().clear();
            };
            let start = MissileSound::Start {
                entity: missile,
                kit_sound: KIT,
                pos: Vec3::ZERO,
            };
            route(&mut rig, start);
            rig.frames(4, 1.0);
            assert_eq!(rig.out().channels.len(), 1);
            route(&mut rig, MissileSound::Stop { entity: missile });
            rig.world.despawn(missile);
            assert!(rig.out().advanced.sounds().is_empty());
            rig.frame(0.075);
            let channels = &rig.out().channels;
            assert_eq!(channels.len(), 1, "advanced: {advanced}");
            let level = channels[0].fade.expect("it fades").level();
            assert!((level - 0.5).abs() < 1e-3, "{level}");
            rig.frame(0.08);
            assert!(rig.out().channels.is_empty());
        }
    }
}
