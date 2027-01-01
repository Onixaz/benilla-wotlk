//! [`WorldPoint`]: what is at a point and where a subject is, asked of the world rather than of one
//! subsystem: liquid and its surface height, whose room it is, what the eye is submerged in, the
//! nearest audible water. The subject is an [`Entity`] or a role, never an engine component.
//! `terrain_height_under` reads the MCNK heightfield alone, not what `WorldCollision` traces.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::liquid::{
    camera_claim, claim_in_doubt, describe_at, liquid_at, liquid_from, player_claim, room_claim,
    unit_claim, LiquidClaim, LiquidHit, LiquidSoundSource, RoomPlacements, Underwater,
    WaterChunkInfo,
};
use crate::surface::SurfaceUnderfoot;
use crate::terrain_stream::CurrentArea;
use crate::wmo_portal::{
    CameraInteriorClaim, CurrentAreaInterior, CurrentWmoGroup, PlayerWmoRoom, UnitWmoRoom, WmoRoom,
};
use benilla_assets::coords::wow_to_bevy;

/// Whose question it is: inside a building only that placement's MLIQ answers, outdoors only the
/// ADT's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Subject {
    /// The player's own body, from the link cast `wmo_portal` runs each frame.
    Player,
    /// The camera eye: the reference's branch of the environment probe. It differs from the body
    /// when the camera is outside the feet's room, and decides the submerged view.
    Eye,
    /// A streamed unit; its room is looked up here.
    Unit(Entity),
}

/// The world, asked about a point; read-only, so it never conflicts with a caller's parameters.
#[derive(SystemParam)]
pub struct WorldPoint<'w, 's> {
    liquids: Query<'w, 's, &'static WaterChunkInfo>,
    /// The XY grid over loaded surfaces: a point query walks only its cell's surfaces.
    index: Res<'w, crate::liquid::WaterIndex>,
    /// Liquid surfaces that also carry a sound class: the ambient-loop scan's population.
    sound_sources: Query<'w, 's, (&'static LiquidSoundSource, &'static WaterChunkInfo)>,
    /// The placed buildings a room's whole-group submersion override resolves against.
    placements: RoomPlacements<'w, 's>,
    player_room: Res<'w, PlayerWmoRoom>,
    eye_room: Res<'w, CameraInteriorClaim>,
    unit_rooms: Query<'w, 's, Ref<'static, UnitWmoRoom>>,
    units: Query<'w, 's, &'static crate::world_unit::WorldUnit>,
    underwater: Res<'w, Underwater>,
    surface: SurfaceUnderfoot<'w, 's>,
    /// Where the player is, as two answers that disagree on purpose: the area lookup's own cast,
    /// and the group their links stop at.
    area: Res<'w, CurrentArea>,
    interior: Res<'w, CurrentAreaInterior>,
    wmo_group: Res<'w, CurrentWmoGroup>,
    wmo_areas: Option<Res<'w, crate::wmo_portal::WmoAreas>>,
    /// The player's height, for its link point.
    viewer: Res<'w, crate::view::Viewer>,
}

/// Seeds a headless `World` (a `RunSystemOnce` harness runs no startup plugins) with every resource
/// [`WorldPoint`] needs, as the empty world; a resource added to [`WorldPoint`] is added here too.
pub fn init_world_point_resources(world: &mut bevy::prelude::World) {
    world.init_resource::<crate::liquid::WaterIndex>();
    world.init_resource::<Underwater>();
    world.init_resource::<crate::liquid::SubmergedEye>();
    world.init_resource::<PlayerWmoRoom>();
    world.init_resource::<CameraInteriorClaim>();
    world.init_resource::<bevy::prelude::Assets<benilla_assets::WmoModel>>();
    world.init_resource::<bevy::prelude::Assets<benilla_assets::AdtTile>>();
    world.init_resource::<crate::terrain_stream::TerrainStreamer>();
    world.init_resource::<CurrentArea>();
    world.init_resource::<CurrentAreaInterior>();
    world.init_resource::<CurrentWmoGroup>();
    world.init_resource::<crate::terrain_stream::FacetMap>();
    world.init_resource::<crate::view::Viewer>();
}

/// Lay a still 20 yd square of `kind` round the WoW origin at height `z`, outdoors, in a world seeded
/// by [`init_world_point_resources`].
pub fn lay_liquid_for_tests(
    world: &mut bevy::prelude::World,
    kind: benilla_formats::LiquidKind,
    z: f32,
) {
    use bevy::ecs::system::RunSystemOnce;
    let corners = [[-10.0, -10.0], [10.0, -10.0], [-10.0, 10.0], [10.0, 10.0]];
    world.spawn(WaterChunkInfo::new(
        crate::liquid::LiquidSource::AdtChunk,
        kind,
        [2, 2],
        corners.map(|[x, y]| [x, y, z]).to_vec(),
        vec![true],
    ));
    world
        .run_system_once(crate::liquid::maintain_water_index)
        .expect("the index is maintained");
}

/// The liquid whose loop plays ([`WorldPoint::nearest_liquid`]).
pub struct NearestLiquid {
    /// Squared horizontal distance from the query point, in WoW yards.
    pub(crate) dist_sq: f32,
    /// The wet point, WoW space: the emitter's position.
    pub point: [f32; 3],
    /// The surface's `LiquidType` id.
    pub liquid_type: u32,
}

impl WorldPoint<'_, '_> {
    /// Whose liquid answers for `who` standing at `wow`: [`Self::claim`], unless that room's claim
    /// may be a step old here, when `who` is linked anew first (`0x7a1bc0`).
    pub fn claim_at(&self, who: Subject, wow: [f32; 3]) -> LiquidClaim {
        let claim = self.claim(who);
        let height = match who {
            Subject::Player => self.viewer.height,
            Subject::Unit(e) => self.unit_height(e),
            // The eye's claim is cast after the camera has moved.
            Subject::Eye => return claim,
        };
        if !claim_in_doubt(self.over(wow), wow, claim) {
            return claim;
        }
        let mid = wow_to_bevy(wow) + Vec3::Y * (height * 0.5);
        room_claim(self.surface.interior_room(mid), &self.placements)
    }

    /// Whose liquid answers for `who`.
    pub fn claim(&self, who: Subject) -> LiquidClaim {
        match who {
            Subject::Player => player_claim(&self.player_room, &self.placements),
            Subject::Eye => camera_claim(&self.eye_room, &self.placements),
            Subject::Unit(e) => {
                unit_claim(self.unit_rooms.get(e).ok().as_deref(), &self.placements)
            }
        }
    }

    /// The loaded surfaces whose box covers `wow`'s XY.
    fn over(&self, wow: [f32; 3]) -> impl Iterator<Item = &WaterChunkInfo> {
        self.index
            .over(wow[0], wow[1])
            .iter()
            .filter_map(|&e| self.liquids.get(e).ok())
    }

    /// The liquid `wow` is in for this subject, lava and slime included, as a body's map entity
    /// records it (`0x7a1bc0`); [`liquid_at`] says which one answers where surfaces stack.
    pub fn liquid_at(&self, who: Subject, wow: [f32; 3]) -> Option<LiquidHit> {
        self.liquid_at_claimed(self.claim_at(who, wow), wow)
    }

    /// [`Self::liquid_at`] for a claim the caller already holds from [`Self::claim`], so a caller
    /// that also tests the claim looks the room up once.
    pub fn liquid_at_claimed(&self, claim: LiquidClaim, wow: [f32; 3]) -> Option<LiquidHit> {
        self.liquid_from_claimed(claim, wow, wow[2])
    }

    /// [`Self::liquid_at_claimed`] counting surfaces from the height `from`, for a unit in a room,
    /// whose pool counts from the bottom of its box (`0x7a1a75`).
    pub fn liquid_from_claimed(
        &self,
        claim: LiquidClaim,
        wow: [f32; 3],
        from: f32,
    ) -> Option<LiquidHit> {
        let hit = liquid_from(self.over(wow), wow, from, claim)?;
        // An outdoor body under the ground has no terrain liquid (`0x7a0953`-`0x7a0983`); over an
        // MCNK hole there is no ground to be under (`0x7ad3ef`).
        let buried = claim == LiquidClaim::Outdoors
            && !hit.pool
            && self
                .surface
                .terrain_height_under(wow_to_bevy(wow))
                .is_some_and(|ground| f64::from(wow[2]) + f64::from(0.01_f32) <= f64::from(ground));
        (!buried).then_some(hit)
    }

    /// Whether a liquid surface came, went or moved since the asking system last ran.
    pub fn liquids_changed(&self) -> bool {
        self.index.is_changed()
    }

    /// Whether `unit`'s room was claimed anew since the asking system last ran, as each is when a
    /// building comes or goes.
    pub fn room_changed(&self, unit: Entity) -> bool {
        self.unit_rooms.get(unit).is_ok_and(|r| r.is_changed())
    }

    /// The liquid at a bare point, no subject's room: the world's own query (`0x77f360` ->
    /// `0x7a0b00`), which asks no ground check.
    pub fn liquid_at_point(&self, wow: [f32; 3]) -> Option<LiquidHit> {
        liquid_at(self.over(wow), wow, LiquidClaim::Outdoors)
    }

    /// Every loaded liquid footprint over this XY, winner or not, for the `/liquid` command.
    pub fn describe_liquid_at(&self, who: Subject, wow: [f32; 3]) -> Vec<String> {
        describe_at(self.over(wow), wow, self.claim_at(who, wow))
    }

    /// Which liquid the camera eye is in.
    pub fn submersion(&self) -> benilla_formats::Submersion {
        self.underwater.0
    }

    /// The `TerrainType` id under a subject placed by `placed`, read by the `$FSD` sound, the death
    /// thud and the footprint decal alike; the reference keeps one per unit (unit `+0xa40`). `None`
    /// is the client's `-1`: silent, no print, and never the ground under a floor.
    pub fn terrain_type(
        &self,
        catalog: &benilla_formats::FootstepCatalog,
        who: Subject,
        placed: &GlobalTransform,
    ) -> Option<u32> {
        // A unit's map link is half its collision height up its model (`0x7370d0`).
        let height = match who {
            Subject::Unit(e) => self.unit_height(e),
            _ => 0.0,
        };
        let at = placed.transform_point(Vec3::Y * (height * 0.5));
        self.surface.terrain_type(catalog, at)
    }

    /// A unit's collision height, 0 for no unit.
    pub fn unit_height(&self, unit: Entity) -> f32 {
        self.units.get(unit).map_or(0.0, |unit| unit.height)
    }

    /// The WMO group a unit linked from `mid`, half its height up, stands in, interior or exterior,
    /// past a ship's open deck (`0x7a17e0`); `None` on the terrain. One link cast.
    pub fn standing_room(&self, mid: Vec3) -> Option<WmoRoom> {
        self.surface.standing_room(mid)
    }

    /// The finest area the player stands in, the client's area lookup with the WMO-interior claim;
    /// `None` until the ground tile is resident, or off-terrain.
    pub fn area(&self) -> Option<u32> {
        self.area.0
    }

    /// The MCNK `areaId` under a point (Bevy space), outdoors only; see [`Self::area`].
    pub fn area_id_under(&self, pos: Vec3) -> Option<u32> {
        self.surface.area_id_under(pos)
    }

    /// The terrain height under a point (Bevy space), from the MCNK heightfield.
    pub fn terrain_height_under(&self, pos: Vec3) -> Option<f32> {
        self.surface.terrain_height_under(pos)
    }

    /// Whether this point is inside a building: the faces-only down-ray, raced against the terrain.
    pub fn indoors_at(&self, feet_world: Vec3) -> bool {
        self.surface.indoors_at(feet_world)
    }

    /// The room the player is in: the `WMOAreaTable` join keys of the interior group their links
    /// stop at (the camera's when there is no body), or `None` in the open world.
    pub fn interior(&self) -> Option<crate::wmo_portal::WmoInteriorKeys> {
        self.interior.0
    }

    /// The `WMOAreaTable` row of the player's room (its `AreaTable` id and audio keys), by
    /// exact group row, then the whole-WMO default, then name set 0; `None` in the open world or
    /// without client data.
    pub fn interior_row(&self) -> Option<benilla_formats::WmoArea> {
        let keys = self.interior()?;
        let areas = self.wmo_areas.as_ref()?;
        areas
            .0
            .resolve(keys.wmo_id, keys.name_set, keys.group_area_id)
    }

    /// The two exact-key `WMOAreaTable` rows zone-text naming reads: the hit group's, which sets
    /// the subzone, and the WMO's default (`-1`) row, which may override the zone, with the claim's
    /// keys for dedup. No name-set fallback, unlike [`Self::interior_row`]: the reference names a
    /// room only by exact key.
    pub fn area_interior_rows(
        &self,
    ) -> Option<(
        crate::wmo_portal::WmoInteriorKeys,
        Option<benilla_formats::WmoArea>,
        Option<benilla_formats::WmoArea>,
    )> {
        let keys = self.interior()?;
        let areas = self.wmo_areas.as_ref()?;
        Some((
            keys,
            areas
                .0
                .group_row(keys.wmo_id, keys.name_set, keys.group_area_id)
                .cloned(),
            areas.0.default_row(keys.wmo_id, keys.name_set).cloned(),
        ))
    }

    /// The `WMOAreaTable` flags of a WMO's whole-WMO row and of one group's row, by exact key, as
    /// the minimap reads them (`0x7f5cd7`); `None` for a missing row or without client data.
    pub fn wmo_area_flags(
        &self,
        wmo_id: u32,
        name_set: u32,
        group_area_id: u32,
    ) -> (Option<u32>, Option<u32>) {
        let Some(areas) = self.wmo_areas.as_ref() else {
            return (None, None);
        };
        (
            areas.0.default_row(wmo_id, name_set).map(|r| r.flags),
            areas
                .0
                .group_row(wmo_id, name_set, group_area_id)
                .map(|r| r.flags),
        )
    }

    /// The MOGP id of the group the player's links stop at, interior or exterior, 0 over terrain.
    pub fn wmo_group(&self) -> u32 {
        self.wmo_group.0
    }

    /// The liquid whose ambient loop plays at `wow`: of the surfaces within `radius` in 3D whose
    /// `LiquidType` `keep` accepts, the one horizontally nearest (the world's liquid-sound
    /// query, `0x77f390`, picked by `0x4d21b0`). The point is the footprint's AABB clamp where the
    /// reference walks tiles.
    pub fn nearest_liquid(
        &self,
        wow: [f32; 3],
        radius: f32,
        keep: impl Fn(u32) -> bool,
    ) -> Option<NearestLiquid> {
        let mut best: Option<NearestLiquid> = None;
        for (src, info) in &self.sound_sources {
            if !keep(src.liquid_type) {
                continue;
            }
            let point = info.nearest_point_wow(wow[0], wow[1]);
            let flat_sq = (point[0] - wow[0]).powi(2) + (point[1] - wow[1]).powi(2);
            if flat_sq + (point[2] - wow[2]).powi(2) <= radius * radius
                && best.as_ref().is_none_or(|b| flat_sq < b.dist_sq)
            {
                best = Some(NearestLiquid {
                    dist_sq: flat_sq,
                    point,
                    liquid_type: src.liquid_type,
                });
            }
        }
        best
    }
}
