//! The `TerrainType` id under a unit, answered in one place. The reference keeps it on the unit
//! (`+0xa40`), cast again when the unit's map link moves (`0x7c2a70`), and four readers share it:
//! the footprint (`0x723b61`), the footstep spray (`0x723ce6`), the footstep sound (`0x7472e8`) and
//! the death thud (`0x74666f`). Here each reader's event casts it: a step or a death, no frame.
//!
//! The ray goes down through every WMO of the map, a building's or a ship's, and the ground: see
//! [`benilla_movement::floor`]. `None` is the reference's `−1`: silent, no print, and never the
//! ground under a floor.

use bevy::prelude::*;

use benilla_assets::coords::bevy_to_wow;
use benilla_assets::{AdtTile, WmoModel};
use benilla_formats::FootstepCatalog;
use benilla_movement::floor::{self, Floor};

use crate::terrain_stream::{
    area_id_under, ground_effect_under, terrain_height_under, TerrainStreamer, WorldFacets,
};
use crate::wmo_portal::{indoors_at, LinkCast, LinkClaim, LinkPose, WmoPortalInstance, WmoRoom};

/// The MCNK heightfield alone, for a per-step caller the full query param would weigh down.
#[derive(bevy::ecs::system::SystemParam)]
pub struct TerrainHeight<'w> {
    streamer: Option<Res<'w, TerrainStreamer>>,
    adt_tiles: Option<Res<'w, Assets<AdtTile>>>,
}

impl TerrainHeight<'_> {
    /// The heightfield's height under `pos` (Bevy space), `None` off the streamed set.
    pub fn at(&self, pos: Vec3) -> Option<f32> {
        terrain_height_under(self.streamer.as_deref()?, self.adt_tiles.as_deref()?, pos)
    }
}

/// The placements and terrain the surface question rays, read live so no answer outlives its
/// placement.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct SurfaceUnderfoot<'w, 's> {
    wmos: Res<'w, Assets<WmoModel>>,
    instances: Query<'w, 's, &'static WmoPortalInstance>,
    links: LinkCast<'w, 's>,
    streamer: Res<'w, TerrainStreamer>,
    adt_tiles: Res<'w, Assets<AdtTile>>,
    /// The map's WMOs, the game objects' among them.
    facets: WorldFacets<'w>,
}

impl SurfaceUnderfoot<'_, '_> {
    /// The `TerrainType` id under a unit whose map link is at `at` (Bevy space); `None` is the
    /// reference's `−1`.
    pub(crate) fn terrain_type(&self, cat: &FootstepCatalog, at: Vec3) -> Option<u32> {
        let [x, y, z] = bevy_to_wow(at);
        match floor::under(
            self.facets.map().wmo_defs(),
            benilla_movement::math::Vec3::new(x, y, z),
            self.terrain_height_under(at),
        ) {
            Floor::Wmo(kind) => kind,
            Floor::Ground => ground_effect_under(&self.streamer, &self.adt_tiles, at)
                .and_then(|e| cat.terrain_of(e)),
        }
    }

    /// The group a unit linked from `mid`, half its height up, stands in, interior or exterior
    /// (`0x7a17e0`); `None` on the terrain.
    pub(crate) fn standing_room(&self, mid: Vec3) -> Option<WmoRoom> {
        self.links
            .at(LinkPose::unit(mid))
            .standing()
            .map(LinkClaim::place)
    }

    /// The room a unit linked from `mid` is in: [`Self::standing_room`] where that group is an
    /// interior (`0x7a14ce`).
    pub(crate) fn interior_room(&self, mid: Vec3) -> Option<WmoRoom> {
        self.links
            .at(LinkPose::unit(mid))
            .standing()
            .filter(|c| !c.exterior)
            .map(LinkClaim::place)
    }

    /// The MCNK `areaId` under `pos` (Bevy space), without the WMO claim that the player's own
    /// [`crate::terrain_stream::CurrentArea`] includes.
    pub fn area_id_under(&self, pos: Vec3) -> Option<u32> {
        area_id_under(&self.streamer, &self.adt_tiles, pos)
    }

    /// The MCNK heightfield's height under `pos` (Bevy space), `None` off the streamed set; not
    /// the physics trimesh, which may differ.
    pub fn terrain_height_under(&self, pos: Vec3) -> Option<f32> {
        terrain_height_under(&self.streamer, &self.adt_tiles, pos)
    }

    /// Whether `feet_world` is inside a building: the faces-only down-ray raced against the
    /// terrain, so the grass above a mine's tunnels is outdoors.
    pub fn indoors_at(&self, feet_world: Vec3) -> bool {
        indoors_at(
            &self.wmos,
            self.instances,
            &self.streamer,
            &self.adt_tiles,
            feet_world,
        )
    }
}
