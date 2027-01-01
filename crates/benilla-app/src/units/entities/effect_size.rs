//! The size of a spell effect that takes its unit's (flag `0x200`, tested at `0x6f8b9b`): a world
//! effect or an attach row planted on a unit, and a footstep's spray and splash. An effect at a
//! point of its own, an area kit's or the resist burst, has no such flag and starts from 1.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_protocol::EntityKind;

use benilla_session::net::{NetEntity, ObjectStore};

use super::{Creatures, GameObjects};

/// What a yard of the model's box adds (`0xa32b2c`).
const PER_YARD: f32 = 0.3;

/// The factor of the unit's model (`0x6f7950`): 0.3 per yard of its header box's shorter side on
/// the ground (`0x6f79c1`), never under 1, times the `WorldEffectScale` of the unit's model row.
/// While the model is not loaded it is 1, without the row's.
fn model_factor(model_box: Option<[Vec3; 2]>, world_effect_scale: f32) -> f32 {
    let Some([min, max]) = model_box else {
        return 1.0;
    };
    let side = (max.x - min.x).min(max.z - min.z);
    (side * PER_YARD).max(1.0) * world_effect_scale
}

/// The display tables the size reads.
#[derive(SystemParam)]
pub(crate) struct EffectSizes<'w> {
    pub(super) creatures: Option<Res<'w, Creatures>>,
    objects: Option<Res<'w, GameObjects>>,
}

impl EffectSizes<'_> {
    /// The size an effect on the object placed by `at` starts from, before its
    /// `SpellVisualEffectName` row: the model's factor times the true scale.
    pub(crate) fn of(
        &self,
        net: Option<&NetEntity>,
        store: Option<&ObjectStore>,
        at: &GlobalTransform,
    ) -> f32 {
        let (model_box, scale) = self.model(net, store, at);
        let row = net
            .filter(|n| matches!(n.kind, EntityKind::Unit | EntityKind::Player))
            .and_then(|n| {
                Some(
                    self.creatures
                        .as_ref()?
                        .catalog
                        .world_effect_scale(n.display_id?),
                )
            });
        scale * model_factor(model_box, row.unwrap_or(1.0))
    }

    /// The bottom and top of the object's map-entity box over its origin, in yards: the header box
    /// of its model at its true scale (`0x737319`). `None` while the model is not loaded.
    pub(crate) fn box_heights(
        &self,
        net: &NetEntity,
        store: Option<&ObjectStore>,
        at: &GlobalTransform,
    ) -> Option<[f32; 2]> {
        let (model_box, scale) = self.model(Some(net), store, at);
        model_box.map(|[min, max]| [min.y * scale, max.y * scale])
    }

    /// The header box of the object's model and its true scale (`0x71c0e0`). A mounted unit's box
    /// is its mount's, and its true scale has the mount display's column in, which the unit's own
    /// transform leaves to the mount.
    fn model(
        &self,
        net: Option<&NetEntity>,
        store: Option<&ObjectStore>,
        at: &GlobalTransform,
    ) -> (Option<[Vec3; 2]>, f32) {
        let own = at.to_scale_rotation_translation().0.x;
        let Some((net, display)) = net.and_then(|n| Some((n, n.display_id?))) else {
            return (None, own);
        };
        if net.kind == EntityKind::GameObject {
            let model_box = self.objects.as_ref().and_then(|o| o.loaded_box(display));
            return (model_box, own);
        }
        let Some(creatures) = self.creatures.as_deref() else {
            return (None, own);
        };
        let mount = store
            .map(|s| s.0.unit_mount_display_id())
            .filter(|&d| d != 0);
        let column = mount
            .and_then(|d| creatures.catalog.display_scale(d))
            .unwrap_or(1.0);
        (creatures.loaded_box(mount.unwrap_or(display)), own * column)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use benilla_formats::CreatureCatalog;
    use benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
    use bevy::ecs::system::RunSystemOnce;

    /// A box whose shorter ground side is `yards`.
    fn side(yards: f32) -> [Vec3; 2] {
        [Vec3::ZERO, Vec3::new(2.0 * yards, 9.0, yards)]
    }

    /// The displays of the tests below: a small body, a mammoth's box, the mammoth's box under a
    /// halving row, and one whose model has not loaded.
    pub(crate) const SMALL: u32 = 1;
    pub(crate) const LARGE: u32 = 2;
    pub(crate) const HALVED: u32 = 3;
    pub(crate) const LOADING: u32 = 4;
    /// `LARGE`'s box with its sides exchanged, and a long thin one.
    const TURNED: u32 = 5;
    const THIN: u32 = 6;

    /// `Creatures` with those displays, `LARGE`'s and `HALVED`'s boxes 10 yd wide.
    pub(crate) fn creatures() -> Creatures {
        Creatures::sized_for_tests(
            CreatureCatalog::from_effect_scales([
                (SMALL, 1.0, 1.0),
                (LARGE, 1.0, 1.5),
                (HALVED, 0.5, 1.0),
                (LOADING, 0.5, 1.0),
                (TURNED, 1.0, 1.0),
                (THIN, 1.0, 1.0),
            ]),
            [
                (SMALL, side(2.0)),
                (LARGE, side(10.0)),
                (HALVED, side(10.0)),
                (TURNED, [Vec3::ZERO, Vec3::new(10.0, 9.0, 20.0)]),
                (THIN, [Vec3::ZERO, Vec3::new(2.0, 9.0, 40.0)]),
            ],
        )
    }

    pub(crate) fn wearing(display: u32) -> NetEntity {
        NetEntity {
            kind: EntityKind::Unit,
            display_id: Some(display),
            scale: 1.0,
        }
    }

    fn size(display: u32, mount: u32, scale: f32) -> f32 {
        let mut world = World::new();
        world.insert_resource(creatures());
        let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
            FIELD_UNIT_MOUNTDISPLAYID,
            mount,
        )]));
        let at = GlobalTransform::from_scale(Vec3::splat(scale));
        world
            .run_system_once(move |sizes: EffectSizes| {
                sizes.of(Some(&wearing(display)), Some(&store), &at)
            })
            .unwrap()
    }

    /// The box's shorter ground side alone, never its height, and never under 1.
    #[test]
    fn a_small_model_leaves_the_true_scale_and_a_large_one_adds_its_box() {
        assert_eq!(size(SMALL, 0, 1.0), 1.0);
        assert_eq!(size(SMALL, 0, 2.0), 2.0, "the true scale");
        assert!((size(LARGE, 0, 1.0) - 3.0).abs() < 1e-5);
        assert!((size(LARGE, 0, 2.0) - 6.0).abs() < 1e-5);
    }

    /// The shorter side counts whichever way the box lies, so a long thin model stays at 1.
    #[test]
    fn a_wide_model_and_a_deep_one_count_their_shorter_side() {
        assert!((size(LARGE, 0, 1.0) - 3.0).abs() < 1e-5, "20 by 10 yd");
        assert!((size(TURNED, 0, 1.0) - 3.0).abs() < 1e-5, "10 by 20 yd");
        assert_eq!(size(THIN, 0, 1.0), 1.0, "2 by 40 yd");
    }

    /// `WorldEffectScale` multiplies past the floor of 1, and counts only with a loaded model.
    #[test]
    fn the_rows_scale_counts_once_the_model_is_loaded() {
        assert!((size(HALVED, 0, 1.0) - 1.5).abs() < 1e-5);
        assert_eq!(size(LOADING, 0, 2.0), 2.0);
    }

    /// Mounted, the box and the scale column are the mount's, the row the rider's own.
    #[test]
    fn a_mounted_units_box_is_its_mounts() {
        assert!((size(SMALL, LARGE, 1.0) - 1.5 * 3.0).abs() < 1e-5);
        assert!((size(HALVED, LARGE, 1.0) - 1.5 * 3.0 * 0.5).abs() < 1e-5);
    }
}
