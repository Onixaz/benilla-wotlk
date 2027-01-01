//! A questgiver GameObject's marker: it hangs on attachment 18 alone and stands on the world's
//! axes (`0x70cf30`), where a unit's turns with its body.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_assets::{m2_url, M2Model};
use benilla_protocol::EntityKind;

use super::{tall_scale, MarkerSeat};
use crate::units::entities::{GameObjects, OverheadFallback, ATTACH_OVERHEAD};
use benilla_session::net::NetEntity;

/// A GameObject marker's seat.
#[derive(Component)]
pub(super) struct UprightSeat;

/// What [`super::build_markers`] reads of a GameObject.
#[derive(SystemParam)]
pub(super) struct Objects<'w, 's> {
    entities: Query<'w, 's, (&'static NetEntity, Has<OverheadFallback>)>,
    catalog: Option<Res<'w, GameObjects>>,
    assets: Res<'w, AssetServer>,
}

impl Objects<'_, '_> {
    pub(super) fn is_gameobject(&self, entity: Entity) -> bool {
        self.entities
            .get(entity)
            .is_ok_and(|(net, _)| net.kind == EntityKind::GameObject)
    }

    /// The attach point of a built GameObject, in its model space: for an unrigged one, which has
    /// no joint or `BoneAttach` to hang from.
    pub(super) fn fixed_point(&self, entity: Entity, m2s: &Assets<M2Model>) -> Option<Vec3> {
        let (net, built) = self.entities.get(entity).ok()?;
        if net.kind != EntityKind::GameObject || !built {
            return None;
        }
        let path = self.catalog.as_ref()?.model_path(net.display_id?)?;
        let model = m2s.get(&self.assets.load::<M2Model>(m2_url(path)))?;
        crate::ui_host::portrait::attachment_point(
            &model.skeleton,
            &model.attachments,
            ATTACH_OVERHEAD,
        )
    }
}

/// [`super::bake_seat_scale`] for a GameObject, once, at attach: the reference cancels the attach
/// point's whole basis, rotation with scale (`0x70cf30`), then scales by the [`tall_scale`] of the
/// point's height over the object (`0x7444e0`). A point whose up axis reaches 0.99 along the world's
/// +Y keeps its turn (`0x70cfb3`-`0x70cfc1`).
pub(super) fn bake_upright_seats(
    mut commands: Commands,
    mut seats: Query<(Entity, &mut MarkerSeat, &ChildOf, &Transform), With<UprightSeat>>,
    placed: Query<&GlobalTransform, Without<MarkerSeat>>,
) {
    for (entity, mut seat, parent, tf) in &mut seats {
        if seat.scaled_at.is_some() {
            continue;
        }
        let (Ok(joint), Ok(object)) = (placed.get(parent.parent()), placed.get(seat.unit)) else {
            continue;
        };
        let basis = joint.affine().matrix3;
        let l = basis.x_axis.length();
        if l > 0.0 {
            let height = joint.transform_point(tf.translation).y - object.translation().y;
            let mut seated = tf.with_scale(Vec3::splat(tall_scale(height) / l));
            // The world's +Y is Bevy's -X.
            if -basis.y_axis.x < 0.99 {
                seated.rotation = joint.rotation().inverse();
            }
            commands.entity(entity).insert(seated);
            seat.scaled_at = Some(l);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A turned, scaled poster's marker comes out upright on the world's axes at unit scale, and a
    /// point past 4 yards up scales it by three eighths of its height.
    #[test]
    fn a_gameobjects_seat_cancels_its_turn_and_scale() {
        for (scale, up, want) in [(2.0, 1.0, 1.0), (2.0, 4.0, 3.0)] {
            let mut app = App::new();
            app.add_systems(Update, bake_upright_seats);
            let world = GlobalTransform::from(
                Transform::from_rotation(Quat::from_rotation_y(1.0)).with_scale(Vec3::splat(scale)),
            );
            let poster = app.world_mut().spawn(world).id();
            let seat = app
                .world_mut()
                .spawn((
                    MarkerSeat {
                        unit: poster,
                        scaled_at: None,
                    },
                    UprightSeat,
                    Transform::from_xyz(0.0, up, 0.0),
                    ChildOf(poster),
                ))
                .id();
            app.update();
            let tf = *app.world().entity(seat).get::<Transform>().unwrap();
            let placed = world.mul_transform(tf).compute_transform();
            assert!(placed.rotation.angle_between(Quat::IDENTITY) < 1e-3);
            assert!(
                placed.scale.abs_diff_eq(Vec3::splat(want), 1e-4),
                "{placed:?}"
            );
        }
    }

    /// An object laid with its up axis along the world's +Y keeps its marker's turn (`0x70cfc1`);
    /// laid the other way it does not.
    #[test]
    fn an_object_laid_along_world_y_keeps_its_markers_turn() {
        use std::f32::consts::FRAC_PI_2;
        for (roll, kept) in [(FRAC_PI_2, true), (-FRAC_PI_2, false)] {
            let mut app = App::new();
            app.add_systems(Update, bake_upright_seats);
            let turn = Quat::from_rotation_z(roll);
            let laid = GlobalTransform::from(Transform::from_rotation(turn));
            assert_eq!(
                benilla_assets::coords::bevy_to_wow(turn * Vec3::Y)[1] > 0.99,
                kept
            );
            let object = app.world_mut().spawn(laid).id();
            let seat = MarkerSeat {
                unit: object,
                scaled_at: None,
            };
            let seat = app
                .world_mut()
                .spawn((seat, UprightSeat, Transform::IDENTITY, ChildOf(object)))
                .id();
            app.update();
            let tf = *app.world().entity(seat).get::<Transform>().unwrap();
            let upright = (turn * tf.rotation).angle_between(Quat::IDENTITY) < 1e-3;
            assert_eq!(upright, !kept, "{tf:?}");
        }
    }
}
