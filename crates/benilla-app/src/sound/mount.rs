//! The dismount sound, the one mount-transition sound the client plays: the dismount handler always
//! plays a fixed kit, resolved once at startup by name-match to `"SpiritWolf (DONOTRENAME)"`, at
//! the dismounting unit. It is not CreatureSoundData, and the attach path plays nothing, so
//! mounting is silent. A remount (id → id′) is not a dismount.

use bevy::prelude::*;

use benilla_assets::WorldAssets;
use benilla_session::net::{ActiveMover, FieldChanged};
use benilla_world::schedule::WorldStage;

use super::kit::{play_kit_ext, KitRef, PlayExtras, Priority, SoundCategory, SoundKits};
use super::{AudioListener, SoundConfig, SoundOutput};

/// The client's fixed dismount kit by SoundEntries `Name`, the constant.
const DISMOUNT_KIT: &str = "SpiritWolf (DONOTRENAME)";

/// Play the dismount kit on any streamed unit's `UNIT_FIELD_MOUNTDISPLAYID` edge to zero, or at an
/// `SMSG_DISMOUNT` drop, whose field edge then plays nothing: the drop already destroyed the mount.
/// The edge stream skips creates, so streaming in unmounted is not a dismount.
#[allow(clippy::too_many_arguments)] // a Bevy system's full input set
fn dismount_sounds(
    mut drops: MessageReader<crate::units::entities::MountDropped>,
    mut dropped: Local<std::collections::HashSet<Entity>>,
    mut edges: MessageReader<FieldChanged>,
    poses: Query<(&Transform, Has<ActiveMover>)>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    let (Some(mut kits), Some(assets)) = (kits, assets) else {
        return;
    };
    let listener = listener.pos;
    let mut plays = Vec::new();
    for d in drops.read() {
        dropped.insert(d.entity);
        plays.push((d.entity, d.display));
    }
    for e in edges.read() {
        if !e.unit_field(benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID) {
            continue;
        }
        // Any move of the field ends the drop's stand-in, a remount included.
        if !dropped.remove(&e.entity) && e.new == 0 {
            plays.push((e.entity, e.old));
        }
    }
    for (entity, old) in plays {
        let Ok((transform, own)) = poses.get(entity) else {
            continue;
        };
        debug!("dismount kit on {entity:?} (was mount {old})");
        if let Err(err) = play_kit_ext(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
            KitRef::Name(DISMOUNT_KIT),
            Some(transform.translation),
            SoundCategory::Sfx,
            PlayExtras {
                own,
                priority: Priority::of_own(own), // `0x74714f`
                ..default()
            },
        ) {
            warn!("dismount kit ({DISMOUNT_KIT}): {err:#}");
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_message::<crate::units::entities::MountDropped>()
        .add_systems(
            PostUpdate,
            dismount_sounds
                .in_set(super::SoundPlays)
                .in_set(WorldStage::Present),
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    /// The active mover's dismount is our own unit's (`0x7470d0`).
    #[test]
    fn the_active_movers_dismount_has_no_position() {
        let data = benilla_formats::wow_data_or_skip!();
        for (kind, case, own, _) in super::super::OWN_CASES {
            let mut world = World::new();
            let chain = benilla_formats::open_chain(&data).expect("open chain");
            super::super::deviceless_rig(&mut world, chain);
            world.init_resource::<Messages<crate::units::entities::MountDropped>>();
            world.init_resource::<Messages<FieldChanged>>();
            let unit = world.spawn(Transform::default()).id();
            super::super::stand_off(&mut world, unit, case);
            world.write_message(crate::units::entities::MountDropped {
                entity: unit,
                display: 2404,
            });
            world.run_system_once(dismount_sounds).unwrap();
            let kits = world.resource::<SoundKits>();
            let kit = kits.catalog().by_name(DISMOUNT_KIT).expect("its kit").id;
            assert_eq!(kits.opened(kit), own, "{kind:?} {case:?}");
        }
    }
}
