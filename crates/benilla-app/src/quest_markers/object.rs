//! A questgiver GameObject's marker: it hangs on attachment 18 alone and stands on the world's
//! axes (`0x70cf30`), where a unit's turns with its body.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_assets::{m2_url, M2Model};
use benilla_protocol::EntityKind;

use super::MarkerSeat;
use crate::entities::{GameObjects, OverheadFallback, ATTACH_OVERHEAD};
use crate::net::NetEntity;

/// A GameObject marker's seat, naming its object.
#[derive(Component)]
pub(super) struct UprightSeat(pub(super) Entity);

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
        crate::portrait::attachment_point(&model.skeleton, &model.attachments, ATTACH_OVERHEAD)
    }
}

/// A GameObject marker's scale by the height of its point over the object (`0x7e5420`): 1, or
/// three eighths of a height past 4 yards.
fn tall_scale(height: f32) -> f32 {
    if height > 4.0 {
        height * 0.375
    } else {
        1.0
    }
}

/// [`super::bake_seat_scale`] for a GameObject, run first: the reference cancels the attach point's
/// whole basis, rotation with scale (`0x70cf30`), then scales by [`tall_scale`] (`0x7444e0`).
pub(super) fn bake_upright_seats(
    mut commands: Commands,
    mut seats: Query<(Entity, &mut MarkerSeat, &ChildOf, &Transform, &UprightSeat)>,
    placed: Query<&GlobalTransform, Without<MarkerSeat>>,
) {
    for (entity, mut seat, parent, tf, upright) in &mut seats {
        if seat.scaled {
            continue;
        }
        let (Ok(joint), Ok(object)) = (placed.get(parent.parent()), placed.get(upright.0)) else {
            continue;
        };
        let l = joint.affine().matrix3.x_axis.length();
        if l > 0.0 {
            let height = joint.transform_point(tf.translation).y - object.translation().y;
            commands.entity(entity).insert(
                tf.with_rotation(joint.rotation().inverse())
                    .with_scale(Vec3::splat(tall_scale(height) / l)),
            );
            seat.scaled = true;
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
                    MarkerSeat { scaled: false },
                    UprightSeat(poster),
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
}
