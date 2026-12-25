//! The liquid a unit stands in as its map entity records it (`0x7a1bc0`), for the readers that
//! ask more than its depth: the step's sound, spray and splash and the death thud. The depths that
//! start a swim and its splash are over the feet, past every rule here, so they read the world's
//! liquid directly.

use benilla_assets::coords::bevy_to_wow;
use benilla_formats::LiquidKind;
use benilla_world::liquid::{LiquidClaim, LiquidHit};
use benilla_world::world_point::{Subject, WorldPoint};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::entities::effect_size::EffectSizes;
use crate::entities::NoLiquidFlags;
use crate::net::{NetEntity, ObjectStore};

/// A surface counts from this far under the feet (`0x9f1968`).
pub(crate) const SURFACE_EPS: f32 = 0.01;

/// A liquid found under or over a unit's feet (`0x77f1e0`), of any kind.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct UnitLiquid {
    /// The height of its surface.
    pub(crate) surface: f32,
    /// A step splashes in it: the entity's flag `0x200`, which `0x77f220` answers.
    pub(crate) splashes: bool,
}

/// Where a unit stands for its liquid.
#[derive(Clone, Copy, Debug)]
struct Stance {
    /// The height of its origin.
    z: f32,
    /// Its map entity's box, bottom and top; `None` while its model is not loaded.
    bounds: Option<[f32; 2]>,
    /// It is in a room of a building.
    indoors: bool,
    /// It was made with [`NoLiquidFlags`].
    no_flags: bool,
}

/// The record of the `liquid` over a unit; `None` where it does not count.
///
/// - A room's pool counts from the **bottom of the unit's box** up (`0x7a1a75`), which most models
///   have half a yard or more under their feet; any other liquid from the feet (`0x7a1c07`).
/// - A building's pool, a room's or one outdoors (`0x7aebf2`), gives only water the leeway
///   (`0x7c846c`); the terrain's liquid has it in every kind (`0x7a093d`).
/// - The splash flag (`0x7a1c41`-`0x7a1ccc`) also wants the surface over the feet, slime's strictly,
///   and not over the top of the box. Magma's `LiquidType` row lacks the flag (`0x2`), and a unit
///   with [`NoLiquidFlags`] is given none.
/// - The flags go by kind, as every `LiquidType` row's do. 12340 takes them from the row an area names
///   in the liquid's place, if it names one (`0x9905c0`); no area names one with other flags
///   (`liquid_type`'s `an_areas_own_liquid_has_the_flags_of_the_one_it_replaces`).
fn record(liquid: Option<LiquidHit>, at: Stance) -> Option<UnitLiquid> {
    let LiquidHit {
        surface_z: surface,
        kind,
        pool,
    } = liquid?;
    let water = !matches!(kind, LiquidKind::Magma | LiquidKind::Slime);
    let [bottom, top] = at.bounds.unwrap_or([at.z, f32::INFINITY]);
    let leeway = if water || !pool { SURFACE_EPS } else { 0.0 };
    let from = if at.indoors { bottom } else { at.z };
    let found = surface + leeway > from;
    let over_feet = if water {
        surface + SURFACE_EPS > at.z
    } else {
        surface > at.z
    };
    found.then_some(UnitLiquid {
        surface,
        splashes: kind != LiquidKind::Magma && !at.no_flags && over_feet && surface <= top,
    })
}

type Standing = (
    &'static NetEntity,
    &'static GlobalTransform,
    Option<&'static ObjectStore>,
    Has<NoLiquidFlags>,
);

/// Reads units' liquid records.
#[derive(SystemParam)]
pub(crate) struct UnitLiquids<'w, 's> {
    units: Query<'w, 's, Standing>,
    sizes: EffectSizes<'w>,
}

impl UnitLiquids<'_, '_> {
    /// The liquid `unit` stands in, by its own room's claim.
    pub(crate) fn of(&self, world: &WorldPoint, unit: Entity) -> Option<UnitLiquid> {
        let (net, at, store, no_flags) = self.units.get(unit).ok()?;
        let who = Subject::Unit(unit);
        let wow = bevy_to_wow(at.translation());
        let liquid = world.liquid_at(who, wow);
        let stance = Stance {
            z: wow[2],
            bounds: self
                .sizes
                .box_heights(net, store, at)
                .map(|b| b.map(|h| wow[2] + h)),
            indoors: matches!(world.claim(who), LiquidClaim::Inside { .. }),
            no_flags,
        };
        record(liquid, stance)
    }

    /// How deep `unit` stands in it, from its feet to the surface.
    pub(crate) fn depth(&self, world: &WorldPoint, unit: Entity) -> Option<f32> {
        let (_, at, ..) = self.units.get(unit).ok()?;
        Some(self.of(world, unit)?.surface - at.translation().y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use LiquidKind::*;

    /// A unit at 10 yd whose box runs from 1 yd under its feet to 3 yd over them.
    const OUTDOORS: Stance = Stance {
        z: 10.0,
        bounds: Some([9.0, 13.0]),
        indoors: false,
        no_flags: false,
    };
    const INDOORS: Stance = Stance {
        indoors: true,
        ..OUTDOORS
    };

    /// Whether a surface of `kind` at `surface` splashes, the terrain's outdoors and a pool's in a
    /// room; `None` where it does not count.
    fn splashes(surface: f32, kind: LiquidKind, at: Stance) -> Option<bool> {
        from(at.indoors, surface, kind, at)
    }

    /// The same for a surface that is a building's `pool` or the terrain's.
    fn from(pool: bool, surface: f32, kind: LiquidKind, at: Stance) -> Option<bool> {
        let hit = LiquidHit {
            surface_z: surface,
            kind,
            pool,
        };
        record(Some(hit), at).map(|l| l.splashes)
    }

    /// A unit's depth in the world's liquid, of every kind.
    #[test]
    fn a_unit_is_as_deep_in_magma_and_slime_as_in_water() {
        use bevy::ecs::system::RunSystemOnce;
        for kind in [Still, Ocean, Slime, Magma] {
            let mut world = World::new();
            benilla_world::world_point::init_world_point_resources(&mut world);
            benilla_world::world_point::lay_liquid_for_tests(&mut world, kind, 1.5);
            let net = NetEntity {
                kind: benilla_protocol::EntityKind::Unit,
                display_id: None,
                scale: 1.0,
            };
            let unit = world.spawn((net, GlobalTransform::default())).id();
            let depth = world
                .run_system_once(move |liquids: UnitLiquids, point: WorldPoint| {
                    liquids.depth(&point, unit)
                })
                .unwrap();
            assert_eq!(depth, Some(1.5), "{kind:?}");
        }
    }

    /// Every kind counts over the feet; water, ocean and slime splash up to the top of the box,
    /// magma never, and nothing for a unit made without the liquid's flags.
    #[test]
    fn every_kind_counts_and_all_but_magma_splash() {
        for stance in [OUTDOORS, INDOORS] {
            for kind in [Still, Rapids, Ocean, Slime] {
                assert_eq!(splashes(10.5, kind, stance), Some(true), "{kind:?}");
                assert_eq!(splashes(13.0, kind, stance), Some(true), "{kind:?}");
                assert_eq!(splashes(13.1, kind, stance), Some(false), "over its box");
            }
            assert_eq!(splashes(10.5, Magma, stance), Some(false));
            assert_eq!(splashes(f32::MAX, Still, stance), Some(false), "a flood");
            let unflagged = Stance {
                no_flags: true,
                ..stance
            };
            assert_eq!(splashes(10.5, Still, unflagged), Some(false));
        }
    }

    /// Out of doors a surface under the feet does not count, for a unit without the flags too; at
    /// the very feet water splashes and slime does not.
    #[test]
    fn a_surface_under_the_feet_is_under_dry_ground() {
        assert_eq!(record(None, OUTDOORS), None);
        assert_eq!(record(None, INDOORS), None);
        let unflagged = Stance {
            no_flags: true,
            ..OUTDOORS
        };
        for (kind, stance) in [(Still, OUTDOORS), (Magma, OUTDOORS), (Still, unflagged)] {
            assert_eq!(splashes(9.5, kind, stance), None);
        }
        assert_eq!(splashes(10.0, Still, OUTDOORS), Some(true));
        assert_eq!(splashes(10.0, Slime, OUTDOORS), Some(false));
    }

    /// At the very feet and just under them a building's pool outdoors counts for water alone; the
    /// terrain's liquid counts in every kind. Over the feet the two are the same.
    #[test]
    fn a_pool_outdoors_gives_only_water_the_leeway() {
        for surface in [10.0, 9.995] {
            for (kind, terrain, pool) in [
                (Still, Some(true), Some(true)),
                (Ocean, Some(true), Some(true)),
                (Slime, Some(false), None),
                (Magma, Some(false), None),
            ] {
                assert_eq!(from(false, surface, kind, OUTDOORS), terrain, "{kind:?}");
                assert_eq!(from(true, surface, kind, OUTDOORS), pool, "{kind:?}");
            }
        }
        for kind in [Still, Ocean, Slime, Magma] {
            let over = from(true, 10.005, kind, OUTDOORS);
            assert_eq!(over, from(false, 10.005, kind, OUTDOORS), "{kind:?}");
            assert_eq!(over, Some(kind != Magma), "{kind:?}");
            // Its box starts a yard under the feet, which counts in a room alone.
            assert_eq!(from(true, 9.5, kind, OUTDOORS), None, "{kind:?}");
        }
    }

    /// A room's pool counts from the bottom of the unit's box, and only one under the box leaves
    /// dry ground.
    #[test]
    fn a_rooms_pool_counts_from_the_bottom_of_the_box() {
        for kind in [Still, Slime, Magma] {
            assert_eq!(splashes(9.5, kind, INDOORS), Some(false), "{kind:?}");
            assert_eq!(splashes(8.9, kind, INDOORS), None, "{kind:?}");
        }
        assert_eq!(splashes(9.0, Still, INDOORS), Some(false), "the leeway");
        assert_eq!(splashes(9.0, Slime, INDOORS), None);
        // A box that starts over the feet leaves the shallowest pool out.
        let raised = Stance {
            bounds: Some([10.3, 13.0]),
            ..INDOORS
        };
        assert_eq!(splashes(10.2, Still, raised), None);
        let loading = Stance {
            bounds: None,
            ..INDOORS
        };
        assert_eq!(splashes(9.5, Still, loading), None);
        assert_eq!(splashes(10.5, Still, loading), Some(true));
    }
}
