//! A type-11 car's model sequence: each frame the car's path span names a `SequenceID`, and on a
//! change the car's model plays it (`0x70daa0` -> `0x77fec0` -> `0x832ab0`), resolved through the
//! model's `AnimationData.dbc` fallback, so the Deeprun Tram's car plays its start, run and stop
//! and fires their keys. The same change feeds the car's object effects
//! ([`crate::sound::object_effect`]).

use bevy::prelude::*;

use super::{Transport, TransportAnchor};
use crate::units::entities::VisualAttached;
use benilla_assets::ModelAnimations;
use benilla_world::rig_anim::{AnimClock, AnimPlayer, ArmParams};

/// The sequence a car's model last set (`[+0x58]`), 506 until the first set (`0x70b63b`).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
#[component(storage = "SparseSet")]
pub(crate) struct CarSequence(pub(crate) u16);

/// The value before any set: one past the `AnimationData.dbc` ids, so the first span always sets.
pub(crate) const NO_SEQUENCE: u16 = 506;

/// Set each car's model sequence when its span's changes; only a car whose world object exists,
/// as the reference tests it before the set.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn drive_car_sequences(
    anim_data: Option<Res<crate::units::creature_anim::AnimData>>,
    anim_clock: Option<Res<AnimClock>>,
    time: Option<Res<Time>>,
    mut cars: Query<
        (
            Entity,
            &Transport,
            &TransportAnchor,
            Option<&mut CarSequence>,
            Option<(&ModelAnimations, &mut AnimPlayer)>,
        ),
        With<VisualAttached>,
    >,
    mut commands: Commands,
) {
    let clock = anim_clock.map_or_else(
        || {
            time.as_deref()
                .map_or_else(AnimClock::default, AnimClock::from_time)
        },
        |c| *c,
    );
    for (car, transport, anchor, last, model) in &mut cars {
        let Some(sequence) = transport.car_sequence(anchor) else {
            continue;
        };
        match last {
            Some(mut last) if last.0 != sequence => last.0 = sequence,
            Some(_) => continue,
            None if sequence == NO_SEQUENCE => continue,
            None => _ = commands.entity(car).insert(CarSequence(sequence)),
        }
        if benilla_assets::trace::enabled_for("ofx") {
            benilla_assets::trace::line("ofx", &format!("car {car} sequence {sequence}"));
        }
        let Some((anims, mut player)) = model else {
            continue;
        };
        let dir = match anim_data.as_deref() {
            Some(data) => anims.resolve(sequence, &data.0),
            None => benilla_assets::ResolvedAnim {
                id: sequence,
                dir_flags: 0,
            },
        };
        let Some(clip_idx) = anims.find_index(dir.id) else {
            continue;
        };
        let clip = &anims.clips[clip_idx as usize];
        player.arm_bone(
            0,
            clip_idx,
            clip,
            ArmParams {
                requested_id: Some(sequence),
                dir_flags: dir.dir_flags,
                blend: false,
                ..ArmParams::default()
            },
            &clock,
        );
    }
}
