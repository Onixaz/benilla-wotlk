//! What the streamed world answers about a position: MCSH ground shade, ground effect, terrain
//! height, and the area authority (the `AreaTable.dbc` leaf under the player's feet).

use benilla_assets::coords::bevy_to_wow;
use benilla_assets::{AdtTile, MapCatalogRes, WmoModel};
use benilla_formats::{
    chunk_tile_of, ground_effect_tile_of, mcsh_shadowed_at, terrain_tile_of, ChunkMesh,
};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::{TerrainStreamer, TileState};
use crate::wmo_portal::{
    column_in_collision_bounds, down_ray_claim, terrain_z_local, LinkCast, LinkClaim, LinkClaims,
    LinkPlacements, LinkPose, WmoAreas, WmoInteriorKeys, EXTERIOR, POSITION_PROBE_LIFT,
};

/// The `AreaTable.dbc` id under the player's feet, written by [`update_current_area`]. `None` until
/// the ground tile is resident, and again whenever there is no avatar: it lives with the character
/// session, not the process.
#[derive(Resource, Default, PartialEq, Eq)]
pub struct CurrentArea(pub Option<u32>);

/// The set of [`update_current_area`]. Every consumer that acts on the area orders after it, so
/// leaf, indoor bit and names come from one frame (the reference resolves them in one pass).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AreaAuthoritySet;

/// Outcome of the spawn-time MCSH ground-shade lookup.
pub enum ShadeResolve {
    /// `true`: the base sits on MCSH-shadowed terrain; `false`: lit, or no loaded ground tile.
    Ready(bool),
    /// The ground tile is still decoding: defer the spawn a frame rather than bake it lit.
    Pending,
}

/// A doodad's ground shade by a global position → tile → chunk MCSH lookup at its origin, not a
/// sample of the tile that registered it. A tile outside the loaded set reads lit, as the
/// reference's null tile does.
pub fn doodad_ground_shade(
    streamer: &TerrainStreamer,
    adt_tiles: &Assets<AdtTile>,
    bevy_pos: Vec3,
) -> ShadeResolve {
    let wow = bevy_to_wow(bevy_pos);
    let (tx, ty) = chunk_tile_of(wow);
    match streamer.tiles.get(&(tx as i32, ty as i32)) {
        None => ShadeResolve::Ready(false),
        Some(ts) => match adt_tiles.get(&ts.handle) {
            None => ShadeResolve::Pending,
            Some(adt) => ShadeResolve::Ready(mcsh_shadowed_at(&adt.chunks, wow).unwrap_or(false)),
        },
    }
}

/// The MCNK `areaId` under a Bevy-space position: the outdoor leg of the reference's area lookup,
/// for any unit, with no interior claim. An `areaId` of 0 (unassigned) is a miss.
pub fn area_id_under(
    streamer: &TerrainStreamer,
    adt_tiles: &Assets<AdtTile>,
    bevy_pos: Vec3,
) -> Option<u32> {
    let wow = bevy_to_wow(bevy_pos);
    let (tx, ty) = chunk_tile_of(wow);
    let ts = streamer.tiles.get(&(tx as i32, ty as i32))?;
    let adt = adt_tiles.get(&ts.handle)?;
    benilla_formats::area_id_at(&adt.chunks, wow).filter(|&id| id != 0)
}

/// The `GroundEffectTexture` id under a Bevy-space position, the footstep terrain type.
pub fn ground_effect_under(
    streamer: &TerrainStreamer,
    adt_tiles: &Assets<AdtTile>,
    bevy_pos: Vec3,
) -> Option<u32> {
    let wow = bevy_to_wow(bevy_pos);
    let (tx, ty) = ground_effect_tile_of(wow);
    let ts = streamer.tiles.get(&(tx as i32, ty as i32))?;
    let adt = adt_tiles.get(&ts.handle)?;
    benilla_formats::ground_effect_at(&adt.chunks, wow)
}

/// The terrain height (WoW `z`) under a Bevy-space position: the terrain leg of the reference's
/// down-ray arbitration (also in the area lookup), which wins the column when the ground is
/// strictly nearer than the WMO. `None` is no terrain in the column (off the ring, decoding, or an
/// MCNK hole over a cave mouth), never ground at 0.
pub fn terrain_height_under(
    streamer: &TerrainStreamer,
    adt_tiles: &Assets<AdtTile>,
    bevy_pos: Vec3,
) -> Option<f32> {
    terrain_height_under_cached(streamer, adt_tiles, bevy_pos, &mut None)
}

/// [`terrain_height_under`] for many columns at once: the tile resolves once per tile change.
pub fn terrain_height_under_cached<'a>(
    streamer: &TerrainStreamer,
    adt_tiles: &'a Assets<AdtTile>,
    bevy_pos: Vec3,
    cache: &mut Option<((i32, i32), &'a AdtTile)>,
) -> Option<f32> {
    let wow = bevy_to_wow(bevy_pos);
    let (tx, ty) = terrain_tile_of(wow);
    let key = (tx as i32, ty as i32);
    let adt = match cache {
        Some((k, adt)) if *k == key => *adt,
        _ => {
            let ts = streamer.tiles.get(&key)?;
            let adt = adt_tiles.get(&ts.handle)?;
            *cache = Some((key, adt));
            adt
        }
    };
    benilla_formats::terrain_height_at(&adt.chunks, wow)
}

/// A WMO group the reference names at a position: its exact `WMOAreaTable` keys, its raw WMO
/// group index, its WMO's path hash and its exterior class (`MOGP` `0x8`). The area query's
/// position ray (`0x77fa00` -> `0x7a30d0`) names the leaf's group; the body's link cast
/// (`0x7c2a70` -> `0x7c28f0`) names the claimed one (`0x78f0ec`, `0x77f090`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WmoGroupAt {
    pub keys: WmoInteriorKeys,
    /// The group's raw per-WMO index (`0x7a1629`, `0x7a1968`).
    pub group_num: u32,
    /// The WMO's path hash (`0x7a1958`-`0x7a195e`).
    pub hash: u32,
    /// The group's `MOGP` `0x8` EXTERIOR flag: `0x77f090` reports the group outside when set.
    pub exterior: bool,
}

/// What one zone-step sample reads at a point: the leaf area id from the position query
/// (`0x77fa00`), the WMO group the body's link cast claims (`0x78f0ec` -> `0x77f160` ->
/// `0x7a18d0`), the one that names it, and each group's exact `WMOAreaTable` rows.
pub struct AreaSample {
    /// The leaf `AreaTable` id under the position (`0x77fa00` at `0x78f03f`), `None` for no area.
    pub area: Option<u32>,
    /// The claimed WMO group (`0x77f160` -> `0x7a18d0`): the entity link cast's group, interior or
    /// exterior, past an exterior group of a moved placement (`0x7a1923`): on a ship's open deck
    /// none.
    pub nearest: Option<WmoGroupAt>,
    /// `0x77f090`'s inside verdict on the claimed group (`0x7a14e8`, `0x7a14f1`): it is not
    /// exterior.
    pub inside: bool,
    /// The claimed group's rows, which the sound step reads (`0x7a1640`).
    pub wmo_rows: Option<WmoRows>,
    /// The group the name walks take (`0x7a1500`, `0x7a15b0`), past every moved placement
    /// (`0x7a1430`): the claimed one, but in a ship's cabin what is under the ship.
    pub named: Option<WmoGroupAt>,
    /// [`Self::named`]'s rows.
    pub named_rows: Option<WmoRows>,
}

/// A group's keys and its two exact `WMOAreaTable` rows, its own and its WMO's: absent over terrain
/// or without the catalog.
pub type WmoRows = (
    WmoInteriorKeys,
    Option<benilla_formats::WmoArea>,
    Option<benilla_formats::WmoArea>,
);

/// What `0x77fbf0` reads on a body's map entity: its link cast's claimed group, the group's
/// `WMOAreaTable` row flags and, with no claimed group, the terrain chunk's area id.
pub struct PlaceSample {
    /// The link cast's claimed group (`0x7a13e0`, skip-hidden walk), `None` over terrain.
    pub claimed: Option<WmoGroupAt>,
    /// The claimed group's exact `WMOAreaTable` row flags (`0x77fc64`, `0x77fc75`), 0 absent.
    pub group_flags: u32,
    /// The terrain chunk's area id at the position (`0x7a0490`), read with no claimed group.
    pub terrain_area: Option<u32>,
}

/// The shared placement walk at a position: the terrain height under the probe and the nearest
/// WMO group, interior or exterior.
struct AreaWalk {
    nearest: Option<WmoGroupAt>,
}

/// The area at a position by the reference's query (`0x77fa00`), read live from the streamed
/// terrain and WMO placements: the zone update's source at its step (`0x78f020` at `0x78f03f`),
/// and the body link cast (`0x7c2a70` -> `0x7c28f0`) the map-object walks read.
#[derive(SystemParam)]
pub struct AreaAtPosition<'w, 's> {
    streamer: Res<'w, TerrainStreamer>,
    adt_tiles: Res<'w, Assets<AdtTile>>,
    wmos: Res<'w, Assets<WmoModel>>,
    instances: LinkPlacements<'w, 's>,
    links: LinkCast<'w, 's>,
    wmo_areas: Option<Res<'w, WmoAreas>>,
    current_map: Option<Res<'w, crate::world_map::CurrentMap>>,
    maps: Option<Res<'w, MapCatalogRes>>,
}

impl AreaAtPosition<'_, '_> {
    /// The placement walk at `pos`: one tile lookup and chunk height read, then per placed WMO a
    /// column bounds test and a group down-ray for each owning the column; no allocation.
    fn walk(&self, pos: Vec3) -> AreaWalk {
        let probe = pos + Vec3::Y * POSITION_PROBE_LIFT;
        let terrain = terrain_height_under(&self.streamer, &self.adt_tiles, probe);
        let mut nearest: Option<(f32, WmoGroupAt)> = None;
        for (_, inst, moved) in &self.instances {
            // The query casts past every moved placement (`0x7a3167`, its mask at `0x77fade`).
            let Some(model) = self.wmos.get(&inst.handle).filter(|_| !moved) else {
                continue;
            };
            let local_from_world = inst.world_from_local.inverse();
            let eye_local = bevy_to_wow(local_from_world.transform_point3(probe));
            if !column_in_collision_bounds(model.collision_bounds, eye_local, false) {
                continue;
            }
            let terrain_local = terrain.map(|z| terrain_z_local(&local_from_world, probe, z));
            let Some(claim) = down_ray_claim(
                &model.group_collision_tris,
                &model.group_collision_bounds,
                &model.group_collision_grids,
                &model.group_nav,
                eye_local,
                terrain_local,
                EXTERIOR,
            ) else {
                continue;
            };
            let group_area_id = model
                .group_nav
                .get(claim.group)
                .map_or(0, |g| g.area_table_id);
            let keys = WmoInteriorKeys {
                wmo_id: model.wmo_id,
                name_set: u32::from(inst.name_set),
                group_area_id,
            };
            if nearest.is_none_or(|(depth, _)| claim.depth < depth) {
                nearest = Some((
                    claim.depth,
                    WmoGroupAt {
                        keys,
                        group_num: claim.group as u32,
                        hash: model.hash,
                        exterior: claim.outdoor,
                    },
                ));
            }
        }
        AreaWalk {
            nearest: nearest.map(|(_, group)| group),
        }
    }

    /// The leaf area id from a placement walk: the Map.dbc row on a single-WMO map that names
    /// one (`0x77fa06`-`0x77fa3c`), else the nearest group's exact `WMOAreaTable` row
    /// (`0x77fb56`), else the terrain chunk (`0x77fb71`); a missing row or zero area falls to the
    /// terrain. A single-WMO map row out of range (`0x77fa1c`, `0x77fa24` -> `0x77fa33`) or absent
    /// reads `[0x18]` from a null row there (12340 null read); benilla's catalog returns 0 and
    /// falls through (`0x77fa3a`).
    fn leaf_area(&self, pos: Vec3, walk: &AreaWalk) -> Option<u32> {
        if self.streamer.is_wmo_only_map() {
            if let (Some(map), Some(maps)) = (self.current_map.as_ref(), self.maps.as_ref()) {
                let id = maps.0.area_table_id(map.0);
                if id != 0 {
                    return Some(id);
                }
            }
        }
        if let Some(group) = walk.nearest {
            let keys = group.keys;
            let row = self.wmo_areas.as_ref().and_then(|a| {
                a.0.group_row(keys.wmo_id, keys.name_set, keys.group_area_id)
            });
            if let Some(row) = row.filter(|r| r.area_table_id != 0) {
                return Some(row.area_table_id);
            }
        }
        // `0x77fb71`: the terrain fallback (`0x7a0490`); a zero chunk area is no area.
        area_id_under(&self.streamer, &self.adt_tiles, pos)
    }

    /// One call is a tile lookup and chunk height read, one column test per placed WMO plus a
    /// group down-ray for each owning the column, and no allocation; the map dungeon leg adds one
    /// row lookup.
    pub fn area_at(&self, pos: Vec3) -> Option<u32> {
        let walk = self.walk(pos);
        self.leaf_area(pos, &walk)
    }

    /// The body link cast at the half-height point `mid` (`0x7c2a70` -> `0x7c28f0` -> `0x7c2700`):
    /// the claimed groups, any class. One call costs one terrain height read, a box test per
    /// def of the map plus a BSP walk of each group the ray meets, and a scan of the placements
    /// for the claimed ones; no allocation.
    fn link_cast_at(&self, mid: Vec3) -> LinkClaims {
        self.links.at(LinkPose::unit(mid))
    }

    /// A claimed group's identity.
    fn group_of(&self, claim: LinkClaim) -> Option<WmoGroupAt> {
        let (_, inst, _) = self.instances.get(claim.instance).ok()?;
        let model = self.wmos.get(&inst.handle)?;
        let group = model.group_nav.get(claim.group);
        Some(WmoGroupAt {
            keys: WmoInteriorKeys {
                wmo_id: model.wmo_id,
                name_set: u32::from(inst.name_set),
                group_area_id: group.map_or(0, |g| g.area_table_id),
            },
            group_num: claim.group as u32,
            hash: model.hash,
            exterior: claim.exterior,
        })
    }

    /// One call is one terrain height and chunk area read, a column bounds test plus a group
    /// down-ray per placed WMO for the position query (`0x77fa00` at `0x78f03f`), the link cast's
    /// column test plus a link face cast per placed WMO (`0x7c2a70` -> `0x7c28f0`, `0x78f0ec`,
    /// `0x78f1c6`), and two `WMOAreaTable` row clones for each of its groups (the only allocation):
    /// one zone-step sample at the feet `pos` and half-height point `mid`, no per-frame scan.
    pub fn sample_at(&self, pos: Vec3, mid: Vec3) -> AreaSample {
        let walk = self.walk(pos);
        let area = self.leaf_area(pos, &walk);
        let links = self.link_cast_at(mid);
        let group_of = |claim: Option<LinkClaim>| claim.and_then(|c| self.group_of(c));
        let (nearest, named) = (group_of(links.standing()), group_of(links.fixed));
        let rows_of = |group: Option<WmoGroupAt>| -> Option<WmoRows> {
            let keys = group?.keys;
            let areas = self.wmo_areas.as_ref()?;
            Some((
                keys,
                areas
                    .0
                    .group_row(keys.wmo_id, keys.name_set, keys.group_area_id)
                    .cloned(),
                areas.0.default_row(keys.wmo_id, keys.name_set).cloned(),
            ))
        };
        AreaSample {
            area,
            nearest,
            inside: nearest.is_some_and(|group| !group.exterior),
            wmo_rows: rows_of(nearest),
            named,
            named_rows: rows_of(named),
        }
    }

    /// `0x77fbf0`'s WMO leg at `mid`: the link cast's claimed group and its exact `WMOAreaTable`
    /// row flags (`0x77fc64`, `0x77fc75`), 0 absent. One call costs one terrain height read, a
    /// column bounds test per placed WMO plus a link face cast for each owning the column, and
    /// one row lookup; no allocation.
    pub fn link_place_at(&self, mid: Vec3) -> (Option<WmoGroupAt>, u32) {
        let claimed = self
            .link_cast_at(mid)
            .first()
            .and_then(|claim| self.group_of(claim));
        let group_flags = claimed
            .and_then(|g| {
                let keys = g.keys;
                let areas = self.wmo_areas.as_ref()?;
                Some(
                    areas
                        .0
                        .group_row(keys.wmo_id, keys.name_set, keys.group_area_id)?
                        .flags,
                )
            })
            .unwrap_or(0);
        (claimed, group_flags)
    }

    /// `0x77fbf0`'s terrain leg at `pos` (`0x7a0490`): the terrain chunk's area id, one tile and
    /// chunk read, no allocation.
    pub fn terrain_area_at(&self, pos: Vec3) -> Option<u32> {
        area_id_under(&self.streamer, &self.adt_tiles, pos)
    }

    /// `0x77fbf0`'s sample at `pos`/`mid`: the link cast's claimed group, its exact `WMOAreaTable`
    /// row flags, and the terrain chunk's area id (`0x7a0490`). One call costs one terrain area
    /// read, one link cast (a column bounds test per placed WMO plus a link face cast for each
    /// owning the column) and one row lookup; no allocation.
    pub fn place_at(&self, pos: Vec3, mid: Vec3) -> PlaceSample {
        let (claimed, group_flags) = self.link_place_at(mid);
        PlaceSample {
            claimed,
            group_flags,
            terrain_area: self.terrain_area_at(pos),
        }
    }

    /// `0x77f090` (`0x4d24a2`): the link cast's inside verdict at the half-height point `mid`.
    /// One call costs one link cast (`link_cast_at`); no allocation.
    pub fn inside_at(&self, mid: Vec3) -> bool {
        self.link_cast_at(mid)
            .standing()
            .is_some_and(|claim| !claim.exterior)
    }
}

/// Mark the streamer as a single-WMO map (the WDT header's flag, `0xcf08f4`) for a headless rig:
/// the `Map.dbc` area leg `0x77fa06` and the terrain stream's no-tile rule both read it.
pub fn seed_test_wmo_only_map(streamer: &mut TerrainStreamer, wmo_only: bool) {
    streamer.global_wmo = wmo_only;
}

/// Seed a resident terrain tile whose one chunk answers `area` at raw WoW `wow`: a headless rig's
/// stand-in for a streamed MCNK, for dependent-crate tests.
pub fn seed_test_area(
    streamer: &mut TerrainStreamer,
    adt_tiles: &mut Assets<AdtTile>,
    wow: [f32; 3],
    area: u32,
) {
    let (tx, ty) = chunk_tile_of(wow);
    let half = benilla_formats::CHUNK_SIZE * 0.5;
    let chunk = ChunkMesh {
        positions: vec![[wow[0] + half, wow[1] + half, wow[2]]],
        normals: Vec::new(),
        uvs: Vec::new(),
        vertex_colors: Vec::new(),
        indices: Vec::new(),
        holes: 0,
        base_texture: None,
        layer_textures: Vec::new(),
        layer_effect_ids: Vec::new(),
        layer_flags: Vec::new(),
        env_base: false,
        alpha_map: None,
        shadow: None,
        mcsh: None,
        shadow_shift: 0,
        pred_tex: [0; 64],
        no_effect_doodad: [false; 64],
        index_x: 0,
        index_y: 0,
        area_id: area,
        impassable: false,
        liquids: Vec::new(),
        liquid_grids: Vec::new(),
        mcvt: vec![0.0; 145],
        base_z: 0.0,
        flags: 0,
        doodad_refs: Vec::new(),
        wmo_refs: Vec::new(),
    };
    let handle = adt_tiles.add(AdtTile::from_chunks(vec![chunk]));
    streamer.tiles.insert(
        (tx as i32, ty as i32),
        TileState {
            handle,
            entity: None,
            material: None,
            next_cell: 0,
            furnished: true,
            placements: Vec::new(),
            liquid: Vec::new(),
            wall: None,
            clutter: Vec::new(),
            welds: Vec::new(),
            merged: Vec::new(),
        },
    );
}

/// Tracks the `AreaTable` id under the player's feet as the reference's area lookup
/// (`0x77fa00`) does: the nearest WMO group under the feet,
/// interior or exterior, wins when the faces-only down-ray finds it nearer than terrain, by its
/// `WMOAreaTable.AreaTableID`; otherwise it is the chunk's MCNK `areaId`. Holds the last value
/// while a tile decodes.
pub(super) fn update_current_area(
    mut area: ResMut<CurrentArea>,
    focus: Res<crate::terrain_stream::ViewFocus>,
    streamer: Res<TerrainStreamer>,
    adt_tiles: Res<Assets<AdtTile>>,
    standing: Res<crate::wmo_portal::CurrentAreaWmo>,
    wmo_areas: Option<Res<crate::wmo_portal::WmoAreas>>,
    current_map: Option<Res<crate::world_map::CurrentMap>>,
    maps: Option<Res<MapCatalogRes>>,
) {
    let Some(wow) = focus.body_pos() else {
        // No avatar: the area dies with the character session, or the next login reads this
        // character's zone. `body_pos()` is `None` at both glue screens; a recoverable disconnect
        // keeps the body, and the area with it.
        if area.0.is_some() {
            *area = CurrentArea(None);
        }
        return;
    };
    if !focus.body_settled() {
        // A body whose world is still arriving holds the last answer: the reference is behind a
        // loading screen for this window.
        return;
    }
    // `0x77fa06`-`0x77fa35`: a single-WMO map reads its Map.dbc row's area id first; a zero id
    // falls through to the position query (`0x77fa3a`).
    let map_area = streamer
        .is_wmo_only_map()
        .then(|| {
            let map = current_map.as_ref()?;
            let id = maps.as_ref()?.0.area_table_id(map.0);
            (id != 0).then_some(id)
        })
        .flatten();
    // The WMO group first: the player's down-ray group's own WMOAreaTable row by exact key, as
    // `0x77fa00` asks it; a missing row or a zero area falls to the terrain, never to the
    // whole-WMO row (Stormwind's exterior groups 25473-25477 have area 0 under a Stormwind City
    // default).
    let interior_area = standing.0.zip(wmo_areas.as_ref()).and_then(|(k, cat)| {
        cat.0
            .group_row(k.wmo_id, k.name_set, k.group_area_id)
            .map(|a| a.area_table_id)
            .filter(|&id| id != 0)
    });
    let found = map_area.or(interior_area).or_else(|| {
        let (tx, ty) = chunk_tile_of(wow);
        streamer
            .tiles
            .get(&(tx as i32, ty as i32))
            .and_then(|ts| adt_tiles.get(&ts.handle))
            .and_then(|adt| benilla_formats::area_id_at(&adt.chunks, wow))
    });
    // 0 = unassigned in the data; treat like a miss so schedulers keep the last real zone.
    let found = found.filter(|&id| id != 0);
    if found.is_some() && *area != CurrentArea(found) {
        *area = CurrentArea(found);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wmo_portal::SyncedLinks;
    use crate::wmo_portal::{WmoMovedPlacement, WmoPortalInstance};
    use bevy::ecs::system::RunSystemOnce;

    /// Every resource [`update_current_area`] reads, and no terrain.
    fn bare_world() -> World {
        let mut w = World::new();
        w.init_resource::<CurrentArea>();
        w.init_resource::<crate::terrain_stream::ViewFocus>();
        w.init_resource::<TerrainStreamer>();
        w.init_resource::<Assets<AdtTile>>();
        w.init_resource::<crate::wmo_portal::CurrentAreaWmo>();
        w
    }

    /// An outdoor body under the ground is in no terrain liquid (`0x7a0953`); the bare point's
    /// query asks no ground (`0x77f360`).
    #[test]
    fn a_body_under_the_ground_has_no_terrain_liquid() {
        use crate::world_point::{
            init_world_point_resources, lay_liquid_for_tests, Subject, WorldPoint,
        };
        for (ground, z, wet) in [(8.0, 2.0, false), (1.0, 2.0, true), (8.0, 7.995, true)] {
            let mut w = World::new();
            init_world_point_resources(&mut w);
            lay_liquid_for_tests(&mut w, benilla_formats::LiquidKind::Still, 10.0);
            w.resource_scope(|w, mut tiles: Mut<Assets<AdtTile>>| {
                let mut streamer = w.resource_mut::<TerrainStreamer>();
                seed_test_area(&mut streamer, &mut tiles, [0.0, 0.0, ground], 12);
                let tile = streamer.tiles.values().next().expect("seeded");
                let adt = tiles.get_mut(&tile.handle).expect("added");
                let nw = adt.chunks[0].positions[0];
                let reach = benilla_formats::CHUNK_SIZE * 2.0;
                adt.chunks[0].positions.extend([
                    [nw[0] - reach, nw[1], ground],
                    [nw[0], nw[1] - reach, ground],
                ]);
                adt.chunks[0].indices = vec![0, 1, 2];
            });
            w.run_system_once(move |point: WorldPoint| {
                let at = [0.0, 0.0, z];
                let body = point.liquid_at(Subject::Player, at);
                assert_eq!(body.is_some(), wet, "ground {ground}, feet {z}");
                assert!(point.liquid_at_point(at).is_some());
            })
            .unwrap();
        }
    }

    #[test]
    fn no_avatar_means_no_area() {
        let mut w = bare_world();
        // A character session that published its zone…
        w.insert_resource(CurrentArea(Some(1519))); // Stormwind City
        w.insert_resource(crate::terrain_stream::ViewFocus::body(
            [-8900.0, -130.0, 80.0],
            true,
        ));
        w.synced().run_system_once(update_current_area).unwrap();
        assert_eq!(
            w.resource::<CurrentArea>().0,
            Some(1519),
            "with a body and no resident tile the last real answer is HELD — that is the \
             tile-edge/flicker guard, and it stays"
        );

        // …then logged out: no body at either glue screen.
        w.insert_resource(crate::terrain_stream::ViewFocus::camera());
        w.synced().run_system_once(update_current_area).unwrap();
        assert_eq!(
            w.resource::<CurrentArea>().0,
            None,
            "the authority follows the character, and there is none — a held value here is the \
             NEXT character's login reading THIS character's zone"
        );

        // And the entry-window focus is the same: a picked row is not a body.
        w.insert_resource(CurrentArea(Some(1519)));
        w.insert_resource(crate::terrain_stream::ViewFocus::entry(
            0,
            [-8900.0, -130.0, 80.0],
        ));
        w.synced().run_system_once(update_current_area).unwrap();
        assert_eq!(w.resource::<CurrentArea>().0, None);
    }

    /// A recoverable disconnect keeps the avatar as the local puppet, and with it the area.
    #[test]
    fn a_body_that_survives_a_drop_keeps_its_area() {
        let mut w = bare_world();
        w.insert_resource(CurrentArea(Some(12)));
        w.insert_resource(crate::terrain_stream::ViewFocus::body(
            [0.0, 0.0, 0.0],
            false,
        ));
        w.synced().run_system_once(update_current_area).unwrap();
        assert_eq!(w.resource::<CurrentArea>().0, Some(12));
    }

    fn area_world() -> World {
        let mut w = World::new();
        w.init_resource::<TerrainStreamer>();
        w.init_resource::<Assets<AdtTile>>();
        w.init_resource::<Assets<WmoModel>>();
        w
    }

    fn seed_area(w: &mut World, wow: [f32; 3], area: u32) {
        let mut streamer = w.remove_resource::<TerrainStreamer>().expect("streamer");
        let mut tiles = w.remove_resource::<Assets<AdtTile>>().expect("tiles");
        seed_test_area(&mut streamer, &mut tiles, wow, area);
        w.insert_resource(streamer);
        w.insert_resource(tiles);
    }

    fn area_at(w: &mut World, wow: [f32; 3]) -> Option<u32> {
        let pos = benilla_assets::coords::wow_to_bevy(wow);
        w.synced()
            .run_system_once(move |q: AreaAtPosition| q.area_at(pos))
            .unwrap()
    }

    /// One interior floor group at `z` over `centre`, for the WMO leg of the area query and the
    /// entity link cast.
    fn wmo_floor(wmo_id: u32, wmo_group_id: u32, centre: [f32; 2], z: f32) -> WmoModel {
        wmo_floor_with_flags(wmo_id, wmo_group_id, centre, z, 0)
    }

    /// [`wmo_floor`] with the group's `MOGP` flags (`0x8` exterior).
    fn wmo_floor_with_flags(
        wmo_id: u32,
        wmo_group_id: u32,
        centre: [f32; 2],
        z: f32,
        flags: u32,
    ) -> WmoModel {
        let [cx, cy] = centre;
        let floor = vec![
            [
                [cx - 10.0, cy - 10.0, z],
                [cx + 10.0, cy - 10.0, z],
                [cx + 10.0, cy + 10.0, z],
            ],
            [
                [cx - 10.0, cy - 10.0, z],
                [cx + 10.0, cy + 10.0, z],
                [cx - 10.0, cy + 10.0, z],
            ],
        ];
        let mut model = WmoModel {
            wmo_id,
            group_collision_tris: vec![floor.clone()],
            link_faces: benilla_assets::WmoLinkFaces::new(vec![floor], vec![Vec::new()]),
            group_nav: vec![benilla_assets::WmoGroupNav {
                flags,
                bbox_min: [cx - 10.0, cy - 10.0, z],
                bbox_max: [cx + 10.0, cy + 10.0, z + 10.0],
                ref_start: 0,
                ref_count: 0,
                area_table_id: wmo_group_id,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }],
            ..Default::default()
        };
        let (bounds, all) = benilla_assets::collision_tri_bounds(&model.group_collision_tris);
        model.group_collision_bounds = bounds;
        model.collision_bounds = all;
        model
    }

    /// `0x77fa00`: the terrain chunk's MCNK area answers under the feet, and the nearest WMO
    /// group's exact `WMOAreaTable` row replaces it; a missing row, a zero area or no building
    /// falls back to the terrain.
    #[test]
    fn the_area_query_reads_terrain_and_the_nearest_wmo_group() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let cat = benilla_formats::load_wmo_area_catalog(&mut chain).expect("WMOAreaTable");
        assert_eq!(
            cat.group_row(59, 1, 1934).map(|r| r.area_table_id),
            Some(24),
            "the abbey hall's row names Northshire Abbey"
        );
        assert_eq!(
            cat.group_row(61, 0, 25473).map(|r| r.area_table_id),
            Some(0),
            "Stormwind's street row names no area"
        );

        let wow = [100.0, 50.0, 10.0];
        let mut w = area_world();
        seed_area(&mut w, wow, 12);
        flatten_seeded_ground(&mut w);
        assert_eq!(area_at(&mut w, wow), Some(12), "the terrain chunk's area");
        assert_eq!(
            area_at(&mut w, [3000.0, 3000.0, 10.0]),
            None,
            "off the resident tile"
        );

        let spawn = |w: &mut World, model: WmoModel, name_set: u16| {
            let handle = w.resource_mut::<Assets<WmoModel>>().add(model);
            w.spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set,
                visible: vec![true],
                interior_fog: vec![false],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            });
        };
        // The building's floor at z 10 sits 0.1 below the lifted probe.
        spawn(&mut w, wmo_floor(59, 1934, [100.0, 50.0], 10.0), 1);
        assert_eq!(
            area_at(&mut w, wow),
            Some(12),
            "without the WMOAreaTable catalog the row is missing and the terrain answers"
        );
        w.insert_resource(WmoAreas(cat));
        assert_eq!(
            area_at(&mut w, wow),
            Some(24),
            "the nearest interior group's row names its area"
        );
        assert_eq!(
            area_at(&mut w, [115.0, 50.0, 10.0]),
            Some(12),
            "off the building column the terrain answers"
        );
        // A nearer exterior group whose row names area 0 falls to the terrain, never the farther
        // group's row.
        spawn(&mut w, wmo_floor(61, 25473, [100.0, 50.0], 10.05), 0);
        assert_eq!(
            area_at(&mut w, wow),
            Some(12),
            "the nearest group's zero area falls to the terrain"
        );
        // A floor buried under the flat ground at z 0 loses the terrain race (`0x77fb05`-
        // `0x77fb10`): the strictly nearer terrain answers, never the buried group's area.
        spawn(&mut w, wmo_floor(59, 1934, [100.0, 50.0], -5.0), 1);
        assert_eq!(
            area_at(&mut w, [100.0, 50.0, 0.0]),
            Some(12),
            "the terrain drops the buried floor"
        );
    }

    /// `0x77fa06`-`0x77fa41`: on a single-WMO map the `Map.dbc` area table id answers first; a
    /// terrain map and a single-WMO map whose Map area is zero fall through to the position query.
    #[test]
    fn a_single_wmo_maps_area_comes_from_the_map_table() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let maps = benilla_formats::load_map_catalog(&mut chain).expect("Map.dbc");
        let wow = [100.0, 50.0, 10.0];
        let mut w = area_world();
        seed_area(&mut w, wow, 12);
        {
            let mut streamer = w.remove_resource::<TerrainStreamer>().expect("streamer");
            streamer.global_wmo = true;
            w.insert_resource(streamer);
        }
        w.insert_resource(MapCatalogRes(maps));
        w.insert_resource(crate::world_map::CurrentMap(13));
        assert_eq!(
            area_at(&mut w, wow),
            Some(3817),
            "Dire Maul's Map.dbc area table id"
        );
        // `0x77fa06`: a terrain map reads the position query's terrain even when its Map.dbc row
        // names an area (Warsong Gulch, 489).
        w.resource_mut::<TerrainStreamer>().global_wmo = false;
        w.insert_resource(crate::world_map::CurrentMap(489));
        assert_eq!(
            area_at(&mut w, wow),
            Some(12),
            "a terrain map reads its chunk"
        );
        // `0x77fa38`: a single-WMO map whose Map.dbc row names no area falls through.
        w.resource_mut::<TerrainStreamer>().global_wmo = true;
        w.insert_resource(crate::world_map::CurrentMap(571));
        assert_eq!(
            area_at(&mut w, wow),
            Some(12),
            "a zero Map area falls through to the position query"
        );
        // `0x77fa1c`/`0x77fa24`/`0x77fa33`: a map id absent from Map.dbc means no Map area and
        // falls through (12340 reads `[0x18]` through the null row).
        w.insert_resource(crate::world_map::CurrentMap(0x00ff_ffff));
        assert_eq!(
            area_at(&mut w, wow),
            Some(12),
            "an unknown map id falls through"
        );
    }

    /// Give every seeded chunk a flat ground at z 0: a full MCVT grid of 145 vertices over the
    /// chunk's footprint, so the terrain leg of the down-ray hits.
    fn flatten_seeded_ground(w: &mut World) {
        let cell = benilla_formats::CHUNK_SIZE / 8.0;
        let mut tiles = w.resource_mut::<Assets<AdtTile>>();
        let ids: Vec<_> = tiles.ids().collect();
        for id in ids {
            let tile = tiles.get_mut(id).expect("tile");
            for chunk in &mut tile.chunks {
                let nw = chunk.positions[0];
                chunk.positions = (0..145)
                    .map(|i| {
                        let (row, k) = (i / 17, i % 17);
                        let (r, c) = if k < 9 {
                            (row as f32, k as f32)
                        } else {
                            (row as f32 + 0.5, (k - 9) as f32 + 0.5)
                        };
                        [nw[0] - r * cell, nw[1] - c * cell, 0.0]
                    })
                    .collect();
            }
        }
    }

    /// Seed a full flat 256-chunk tile `(tile_x, tile_y)` at height `z` over the snapped vertex
    /// lattice, so the terrain leg answers on its chunk seams too.
    fn seed_flat_tile(w: &mut World, tile_x: u32, tile_y: u32, z: f32) {
        let map_center = 32.0_f64 * 1600.0 / 3.0;
        let unit = (1600.0_f64 / 3.0) / 128.0;
        let lattice = |idx: f64| (map_center - idx * unit) as f32;
        let mut chunks = Vec::with_capacity(256);
        for row in 0..16u32 {
            for col in 0..16u32 {
                let base_row = f64::from(tile_y) * 128.0 + f64::from(row) * 8.0;
                let base_col = f64::from(tile_x) * 128.0 + f64::from(col) * 8.0;
                let mut positions = Vec::with_capacity(145);
                for r in 0..9u32 {
                    for c in 0..9u32 {
                        positions.push([
                            lattice(base_row + f64::from(r)),
                            lattice(base_col + f64::from(c)),
                            z,
                        ]);
                    }
                    if r < 8 {
                        for c in 0..8u32 {
                            positions.push([
                                lattice(base_row + f64::from(r) + 0.5),
                                lattice(base_col + f64::from(c) + 0.5),
                                z,
                            ]);
                        }
                    }
                }
                chunks.push(ChunkMesh {
                    positions,
                    normals: Vec::new(),
                    uvs: Vec::new(),
                    vertex_colors: Vec::new(),
                    indices: Vec::new(),
                    holes: 0,
                    base_texture: None,
                    layer_textures: Vec::new(),
                    layer_effect_ids: Vec::new(),
                    layer_flags: Vec::new(),
                    env_base: false,
                    alpha_map: None,
                    shadow: None,
                    mcsh: None,
                    shadow_shift: 0,
                    pred_tex: [0; 64],
                    no_effect_doodad: [false; 64],
                    index_x: row,
                    index_y: col,
                    area_id: 12,
                    impassable: false,
                    liquids: Vec::new(),
                    liquid_grids: Vec::new(),
                    mcvt: vec![0.0; 145],
                    base_z: z,
                    flags: 0,
                    doodad_refs: Vec::new(),
                    wmo_refs: Vec::new(),
                });
            }
        }
        let handle = w
            .resource_mut::<Assets<AdtTile>>()
            .add(AdtTile::from_chunks(chunks));
        w.resource_mut::<TerrainStreamer>().tiles.insert(
            (tile_x as i32, tile_y as i32),
            TileState {
                handle,
                entity: None,
                material: None,
                next_cell: 0,
                furnished: true,
                placements: Vec::new(),
                liquid: Vec::new(),
                wall: None,
                clutter: Vec::new(),
                welds: Vec::new(),
                merged: Vec::new(),
            },
        );
    }

    /// `0x7c28f0` / `0x7c2997`: a feet column on a chunk seam has terrain under the probe, so the
    /// link cast takes no upward retry and claims no overhead exterior WMO floor 400 yd up; a
    /// seam miss leaves the terrain absent and the retry claims the floor.
    #[test]
    fn a_seam_column_with_ground_claims_no_overhead_exterior_floor() {
        let wow = [5600.0, 450.0, 149.03];
        let mut w = area_world();
        seed_flat_tile(&mut w, 31, 21, wow[2]);
        place_wmo(
            &mut w,
            wmo_floor_with_flags(59, 1934, [wow[0], wow[1]], wow[2] + 400.0, 0x8),
            1,
        );
        let pos = benilla_assets::coords::wow_to_bevy(wow);
        let mid = pos + Vec3::Y * (benilla_world_collision_height() * 0.5);
        let sample = w
            .synced()
            .run_system_once(move |q: AreaAtPosition| q.sample_at(pos, mid))
            .unwrap();
        assert!(
            sample.nearest.is_none(),
            "terrain under the seam keeps the link cast from the 400 yd overhead floor"
        );
        assert_eq!(
            sample.area,
            Some(12),
            "the seam chunk's own area answers on the terrain fallback"
        );
    }

    /// The zone step's sample at the Crystalsong floor under Dalaran (5600, 450, 149.03), a chunk
    /// seam, with an exterior floor 417 yd overhead; `hole` punches the cell the seam names.
    fn dalaran_underside_sample(hole: bool) -> AreaSample {
        let wow = [5600.0, 450.0, 149.03];
        let mut w = area_world();
        seed_flat_tile(&mut w, 31, 21, wow[2]);
        if hole {
            let handle = w.resource::<TerrainStreamer>().tiles[&(31, 21)]
                .handle
                .clone();
            let mut tiles = w.resource_mut::<Assets<AdtTile>>();
            // `0x7c1660`: chunk (7, 2), cell (7, 3); `0x7ad3b0` hole bit 3 * 4 + 1.
            tiles.get_mut(&handle).expect("tile").chunks[7 * 16 + 2].holes |= 1 << 13;
        }
        place_wmo(
            &mut w,
            wmo_floor_with_flags(59, 1934, [wow[0], wow[1]], wow[2] + 417.0, 0x8),
            1,
        );
        let pos = benilla_assets::coords::wow_to_bevy(wow);
        let mid = pos + Vec3::Y * (benilla_world_collision_height() * 0.5);
        w.synced()
            .run_system_once(move |q: AreaAtPosition| q.sample_at(pos, mid))
            .unwrap()
    }

    /// `0x7c1660` / `0x7ad3b0`: the seam column reads its terrain, so the zone step names the
    /// terrain chunk's area and no overhead exterior group.
    #[test]
    fn the_dalaran_underside_seam_reads_terrain_not_the_floor_overhead() {
        let sample = dalaran_underside_sample(false);
        assert!(sample.nearest.is_none(), "{:?}", sample.nearest);
        assert_eq!(sample.area, Some(12));
    }

    /// `0x7ad3fc` -> `0x7c2997`: only a hole in the named cell leaves the column without terrain,
    /// and then the link cast's upward retry claims the exterior floor overhead, as 12340 does.
    #[test]
    fn a_hole_in_the_seam_cell_lets_the_upward_retry_claim_the_floor() {
        let sample = dalaran_underside_sample(true);
        let nearest = sample
            .nearest
            .expect("the upward retry claims the overhead floor");
        assert!(nearest.exterior);
    }

    /// `0x7c1660` + `0x7a0490`: at the north edge of tile 31_21 the 0.24 index keeps the x
    /// difference on the stack and names tile 31_20's chunk (15, 2), while the 0.03 index stores
    /// it to f32 (`0x7a04a8`) and names tile 31_21's chunk (0, 2); one f32 step north both name
    /// tile 31_20 and the world queries read its chunk, not a clamped edge.
    #[test]
    fn a_tile_edge_column_reads_the_neighbour_tile_the_index_names() {
        let mut w = area_world();
        seed_flat_tile(&mut w, 31, 20, 149.03);
        seed_flat_tile(&mut w, 31, 21, 149.03);
        let h20 = w.resource::<TerrainStreamer>().tiles[&(31, 20)]
            .handle
            .clone();
        let h21 = w.resource::<TerrainStreamer>().tiles[&(31, 21)]
            .handle
            .clone();
        let nw_x = w
            .resource::<Assets<AdtTile>>()
            .get(&h21)
            .expect("tile")
            .chunks[0]
            .positions[0][0];
        let wow = [nw_x, 450.0, 149.03];
        let north_wow = [nw_x.next_up(), 450.0, 149.03];
        assert_eq!(
            benilla_formats::world_to_tile(wow[0], wow[1]),
            (31, 21),
            "the geometric tile owns the point"
        );
        assert_eq!(benilla_formats::terrain_tile_of(wow), (31, 20));
        assert_eq!(benilla_formats::chunk_tile_of(wow), (31, 21));
        {
            let mut tiles = w.resource_mut::<Assets<AdtTile>>();
            let north = tiles.get_mut(&h20).expect("north tile");
            north.chunks[15 * 16 + 2].area_id = 777;
            let south = tiles.get_mut(&h21).expect("south tile");
            south.chunks[2].area_id = 999;
        }
        let pos = benilla_assets::coords::wow_to_bevy(wow);
        let north_pos = benilla_assets::coords::wow_to_bevy(north_wow);
        {
            let streamer = w.resource::<TerrainStreamer>();
            let tiles = w.resource::<Assets<AdtTile>>();
            assert_eq!(terrain_height_under(streamer, tiles, pos), Some(149.03));
            assert_eq!(area_id_under(streamer, tiles, pos), Some(999));
            assert_eq!(benilla_formats::chunk_tile_of(north_wow), (31, 20));
            assert_eq!(
                terrain_height_under(streamer, tiles, north_pos),
                Some(149.03)
            );
            assert_eq!(area_id_under(streamer, tiles, north_pos), Some(777));
        }
        {
            let mut tiles = w.resource_mut::<Assets<AdtTile>>();
            // `0x7ad3b0`: cell (7, 3) of the neighbour chunk, hole bit 3 * 4 + 1.
            tiles.get_mut(&h20).expect("north tile").chunks[15 * 16 + 2].holes |= 1 << 13;
        }
        let streamer = w.resource::<TerrainStreamer>();
        let tiles = w.resource::<Assets<AdtTile>>();
        assert_eq!(
            terrain_height_under(streamer, tiles, pos),
            None,
            "the neighbour chunk's hole is the reference answer"
        );
        assert_eq!(area_id_under(streamer, tiles, pos), Some(999));
        assert_eq!(area_id_under(streamer, tiles, north_pos), Some(777));
    }

    /// Place `model` at the identity transform with `name_set`.
    fn place_wmo(w: &mut World, model: WmoModel, name_set: u16) -> Entity {
        let handle = w.resource_mut::<Assets<WmoModel>>().add(model);
        w.spawn(WmoPortalInstance {
            handle,
            world_from_local: bevy::math::Affine3A::IDENTITY,
            name_set,
            visible: vec![true],
            interior_fog: vec![false],
            liquid_visited: vec![false],
            views: Vec::new(),
            flooded: vec![None],
        })
        .id()
    }

    /// A ship of one floor group with `flags` at z 10 over flat ground at z 0, over a building's floor
    /// at z 5 when `house` names its flags, and a body on the deck: the claimed group and the one
    /// that names it, by WMO id, and whether the body is indoors.
    fn deck_claims(flags: u32, house: Option<u32>) -> (Option<u32>, Option<u32>, bool) {
        let at = [200.0, -40.0];
        let mut w = area_world();
        seed_area(&mut w, [at[0], at[1], 0.0], 12);
        flatten_seeded_ground(&mut w);
        let ship = place_wmo(&mut w, wmo_floor_with_flags(3015, 1, at, 10.0, flags), 0);
        w.entity_mut(ship).insert(WmoMovedPlacement);
        if let Some(flags) = house {
            let mut floor = wmo_floor_with_flags(59, 1934, at, 5.0, flags);
            // Its rooms reach up past the deck.
            floor.group_nav[0].bbox_max[2] = 30.0;
            place_wmo(&mut w, floor, 0);
        }
        let pos = benilla_assets::coords::wow_to_bevy([at[0], at[1], 10.0]);
        let mid = pos + Vec3::Y * (benilla_world_collision_height() * 0.5);
        let sample = w
            .synced()
            .run_system_once(move |q: AreaAtPosition| q.sample_at(pos, mid))
            .unwrap();
        assert_eq!(sample.area, Some(12), "the area query casts past a ship");
        (
            sample.nearest.map(|g| g.keys.wmo_id),
            sample.named.map(|g| g.keys.wmo_id),
            sample.inside,
        )
    }

    /// A moved placement (`0x400`) and a fixed one each keep a link (`0x7c26aa`-`0x7c26c6`), the moved
    /// one's first. The walks step over its exterior group (`0x7a1923`, `0x7a14d4`), so on a ship's
    /// open deck the zone is the sea's, or the room's it stands in; its cabin is the claim, and the
    /// names pass that over too (`0x7a1430`).
    #[test]
    fn a_ships_open_deck_claims_nothing_and_its_cabin_names_nothing() {
        const EXTERIOR: u32 = 0x8;
        assert_eq!(deck_claims(EXTERIOR, None), (None, None, false));
        assert_eq!(deck_claims(0, None), (Some(3015), None, true));
        // The floor under the deck is above the ground, so its own link stands.
        assert_eq!(
            deck_claims(EXTERIOR, Some(0)),
            (Some(59), Some(59), true),
            "a deck inside a building"
        );
        assert_eq!(deck_claims(0, Some(EXTERIOR)), (Some(3015), Some(59), true));
    }

    /// A moved placement's exterior group takes a link only while its box holds the body
    /// (`0x7c2684`-`0x7c26a8`), a fixed one's always; and a GameObject keeps its first link alone
    /// (`0x7c29ec`-`0x7c29fb`).
    #[test]
    fn a_moved_exterior_group_links_only_what_its_box_holds() {
        let at = [200.0, -40.0];
        let mut w = area_world();
        let ship = place_wmo(&mut w, wmo_floor_with_flags(3015, 1, at, 10.0, 0x8), 0);
        w.entity_mut(ship).insert(WmoMovedPlacement);
        let house = place_wmo(&mut w, wmo_floor_with_flags(59, 1934, at, 5.0, 0x8), 0);
        let mut claims = |z: f32, both: bool| {
            let mid = benilla_assets::coords::wow_to_bevy([at[0], at[1], z]);
            let pose = LinkPose {
                both,
                ..LinkPose::unit(mid)
            };
            let links = w
                .synced()
                .run_system_once(move |q: AreaAtPosition| q.links.at(pose))
                .unwrap();
            (
                links.moved.map(|c| c.instance),
                links.fixed.map(|c| c.instance),
            )
        };
        assert_eq!(claims(11.0, true), (Some(ship), Some(house)));
        assert_eq!(claims(11.0, false), (Some(ship), None), "a GameObject");
        // The ship's box ends at z 20, the building's at 15.
        assert_eq!(claims(40.0, true), (None, Some(house)));
        assert_eq!(claims(40.0, false), (None, Some(house)));
    }

    /// A body's link cast twice in a frame with the same inputs runs once; 12340 casts it once
    /// when the body moves (`0x7c2f80`) and every reader takes the list it made. A def that
    /// leaves, the ground under the body and the kind of body are inputs: each casts anew, and
    /// the answer is the one a fresh cast gives.
    #[test]
    fn a_repeated_link_cast_answers_from_the_frames_memo_until_an_input_changes() {
        use crate::wmo_portal::{clear_link_cast_memo, link_casts_run, LinkCastMemo};
        let at = [200.0, -40.0];
        let mut w = area_world();
        seed_area(&mut w, [at[0], at[1], 0.0], 12);
        flatten_seeded_ground(&mut w);
        w.init_resource::<LinkCastMemo>();
        let ship = place_wmo(&mut w, wmo_floor_with_flags(3015, 1, at, 10.0, 0x8), 0);
        w.entity_mut(ship).insert(WmoMovedPlacement);
        let house = place_wmo(&mut w, wmo_floor_with_flags(59, 1934, at, 5.0, 0x8), 0);
        w.synced();
        let claims = |w: &mut World, z: f32, both: bool| {
            let mid = benilla_assets::coords::wow_to_bevy([at[0], at[1], z]);
            let pose = LinkPose {
                both,
                ..LinkPose::unit(mid)
            };
            let links = w
                .run_system_once(move |q: AreaAtPosition| q.links.at(pose))
                .unwrap();
            (
                links.moved.map(|c| c.instance),
                links.fixed.map(|c| c.instance),
            )
        };
        let held = |w: &World| w.resource::<LinkCastMemo>().len();
        let ran = link_casts_run();
        assert_eq!(claims(&mut w, 11.0, true), (Some(ship), Some(house)));
        assert_eq!(claims(&mut w, 11.0, true), (Some(ship), Some(house)));
        assert_eq!(link_casts_run() - ran, 1, "the second cast is the first's");
        assert_eq!(held(&w), 1);
        // Over the ship's box, in the same frame: other legs, another answer.
        assert_eq!(claims(&mut w, 40.0, true), (None, Some(house)));
        assert_eq!(claims(&mut w, 40.0, true), (None, Some(house)));
        assert_eq!(claims(&mut w, 11.0, true), (Some(ship), Some(house)));
        assert_eq!(link_casts_run() - ran, 2, "a pose of its own casts once");
        assert_eq!(held(&w), 2);

        // A GameObject's pose has the same legs; it keeps its first link alone (`0x7c29ec`).
        assert_eq!(claims(&mut w, 11.0, false), (Some(ship), None));
        assert_eq!(
            link_casts_run() - ran,
            3,
            "a body of another kind casts anew"
        );

        // The ground rises over the building's floor: nearer, it clears the fixed link
        // (`0x7c2a03`). The defs are as they were.
        let tiles: Vec<_> = w.resource::<Assets<AdtTile>>().ids().collect();
        for id in tiles {
            let mut assets = w.resource_mut::<Assets<AdtTile>>();
            for chunk in &mut assets.get_mut(id).expect("tile").chunks {
                for p in &mut chunk.positions {
                    p[2] = 7.0;
                }
            }
        }
        assert_eq!(claims(&mut w, 11.0, true), (Some(ship), None));
        assert_eq!(link_casts_run() - ran, 4, "new ground casts anew");

        // The ground falls back, and the building moves away: its def is made anew where it
        // stands now, so the defs take a new revision. Its placement is still there to claim.
        let tiles: Vec<_> = w.resource::<Assets<AdtTile>>().ids().collect();
        for id in tiles {
            let mut assets = w.resource_mut::<Assets<AdtTile>>();
            for chunk in &mut assets.get_mut(id).expect("tile").chunks {
                for p in &mut chunk.positions {
                    p[2] = 0.0;
                }
            }
        }
        assert_eq!(claims(&mut w, 11.0, true), (Some(ship), Some(house)));
        assert_eq!(
            link_casts_run() - ran,
            4,
            "the first ground's cast is held still"
        );
        w.get_mut::<WmoPortalInstance>(house)
            .expect("house")
            .world_from_local = bevy::math::Affine3A::from_translation(Vec3::X * 500.0);
        w.synced();
        for (z, both) in [(11.0, true), (11.0, false)] {
            assert_eq!(
                claims(&mut w, z, both),
                (Some(ship), None),
                "a moved def casts anew"
            );
        }
        w.entity_mut(ship).despawn();
        w.synced();
        assert_eq!(
            claims(&mut w, 11.0, true),
            (None, None),
            "a def gone casts anew"
        );
        assert_eq!(link_casts_run() - ran, 7);

        // The next frame starts with none held.
        w.run_system_once(clear_link_cast_memo).unwrap();
        assert_eq!(held(&w), 0);
        assert_eq!(claims(&mut w, 11.0, true), (None, None));
        assert_eq!(link_casts_run() - ran, 8);
    }

    /// `0x77fb05`-`0x77fb10`: a building floor under the ground loses to the strictly nearer
    /// terrain, and one level with it wins the tie (object distance <= terrain distance).
    #[test]
    fn the_terrain_race_drops_a_farther_floor_and_keeps_a_level_one() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let wow = [200.0, -40.0, 0.0];
        let rig = |chain: &mut benilla_formats::Chain, floor_z: f32| {
            let mut w = area_world();
            seed_area(&mut w, wow, 12);
            flatten_seeded_ground(&mut w);
            let cat = benilla_formats::load_wmo_area_catalog(chain).expect("WMOAreaTable");
            w.insert_resource(WmoAreas(cat));
            // The abbey hall's group, whose row names area 24.
            place_wmo(&mut w, wmo_floor(59, 1934, [wow[0], wow[1]], floor_z), 1);
            w
        };
        let mut w = rig(&mut chain, 5.0);
        assert_eq!(
            area_at(&mut w, [wow[0], wow[1], 5.0]),
            Some(24),
            "a floor over the ground"
        );
        let mut w = rig(&mut chain, -5.0);
        assert_eq!(
            area_at(&mut w, [wow[0], wow[1], 0.0]),
            Some(12),
            "the ground is nearer than the buried floor"
        );
        let mut w = rig(&mut chain, 0.0);
        assert_eq!(
            area_at(&mut w, [wow[0], wow[1], 0.0]),
            Some(24),
            "a floor level with the ground wins the tie"
        );
    }

    /// `0x77fa06`/`0x77fa38`: the `Map.dbc` area answers only on a single-WMO map, and only when
    /// non-zero; elsewhere the down-ray and the terrain answer.
    #[test]
    fn the_map_tables_area_answers_only_a_single_wmo_map_that_names_one() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let maps = benilla_formats::load_map_catalog(&mut chain).expect("Map.dbc");
        assert_ne!(maps.area_table_id(489), 0, "Warsong Gulch names a Map area");
        assert_eq!(maps.area_table_id(571), 0, "Northrend names none");
        let wow = [100.0, 50.0, 10.0];
        let mut w = area_world();
        seed_area(&mut w, wow, 12);
        w.insert_resource(MapCatalogRes(maps));
        // A terrain map that names a Map area: the terrain answers.
        w.insert_resource(crate::world_map::CurrentMap(489));
        assert_eq!(
            area_at(&mut w, wow),
            Some(12),
            "a terrain map reads its chunk"
        );
        // A single-WMO map whose row names no area: the down-ray and terrain answer.
        w.resource_mut::<TerrainStreamer>().global_wmo = true;
        w.insert_resource(crate::world_map::CurrentMap(571));
        assert_eq!(
            area_at(&mut w, wow),
            Some(12),
            "a zero Map area falls through to the position query"
        );
    }

    /// `0x78f020`'s one-position sample: the claimed group's keys, raw index, path hash and MOGP
    /// id, the `0x77f090` inside verdict and its exact `WMOAreaTable` rows, all read at `pos`;
    /// the claim is the body's link cast (`0x7c2a70`), not the position ray.
    #[test]
    fn the_position_sample_carries_the_wmo_claim_and_the_inside_verdict() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let cat = benilla_formats::load_wmo_area_catalog(&mut chain).expect("WMOAreaTable");
        let wow = [100.0, 50.0, 10.0];
        let mut w = area_world();
        seed_area(&mut w, wow, 12);
        flatten_seeded_ground(&mut w);
        w.insert_resource(WmoAreas(cat));
        place_wmo(&mut w, wmo_floor(59, 1934, [100.0, 50.0], 10.0), 1);
        let pos = benilla_assets::coords::wow_to_bevy(wow);
        let mid = pos + Vec3::Y * (benilla_world_collision_height() * 0.5);
        let sample = w
            .synced()
            .run_system_once(move |q: AreaAtPosition| q.sample_at(pos, mid))
            .unwrap();
        assert_eq!(sample.area, Some(24), "the interior group's area");
        assert!(
            sample.inside,
            "the interior-class group is the inside claim"
        );
        let keys = crate::wmo_portal::WmoInteriorKeys {
            wmo_id: 59,
            name_set: 1,
            group_area_id: 1934,
        };
        let nearest = sample.nearest.expect("the nearest group");
        assert_eq!(nearest.keys, keys);
        assert_eq!(nearest.group_num, 0, "the group's raw index");
        assert!(!nearest.exterior);
        let (claim, group, default) = sample.wmo_rows.expect("the claimed group's rows");
        assert_eq!(claim, keys);
        assert_eq!(group.expect("the group row").name, "Main Hall");
        assert_eq!(default.expect("the whole-WMO row").name, "Northshire Abbey");
        // Off the building's column: outdoors, no group claim, the terrain chunk answers.
        let off = benilla_assets::coords::wow_to_bevy([115.0, 50.0, 10.0]);
        let sample = w
            .synced()
            .run_system_once(move |q: AreaAtPosition| q.sample_at(off, off))
            .unwrap();
        assert_eq!(sample.area, Some(12));
        assert!(!sample.inside);
        assert!(sample.nearest.is_none());
        assert!(sample.wmo_rows.is_none());
    }

    /// The unit link's half collision height the zone step and the water sounds pass to the link
    /// cast (`crate::player::DEFAULT_COLLISION_HEIGHT` in the app).
    fn benilla_world_collision_height() -> f32 {
        2.027_777_7
    }

    /// `0x77fa06`-`0x77fa35`: on a single-WMO map the per-frame area reads its `Map.dbc` row's
    /// area id first, and a terrain map or a zero Map area falls through to the position query.
    #[test]
    fn a_single_wmo_maps_current_area_comes_from_the_map_table() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let maps = benilla_formats::load_map_catalog(&mut chain).expect("Map.dbc");
        let wow = [100.0, 50.0, 10.0];
        let mut w = World::new();
        w.init_resource::<CurrentArea>();
        w.init_resource::<crate::terrain_stream::ViewFocus>();
        w.init_resource::<TerrainStreamer>();
        w.init_resource::<Assets<AdtTile>>();
        w.init_resource::<crate::wmo_portal::CurrentAreaWmo>();
        w.insert_resource(crate::terrain_stream::ViewFocus::body(wow, true));
        w.insert_resource(MapCatalogRes(maps));
        w.insert_resource(crate::world_map::CurrentMap(13));
        {
            let mut streamer = w.remove_resource::<TerrainStreamer>().expect("streamer");
            let mut tiles = w.remove_resource::<Assets<AdtTile>>().expect("tiles");
            seed_test_area(&mut streamer, &mut tiles, wow, 12);
            streamer.global_wmo = true;
            w.insert_resource(streamer);
            w.insert_resource(tiles);
        }
        w.synced().run_system_once(update_current_area).unwrap();
        assert_eq!(
            w.resource::<CurrentArea>().0,
            Some(3817),
            "Dire Maul's Map.dbc area table id"
        );
        // A terrain map reads the chunk.
        w.resource_mut::<TerrainStreamer>().global_wmo = false;
        w.insert_resource(crate::world_map::CurrentMap(489));
        w.synced().run_system_once(update_current_area).unwrap();
        assert_eq!(w.resource::<CurrentArea>().0, Some(12), "the chunk");
        // A single-WMO map whose Map.dbc row names no area falls through (`0x77fa3a`).
        w.resource_mut::<TerrainStreamer>().global_wmo = true;
        w.insert_resource(crate::world_map::CurrentMap(571));
        w.synced().run_system_once(update_current_area).unwrap();
        assert_eq!(w.resource::<CurrentArea>().0, Some(12), "a zero Map area");
    }

    /// `0x77fb71` -> `0x7a0526`, then `0x78f05a`: a chunk naming area 0 resolves no area, and a
    /// position off every resident tile resolves none (`0x7a0502`).
    #[test]
    fn a_zero_chunk_area_or_a_missing_tile_resolves_no_area() {
        let wow = [100.0, 50.0, 10.0];
        let mut w = area_world();
        seed_area(&mut w, wow, 0);
        assert_eq!(area_at(&mut w, wow), None, "area 0 is no area");
        assert_eq!(area_at(&mut w, [-3000.0, 3000.0, 10.0]), None, "no tile");
    }

    /// `0x77fb71` -> `0x7a0490`: an area entry whose ADT read is not loaded answers no area
    /// (`0x7a0502`, `0x7a0504` -> `0x7a050a`), and a loaded one answers its chunk's area id
    /// (`0x7a0526`) even with a WMO placement whose model is not loaded (the reference's map
    /// object walk skips unloaded groups).
    #[test]
    fn an_unloaded_area_entry_answers_no_area_and_a_loaded_one_the_terrain() {
        let wow = [100.0, 50.0, 10.0];
        let mut w = area_world();
        let (tx, ty) = benilla_formats::world_to_tile(wow[0], wow[1]);
        {
            let mut streamer = w.remove_resource::<TerrainStreamer>().expect("streamer");
            let handle = w.resource_mut::<Assets<AdtTile>>().reserve_handle();
            streamer.tiles.insert(
                (tx as i32, ty as i32),
                TileState {
                    handle,
                    entity: None,
                    material: None,
                    next_cell: 0,
                    furnished: false,
                    placements: Vec::new(),
                    liquid: Vec::new(),
                    wall: None,
                    clutter: Vec::new(),
                    welds: Vec::new(),
                    merged: Vec::new(),
                },
            );
            w.insert_resource(streamer);
        }
        assert_eq!(
            area_at(&mut w, wow),
            None,
            "an unloaded area entry answers nothing"
        );
        let mut w = area_world();
        seed_area(&mut w, wow, 12);
        let handle = w.resource_mut::<Assets<WmoModel>>().reserve_handle();
        w.spawn(WmoPortalInstance {
            handle,
            world_from_local: bevy::math::Affine3A::IDENTITY,
            name_set: 0,
            visible: vec![true],
            interior_fog: vec![false],
            liquid_visited: vec![false],
            views: Vec::new(),
            flooded: vec![None],
        });
        assert_eq!(
            area_at(&mut w, wow),
            Some(12),
            "a loaded area answers the terrain"
        );
    }

    /// A landing (group 0) under a floor-hole portal at `z` into a hall (group 1): the landing
    /// face belongs to a group whose box tops out 0.08 yd above the floor, so a body standing on
    /// the landing is outside its box and the portal leg links the hall on the body's side.
    fn portal_hole_building(wmo_id: u32, group_id: u32, centre: [f32; 2], z: f32) -> WmoModel {
        use benilla_assets::{WmoGroupNav, WmoLinkFaces, WmoPortalInfo, WmoPortalRef};
        let [cx, cy] = centre;
        let landing = vec![
            [
                [cx - 5.0, cy - 5.0, z],
                [cx + 5.0, cy - 5.0, z],
                [cx + 5.0, cy + 5.0, z],
            ],
            [
                [cx - 5.0, cy - 5.0, z],
                [cx + 5.0, cy + 5.0, z],
                [cx - 5.0, cy + 5.0, z],
            ],
        ];
        let nav = |min: [f32; 3], max: [f32; 3], ref_start: u16, group_area_id: u32| WmoGroupNav {
            flags: 0,
            bbox_min: min,
            bbox_max: max,
            ref_start,
            ref_count: 1,
            area_table_id: group_area_id,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        };
        let mut model = WmoModel {
            wmo_id,
            group_collision_tris: vec![landing.clone(), Vec::new()],
            link_faces: WmoLinkFaces::new(vec![landing, Vec::new()], vec![Vec::new(); 2]),
            group_nav: vec![
                nav(
                    [cx - 5.0, cy - 5.0, z - 10.0],
                    [cx + 5.0, cy + 5.0, z + 0.08],
                    0,
                    group_id,
                ),
                nav(
                    [cx - 20.0, cy - 20.0, z - 0.01],
                    [cx + 20.0, cy + 20.0, z + 20.0],
                    1,
                    group_id + 1,
                ),
            ],
            portal_vertices: vec![
                [cx - 5.0, cy - 5.0, z],
                [cx + 5.0, cy - 5.0, z],
                [cx + 5.0, cy + 5.0, z],
                [cx - 5.0, cy + 5.0, z],
            ],
            portal_infos: vec![WmoPortalInfo {
                start_vertex: 0,
                count: 4,
                plane: [0.0, 0.0, 1.0, -z],
            }],
            portal_refs: vec![
                WmoPortalRef {
                    portal: 0,
                    group: 1,
                    side: -1,
                },
                WmoPortalRef {
                    portal: 0,
                    group: 0,
                    side: 1,
                },
            ],
            ..Default::default()
        };
        let (bounds, all) = benilla_assets::collision_tri_bounds(&model.group_collision_tris);
        model.group_collision_bounds = bounds;
        model.collision_bounds = all;
        model
    }

    /// `0x78f0ec` -> `0x77f160` -> `0x7a18d0` walks the body's link list (`0x7c2a70` ->
    /// `0x7c28f0`), not the position ray `0x77fa00` uses: a body on a floor-hole portal links into
    /// the room it stands in, while the position cast claims the landing below.
    #[test]
    fn the_zone_sample_claim_reads_the_link_cast_not_the_position_ray() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let cat = benilla_formats::load_wmo_area_catalog(&mut chain).expect("WMOAreaTable");
        let wow = [100.0, 50.0, 10.0];
        let mut w = area_world();
        seed_area(&mut w, wow, 12);
        flatten_seeded_ground(&mut w);
        w.insert_resource(WmoAreas(cat));
        // WMO 59 name set 1: group 1934 is the Main Hall row (area 24), 1935 an unnamed room.
        place_wmo(
            &mut w,
            portal_hole_building(59, 1934, [100.0, 50.0], 10.0),
            1,
        );
        let pos = benilla_assets::coords::wow_to_bevy(wow);
        let mid = pos + Vec3::Y * (benilla_world_collision_height() * 0.5);
        assert_eq!(
            area_at(&mut w, wow),
            Some(24),
            "the position ray reads the landing group's row"
        );
        let sample = w
            .synced()
            .run_system_once(move |q: AreaAtPosition| q.sample_at(pos, mid))
            .unwrap();
        assert_eq!(sample.area, Some(24), "the leaf is the position query's");
        let claimed = sample.nearest.expect("the portal links the hall above");
        assert_eq!(claimed.group_num, 1, "the hall's raw group index");
        assert_eq!(claimed.keys.group_area_id, 1935, "the hall's MOGP uniqueID");
        assert!(sample.inside, "the hall is an interior group");
        // The water sounds' `0x77f090` and the player's place read the same link: inside.
        assert!(w
            .synced()
            .run_system_once(move |q: AreaAtPosition| q.inside_at(mid))
            .unwrap());
        let place = w
            .synced()
            .run_system_once(move |q: AreaAtPosition| q.place_at(pos, mid))
            .unwrap();
        assert_eq!(
            place.claimed.expect("the link's group").group_num,
            1,
            "0x77fbf0 walks the same link list"
        );
    }

    /// `0x7c26a1`: the link admits an interior group only when its MOGI box holds the body's own
    /// point; a body above the group's box gets no link claim, though the position ray still
    /// reads the group's floor.
    #[test]
    fn the_link_claim_requires_the_groups_box_to_hold_the_body() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let cat = benilla_formats::load_wmo_area_catalog(&mut chain).expect("WMOAreaTable");
        let wow = [100.0, 50.0, 25.0];
        let mut w = area_world();
        seed_area(&mut w, wow, 12);
        flatten_seeded_ground(&mut w);
        w.insert_resource(WmoAreas(cat));
        // Floor at z 10, box to z 20; the feet at 25 put the half-height point at 26.01.
        place_wmo(&mut w, wmo_floor(59, 1934, [100.0, 50.0], 10.0), 1);
        let pos = benilla_assets::coords::wow_to_bevy(wow);
        let mid = pos + Vec3::Y * (benilla_world_collision_height() * 0.5);
        assert_eq!(
            area_at(&mut w, wow),
            Some(24),
            "the position ray reads the floor below"
        );
        let sample = w
            .synced()
            .run_system_once(move |q: AreaAtPosition| q.sample_at(pos, mid))
            .unwrap();
        assert_eq!(sample.area, Some(24), "the leaf is the position query's");
        assert!(
            sample.nearest.is_none(),
            "the box misses the body's own point: no link claim"
        );
        assert!(!sample.inside);
        // Inside the box the same body links the group.
        let inside = benilla_assets::coords::wow_to_bevy([100.0, 50.0, 10.0]);
        let mid = inside + Vec3::Y * (benilla_world_collision_height() * 0.5);
        let sample = w
            .synced()
            .run_system_once(move |q: AreaAtPosition| q.sample_at(inside, mid))
            .unwrap();
        assert!(sample.nearest.is_some());
        assert!(sample.inside);
    }

    /// `0x7c2a70` hands `0x7c28f0` one buffer, position + 0.1 yd (`0x9e3004`), as both the
    /// downward cast's start and its box point (`0x7c26a1`): the sample's claim, `inside_at` and
    /// the place all admit an interior group whose box holds the probe, not the half-height point
    /// 0.1 yd below it.
    #[test]
    fn the_link_cast_box_test_reads_the_probe() {
        let wow = [100.0, 50.0, 25.0];
        let pos = benilla_assets::coords::wow_to_bevy(wow);
        let mid = pos + Vec3::Y * (benilla_world_collision_height() * 0.5);
        let mid_z = wow[2] + benilla_world_collision_height() * 0.5;
        let probe_z = mid_z + POSITION_PROBE_LIFT;
        let sample = |model: WmoModel| {
            let mut w = area_world();
            seed_area(&mut w, wow, 12);
            flatten_seeded_ground(&mut w);
            place_wmo(&mut w, model, 1);
            let s = w
                .synced()
                .run_system_once(move |q: AreaAtPosition| q.sample_at(pos, mid))
                .unwrap();
            let inside = w
                .synced()
                .run_system_once(move |q: AreaAtPosition| q.inside_at(mid))
                .unwrap();
            let place = w
                .synced()
                .run_system_once(move |q: AreaAtPosition| q.place_at(pos, mid))
                .unwrap();
            (
                s.nearest.is_some(),
                s.inside,
                inside,
                place.claimed.is_some(),
            )
        };
        assert!(probe_z > mid_z + 0.05);
        let mut over_top = wmo_floor(59, 1934, [100.0, 50.0], 10.0);
        over_top.group_nav[0].bbox_max[2] = mid_z + 0.05;
        assert_eq!(
            sample(over_top),
            (false, false, false, false),
            "the box tops out between the point and the probe: no claim"
        );
        let under_bottom = wmo_floor(59, 1934, [100.0, 50.0], mid_z + 0.07);
        assert_eq!(
            sample(under_bottom),
            (true, true, true, true),
            "the box starts between the point and the probe, holding the probe: claimed"
        );
    }

    /// No `wmoID` skip (`0x7a18d0` reads `[map+0x120]+0x20` whatever it is): a nearer unnamed
    /// group shadows a farther named group's row in the area query, and the link cast claims its
    /// interior group.
    #[test]
    fn an_unnamed_wmo_claims_its_group_and_shadows_a_farther_named_one() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let cat = benilla_formats::load_wmo_area_catalog(&mut chain).expect("WMOAreaTable");
        let wow = [100.0, 50.0, 10.0];
        let mut w = area_world();
        seed_area(&mut w, wow, 12);
        flatten_seeded_ground(&mut w);
        w.insert_resource(WmoAreas(cat));
        // The named group's floor sits 1 yd under the unnamed group's: the unnamed one is nearer.
        place_wmo(&mut w, wmo_floor(59, 1934, [100.0, 50.0], 9.0), 1);
        assert_eq!(area_at(&mut w, wow), Some(24), "the named group's row");
        place_wmo(&mut w, wmo_floor(0, 1934, [100.0, 50.0], 10.0), 1);
        assert_eq!(
            area_at(&mut w, wow),
            Some(12),
            "the nearer unnamed group has no row and falls to the terrain, never the farther row"
        );
        let pos = benilla_assets::coords::wow_to_bevy(wow);
        let mid = pos + Vec3::Y * (benilla_world_collision_height() * 0.5);
        let sample = w
            .synced()
            .run_system_once(move |q: AreaAtPosition| q.sample_at(pos, mid))
            .unwrap();
        let claimed = sample.nearest.expect("the unnamed group is claimed");
        assert_eq!(claimed.keys.wmo_id, 0, "the WMO id is read as is");
        assert!(sample.inside, "its interior group is the inside claim");
        assert!(
            sample
                .wmo_rows
                .is_some_and(|(k, group, default)| k.wmo_id == 0
                    && group.is_none()
                    && default.is_none()),
            "no rows exist for the unnamed WMO"
        );
    }

    /// `0x77fbf0`'s inputs: over terrain the chunk area id is the `0x7a0490` fallback; a claimed
    /// exterior group reports its class and its exact `WMOAreaTable` row flags.
    #[test]
    fn the_place_sample_reads_the_link_class_the_row_flags_and_the_terrain_area() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("chain");
        let cat = benilla_formats::load_wmo_area_catalog(&mut chain).expect("WMOAreaTable");
        let row_flags = cat.group_row(59, 1, 1934).expect("abbey row").flags;
        let wow = [100.0, 50.0, 10.0];
        let mut w = area_world();
        seed_area(&mut w, wow, 12);
        flatten_seeded_ground(&mut w);
        w.insert_resource(WmoAreas(cat));
        let pos = benilla_assets::coords::wow_to_bevy(wow);
        let mid = pos + Vec3::Y * (benilla_world_collision_height() * 0.5);
        let terrain = w
            .synced()
            .run_system_once(move |q: AreaAtPosition| q.place_at(pos, mid))
            .unwrap();
        assert!(terrain.claimed.is_none(), "no group over open terrain");
        assert_eq!(terrain.terrain_area, Some(12), "the chunk area id");
        // An exterior group at the feet claims with its `0x8` class and the exact row's flags.
        place_wmo(
            &mut w,
            wmo_floor_with_flags(59, 1934, [100.0, 50.0], 10.0, 0x8),
            1,
        );
        let sample = w
            .synced()
            .run_system_once(move |q: AreaAtPosition| q.place_at(pos, mid))
            .unwrap();
        let claimed = sample.claimed.expect("the exterior group is claimed");
        assert!(claimed.exterior, "MOGP 0x8");
        assert_eq!(sample.group_flags, row_flags);
        assert!(!w
            .synced()
            .run_system_once(move |q: AreaAtPosition| q.inside_at(mid))
            .unwrap());
    }
}
