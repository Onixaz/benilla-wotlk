//! The WMO-interior claims published each frame: the player's place from their own links
//! ([`CurrentAreaInterior`], [`PlayerWmoRoom`], [`CurrentWmoGroup`]), the area query's own cast
//! ([`CurrentAreaWmo`]) and every other body's room ([`UnitWmoRoom`]).

use bevy::math::Affine3A;
use bevy::prelude::*;

/// The `WMOAreaTable` catalog: each WMO group's `AreaTable` id and audio identity; absent when the
/// client data did not load. A room's zone name comes from here before the terrain chunk's.
#[derive(Resource)]
pub(crate) struct WmoAreas(pub(crate) benilla_formats::WmoAreaCatalog);

pub(super) fn load_wmo_areas(
    mut commands: Commands,
    assets: Option<Res<benilla_assets::WorldAssets>>,
) {
    let Some(assets) = assets else { return };
    let loaded = {
        use benilla_assets::LockRecover;
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_wmo_area_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!("wmo: {} WMO area rows", cat.len());
            commands.insert_resource(WmoAreas(cat));
        }
        Err(e) => warn!("wmo: WMOAreaTable failed to load: {e:#}"),
    }
}

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_assets::{AdtTile, WmoModel};

use benilla_movement::floor;
use benilla_movement::math::Vec3 as MVec3;

use super::seed::{down_ray_claim, up_ray_claim, DownRayClaim};
use super::{WmoPortalInstance, WmoRoom, WorldCamera, EXTERIOR, EXTERIOR_LIT, LINK_GROUP_SKIP};
use crate::scene_list::{GroupLinkOrder, MapModel, Placed, SceneBounds};
use crate::terrain_stream::{terrain_height_under, FacetMap, TerrainStreamer};
use crate::world_unit::ObjectLink;

/// The room the player stands in: the claim [`CurrentAreaInterior`] names, as a placement identity.
/// It scopes the liquid query: a building's MLIQ pool holds only a subject in that placement.
#[derive(Resource, Default, Clone, Copy, PartialEq, Eq)]
pub struct PlayerWmoRoom(pub Option<WmoRoom>);

/// The WMO room a remote unit stands in, its own liquid claim, re-rayed only when the unit moves
/// or a building streams in or out.
#[derive(Component, Clone, Default, PartialEq)]
#[component(storage = "SparseSet")]
pub struct UnitWmoRoom {
    room: Option<WmoRoom>,
    /// The other groups of [`Self::room`]'s placement a body with the static flag `0x2000` is linked
    /// into, those its box overlaps (`0x7c2d30`); empty for one without, which links into one room.
    also: Vec<u16>,
    /// The fixed placement's group under a body in a moved one's room, its second link
    /// (`0x7c2b4b`): a ship's cabin over a dock.
    under: Option<WmoRoom>,
    /// The exterior groups of moved placements the body is linked into, ahead of [`Self::room`]: a
    /// ship's open deck, or every one a GameObject's box overlaps (`0x7c2bf0`).
    decks: Vec<WmoRoom>,
    /// Where the claim was last sampled, and the WMO-residency generation then: the re-test gate.
    at: Vec3,
    generation: u32,
    /// The link inputs the claim was cast from: a GameObject's arrive with its model, after its
    /// first claim, and must re-cast it.
    link: Option<ObjectLink>,
    /// The claim's place in its room groups' entity link lists (`0x7c1ff0`): `0x7c201c` head-links GameObjects onto negative keys, tail-links the rest, and `0x7c2f80` relinks on a move past `0x780240`.
    order: GroupLinkOrder,
    /// The object update's last position and placement (`0x780240`), for the relink threshold.
    seen: Vec3,
    placed: Placed,
}

/// The entity link lists' two ends' keys (`0x7c1ff0`): head links take decreasing negative keys, tail links increasing positive keys.
#[derive(Resource, Default)]
pub(super) struct RoomLinkCursor {
    head: i64,
    tail: i64,
}

impl RoomLinkCursor {
    /// A fresh link key on the entity's side: `0x7c2015` tests static flag `0x2` for the head, else the tail (`0x7c201c` head-links).
    fn next(&mut self, head: bool) -> GroupLinkOrder {
        if head {
            self.head -= 1;
            GroupLinkOrder(self.head)
        } else {
            self.tail += 1;
            GroupLinkOrder(self.tail)
        }
    }
}

impl UnitWmoRoom {
    /// The room, for the liquid query's scope key.
    pub fn room(&self) -> Option<WmoRoom> {
        self.room
    }

    /// The other groups of the room's placement the body is linked into: the room
    /// walk's further rooms (`0x793270`).
    pub fn also_linked(&self) -> &[u16] {
        &self.also
    }

    /// The fixed placement's group under a moved one's room.
    pub fn under(&self) -> Option<WmoRoom> {
        self.under
    }

    /// The moved placements' exterior groups the body is linked into. On one its links' first is
    /// exterior, so the body is no room's to draw or light (map entity flag `0x1`, from `0x7c2a48`);
    /// an interior under the deck ([`Self::room`]) only names where it is.
    pub fn decks(&self) -> &[WmoRoom] {
        &self.decks
    }

    /// The claim's place in its room group's entity link list, for the room walk's object lane.
    pub fn link_order(&self) -> GroupLinkOrder {
        self.order
    }

    /// A synthetic claim for tests of a room consumer. Not `#[cfg(test)]`: the consumer under test
    /// is `benilla-app`'s, and a dependent crate does not compile this one's test cfg.
    pub fn claimed(room: WmoRoom) -> Self {
        Self {
            room: Some(room),
            ..Self::default()
        }
    }

    /// A synthetic claim also linked into `also` groups, for the first-visited group pick's tests.
    #[cfg(any(test, feature = "test-support"))]
    pub fn claimed_with(room: WmoRoom, also: &[u16]) -> Self {
        Self {
            room: Some(room),
            also: also.to_vec(),
            ..Self::default()
        }
    }

    /// A synthetic claim of a body in a moved placement's room over a fixed one's group.
    #[cfg(any(test, feature = "test-support"))]
    pub fn claimed_over(room: WmoRoom, under: WmoRoom) -> Self {
        Self {
            room: Some(room),
            under: Some(under),
            ..Self::default()
        }
    }

    /// A synthetic claim of a body on moved exterior groups, for tests of their own cull.
    #[cfg(any(test, feature = "test-support"))]
    pub fn on_decks(decks: Vec<WmoRoom>, room: Option<WmoRoom>) -> Self {
        Self {
            room,
            decks,
            ..Self::default()
        }
    }

    /// A synthetic claim carrying a link order, for tests of the room object lane.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_order(mut self, order: GroupLinkOrder) -> Self {
        self.order = order;
        self
    }
}

/// `WMOAreaTable` lookup keys: `(WMOID, NameSetID, WMOGroupID)`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WmoInteriorKeys {
    pub wmo_id: u32,
    pub name_set: u32,
    pub group_area_id: u32,
}

/// Float-safety lift (yd) for the position-cast legs: feet rest on the floor plane, and a coplanar
/// `z <= eye.z` test must not lose the floor to rounding.
pub const POSITION_PROBE_LIFT: f32 = 0.1;

/// The room the player is in, by name: the keys of the interior group their links stop at
/// (`0x7a1480`, `0x7a1640`), or `None` outdoors.
#[derive(Resource, Default, Clone, Copy, PartialEq, Eq)]
pub struct CurrentAreaInterior(pub Option<WmoInteriorKeys>);

/// The MOGP id of the group the player's links stop at, interior or exterior, 0 on the terrain
/// (`[0xadf330]`, written at `0x7a1640`): the world map's floor key.
#[derive(Resource, Default, Clone, Copy, PartialEq, Eq)]
pub struct CurrentWmoGroup(pub u32);

/// The keys of the nearest WMO group under the player, interior or exterior, `None` when terrain
/// is nearer: the group whose `WMOAreaTable.AreaTableID` the area lookup takes
/// (`0x77fa00`, which skips no group class but every moved placement). Dalaran's streets
/// are exterior groups whose rows name Dalaran (4395) and Dalaran City (4613).
#[derive(Resource, Default, Clone, Copy, PartialEq, Eq)]
pub struct CurrentAreaWmo(pub Option<WmoInteriorKeys>);

/// Track the player's place ([`CurrentAreaInterior`], [`PlayerWmoRoom`], [`CurrentWmoGroup`]) by
/// their own links, cast from the body's middle (`0x7c2a70`); the camera stands in before login.
pub(super) fn track_current_interior(
    wmos: Res<Assets<WmoModel>>,
    viewer: Res<crate::view::Viewer>,
    cam: Query<&GlobalTransform, With<WorldCamera>>,
    instances: LinkPlacements,
    cast: LinkCast,
    mut current: ResMut<CurrentAreaInterior>,
    mut room: ResMut<PlayerWmoRoom>,
    mut standing: ResMut<CurrentWmoGroup>,
) {
    let mid = if let Some(body) = viewer.at {
        body + Vec3::Y * (viewer.height * 0.5)
    } else if let Some(cam_t) = cam.iter().next() {
        cam_t.translation()
    } else {
        return;
    };
    let pose = LinkPose::unit(mid);
    let links = cast.at(pose);
    let keys = |claim: LinkClaim| {
        let (_, inst, _) = instances.get(claim.instance).ok()?;
        let model = wmos.get(&inst.handle)?;
        let group = model.group_nav.get(claim.group);
        Some(WmoInteriorKeys {
            wmo_id: model.wmo_id,
            name_set: u32::from(inst.name_set),
            group_area_id: group.map_or(0, |g| g.area_table_id),
        })
    };
    let stands = links.standing().and_then(keys);
    let inside = links.room();
    room.set_if_neq(PlayerWmoRoom(inside));
    // A fixed exterior group ends the walk outdoors (`0x7a14db`).
    current.set_if_neq(CurrentAreaInterior(stands.filter(|_| inside.is_some())));
    standing.set_if_neq(CurrentWmoGroup(stands.map_or(0, |k| k.group_area_id)));
}

/// Track [`CurrentAreaWmo`] by the area query's own faces-only down-ray (`0x77fa00`), past every
/// moved placement (`0x7a3167`); the camera stands in before login.
pub(super) fn track_area_wmo(
    wmos: Res<Assets<WmoModel>>,
    viewer: Res<crate::view::Viewer>,
    cam: Query<&GlobalTransform, With<WorldCamera>>,
    instances: Query<&WmoPortalInstance, Without<super::WmoMovedPlacement>>,
    streamer: Res<TerrainStreamer>,
    adt_tiles: Res<Assets<AdtTile>>,
    mut area_wmo: ResMut<CurrentAreaWmo>,
) {
    // Cast from the position, lifted only for float safety, as the client does.
    let eye_world = if let Some(body) = viewer.at {
        body + Vec3::Y * POSITION_PROBE_LIFT
    } else if let Some(cam_t) = cam.iter().next() {
        cam_t.translation()
    } else {
        return;
    };
    let terrain = terrain_height_under(&streamer, &adt_tiles, eye_world);
    let mut nearest: Option<(f32, WmoInteriorKeys)> = None;
    for inst in &instances {
        let Some(model) = wmos.get(&inst.handle) else {
            continue;
        };
        let local_from_world = inst.world_from_local.inverse();
        let eye_local = bevy_to_wow(local_from_world.transform_point3(eye_world));
        if !column_in_collision_bounds(model.collision_bounds, eye_local, false) {
            continue; // no face of this building can own the probe column
        }
        let terrain_local = terrain.map(|z| terrain_z_local(&local_from_world, eye_world, z));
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
        if nearest.is_none_or(|(depth, _)| claim.depth < depth) {
            let group = model.group_nav.get(claim.group);
            let keys = WmoInteriorKeys {
                wmo_id: model.wmo_id,
                name_set: u32::from(inst.name_set),
                group_area_id: group.map_or(0, |g| g.area_table_id),
            };
            nearest = Some((claim.depth, keys));
        }
    }
    area_wmo.set_if_neq(CurrentAreaWmo(nearest.map(|(_, keys)| keys)));
}

/// Squared distance (yd²) a unit must move before its room is re-rayed: a room changes at doorways,
/// so the claim may lag a transition by this much, well inside the wade band.
const UNIT_ROOM_RESAMPLE_DIST_SQ: f32 = 0.25 * 0.25;

/// Whether the object update (`0x780240`) calls `0x7a1bc0` (relinking at `0x7c2f80`): the position moved past `0.000001` squared, a box end or centre past `0.0001` squared, or the radius shrank past `0.0001`.
fn moved_past_threshold(seen: Vec3, before: Placed, pos: Vec3, after: Placed) -> bool {
    const POS_OUT: f32 = 0.000_001;
    const OUT: f32 = 0.000_1;
    (pos - seen).length_squared() > POS_OUT
        || (after.centre - before.centre).length_squared() > OUT
        || (after.world_box.0 - before.world_box.0).length_squared() > OUT
        || (after.world_box.1 - before.world_box.1).length_squared() > OUT
        || before.radius - after.radius > OUT
}

/// What the room link reads of a map entity: a wire body's own facts, or a [`MapModel`]'s link point
/// and box.
#[derive(Clone, Copy)]
struct LinkBody {
    /// The multi-room link's inputs (`0x7c2e70`), `None` for the single one (`0x7c2a70`).
    link: Option<ObjectLink>,
    /// The single link's point, in model space.
    point: Vec3,
    /// Head-linked into its rooms (`0x7c201c`).
    head_links: bool,
}

impl LinkBody {
    /// The wire body's facts where there is one, else the map model's; a model tail-links, since no
    /// creator of one passes the create flag `0x1` (`0x781ab2`).
    fn of(
        body: Option<&crate::world_unit::WorldUnit>,
        model: Option<&MapModel>,
        bounds: Option<&SceneBounds>,
    ) -> Option<Self> {
        if let Some(body) = body {
            return Some(Self {
                link: body.link,
                point: Vec3::Y * (body.height * 0.5),
                head_links: body.head_links,
            });
        }
        let model = model?;
        Some(Self {
            link: model.all_rooms.then(|| ObjectLink {
                anchor: model.link_point,
                bbox: bounds.map_or([Vec3::ZERO; 2], |b| b.bbox),
            }),
            point: model.link_point,
            head_links: false,
        })
    }
}

/// Maintain [`UnitWmoRoom`] on every net entity and [`MapModel`] with the faces-only down-ray of the
/// zone-text claim, cast from the unit's own position as the client casts its position legs. Which
/// leg the reference's per-unit liquid depth uses, and whether it scopes to the group rather than the
/// placement, is untraced.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(super) fn track_unit_interiors(
    mut commands: Commands,
    wmos: Res<Assets<WmoModel>>,
    instances: LinkPlacements,
    link_cast: LinkCast,
    residency: Res<crate::interior::WmoResidency>,
    mut cursor: ResMut<RoomLinkCursor>,
    mut units: Query<
        (
            Entity,
            Ref<GlobalTransform>,
            Option<Ref<SceneBounds>>,
            Option<&crate::world_unit::WorldUnit>,
            Option<&MapModel>,
            Option<&mut UnitWmoRoom>,
        ),
        Or<(With<crate::world_unit::WorldUnit>, With<MapModel>)>,
    >,
    footprints: Query<&WmoFootprint>,
) {
    let generation = residency.generation();
    for (entity, transform, bounds, body, model, claim) in &mut units {
        let Some(body) = LinkBody::of(body, model, bounds.as_deref()) else {
            continue; // unreachable: the filter takes one or the other
        };
        // World position, not the local one: a mounted unit's `Transform` is seat-relative.
        let pos = transform.translation();
        // A settled unit keeps its room; the generation leg re-claims one a building streamed in
        // under, or it would read the lake overhead forever.
        if let Some(claim) = claim.as_ref() {
            if claim.generation == generation
                && claim.link == body.link
                && !transform.is_changed()
                && bounds.as_ref().is_none_or(|b| !b.is_changed())
            {
                continue;
            }
        }
        let placed = Placed::of(bounds.as_deref(), &transform);
        let (moved, resample) = match claim.as_ref() {
            Some(c) => (
                moved_past_threshold(c.seen, c.placed, pos, placed),
                // The generation leg re-claims a unit a building streamed in under, or it would
                // read the lake overhead forever.
                c.generation != generation
                    || c.link != body.link
                    || pos.distance_squared(c.at) >= UNIT_ROOM_RESAMPLE_DIST_SQ,
            ),
            None => (true, true),
        };
        // Below the object update's threshold nothing relinks; keep its last placement so the
        // next frame's delta stays the per-update one `0x780240` compares.
        if !moved && !resample {
            if let Some(mut c) = claim {
                let held = c.bypass_change_detection();
                held.seen = pos;
                held.placed = placed;
            }
            continue;
        }
        let (room, also, under, decks) = if !resample {
            let c = claim.as_ref().expect("an existing claim");
            (c.room, c.also.clone(), c.under, c.decks.clone())
        } else {
            let cast = |pose| link_cast.at(pose);
            match body.link {
                // A body with the static flag `0x2000` (`0x7c2e70`): one cast from its link point,
                // not its feet, then every other interior group of the hit placement its box
                // overlaps, or with no interior hit every exterior group of any (`0x7c2f10`).
                Some(link) => {
                    let at = object_link_cast(&transform, &link);
                    match cast(LinkPose::object(at.probe, at.mid, at.at)).room() {
                        Some(room) => {
                            let also = room_overlaps(&wmos, &instances, &footprints, room, at.bbox);
                            (Some(room), also, None, Vec::new())
                        }
                        None => {
                            let decks = deck_overlaps(&wmos, &instances, &footprints, at.bbox);
                            (None, Vec::new(), None, decks)
                        }
                    }
                }
                None => {
                    // `0x7370d0`: a unit links from half its collision height through its model
                    // matrix, the cast 0.1 above that (`0x7c2a70`).
                    let mid = transform.transform_point(body.point);
                    let claims = cast(LinkPose::unit(mid));
                    let room = claims.room();
                    // Trace `room`: a unit's link when it changes, beside the feet's for comparison.
                    if benilla_assets::trace::enabled_for("room")
                        && claim.as_ref().is_none_or(|c| c.room != room)
                    {
                        let feet = cast(LinkPose::unit(pos)).room();
                        let w = benilla_assets::coords::bevy_to_wow(pos);
                        benilla_assets::trace::line(
                            "room",
                            &format!(
                            "{entity} at=[{:.2},{:.2},{:.2}] h={:.3} mid={room:?} feet={feet:?}{}",
                            w[0],
                            w[1],
                            w[2],
                            body.point.y * 2.0,
                            if feet == room { "" } else { " DIFFERS" }
                        ),
                        );
                    }
                    (
                        room,
                        Vec::new(),
                        claims.under(),
                        claims.deck().into_iter().collect(),
                    )
                }
            }
        };
        // 0x7a1bc0 relinks through 0x7c2f80 only after the move test at 0x7804e9; a first claim links at 0x7c1ff0.
        let order = match claim.as_ref() {
            Some(c) if !moved => c.order,
            _ => cursor.next(body.head_links),
        };
        let next = UnitWmoRoom {
            room,
            also,
            under,
            decks,
            at: if resample {
                pos
            } else {
                claim.as_ref().expect("an existing claim").at
            },
            generation,
            link: body.link,
            order,
            seen: pos,
            placed,
        };
        match claim {
            Some(mut claim) => {
                // A relink that keeps the same room leaves the claim's readers untouched: only
                // the link order and the object update's snapshot move.
                let same_claim = claim.room == next.room
                    && claim.also == next.also
                    && claim.under == next.under
                    && claim.decks == next.decks
                    && claim.at == next.at
                    && claim.generation == next.generation
                    && claim.link == next.link;
                if same_claim {
                    let held = claim.bypass_change_detection();
                    held.order = next.order;
                    held.seen = next.seen;
                    held.placed = next.placed;
                } else if *claim != next {
                    *claim = next;
                }
            }
            // `try_insert`: a unit despawned this frame by the net teardown must not panic here.
            None => {
                commands.entity(entity).try_insert(next);
            }
        }
    }
}

/// A GameObject's link cast (`0x7c2e70`) in world space ([`object_link_cast`]).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ObjectLinkCast {
    /// Where the cast starts.
    pub(crate) probe: Vec3,
    /// The point an interior group's box must hold.
    pub(crate) mid: Vec3,
    /// The anchor itself, where the upward retry starts (`0x7c28f0`).
    pub(crate) at: Vec3,
    /// The object's world box `(min, max)`: the header box's corners placed by the transform.
    pub(crate) bbox: (Vec3, Vec3),
}

/// A GameObject's link cast (`0x7c2e70`): the anchor is its collision-box centre placed by the
/// body's transform (`0x7438e0`); the cast starts 4 yd above it, no higher than its world box's
/// top + 0.1, and `mid`, the point an interior group's box must hold, is the anchor + 0.15. A model
/// whose origin sits under its floor (Utgarde's glowing anvils, 3.5 yd under the box centre) links
/// into the room it stands in. A degenerate header box is a point at the origin (`0x780240`).
pub(crate) fn object_link_cast(transform: &GlobalTransform, link: &ObjectLink) -> ObjectLinkCast {
    let at = transform.transform_point(link.anchor);
    let [lo, hi] = link.bbox;
    let bbox = if hi.cmpgt(lo).all() {
        (0..8).fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(min, max), i| {
            let corner = transform.transform_point(Vec3::new(
                if i & 1 == 0 { lo.x } else { hi.x },
                if i & 2 == 0 { lo.y } else { hi.y },
                if i & 4 == 0 { lo.z } else { hi.z },
            ));
            (min.min(corner), max.max(corner))
        })
    } else {
        let origin = transform.translation();
        (origin, origin)
    };
    ObjectLinkCast {
        probe: Vec3::new(at.x, (at.y + 4.0).min(bbox.1.y + 0.1), at.z),
        mid: at + Vec3::Y * 0.15,
        at,
        bbox,
    }
}

/// Groups an object's box never links into on overlap (`0x7c2d30`): the exterior bit `0x8` and
/// the `0x410080` bits the link cast skips (`0x7c25d0`).
const OVERLAP_SKIP: u32 = 0x0041_0088;

/// The other groups of an interior hit's placement a GameObject is linked into (`0x7c2d30`): those
/// whose MOGI box the object's box overlaps, once that box overlaps the building's MOHD box, the
/// object's world box re-boxed in the placement's frame. The reference links an exterior claim
/// into every overlapping exterior group as well (`0x7c2bf0`); those links only submit the object
/// through a portal view (`0x799f80`), which the window gate's merged rect already holds, so the
/// exterior cull decides it alone and none are kept.
fn room_overlaps(
    wmos: &Assets<WmoModel>,
    instances: &LinkPlacements,
    footprints: &Query<&WmoFootprint>,
    room: WmoRoom,
    bbox: (Vec3, Vec3),
) -> Vec<u16> {
    let Ok((_, inst, _)) = instances.get(room.instance) else {
        return Vec::new();
    };
    let Some(model) = wmos.get(&inst.handle) else {
        return Vec::new();
    };
    let local_from_world = footprints
        .get(room.instance)
        .map_or_else(|_| inst.world_from_local.inverse(), |f| f.local_from_world);
    overlapping_groups(model, &local_from_world, bbox, room.group)
}

/// The exterior groups of the moved placements a GameObject's box overlaps (`0x7c2bf0`, which links
/// the fixed ones' too: only a moved one's cull reads its links, `0x79a13c`).
fn deck_overlaps(
    wmos: &Assets<WmoModel>,
    instances: &LinkPlacements,
    footprints: &Query<&WmoFootprint>,
    bbox: (Vec3, Vec3),
) -> Vec<WmoRoom> {
    let mut decks = Vec::new();
    for (instance, inst, _) in instances.iter().filter(|&(.., moved)| moved) {
        let Some(model) = wmos.get(&inst.handle) else {
            continue;
        };
        let local_from_world = footprints
            .get(instance)
            .map_or_else(|_| inst.world_from_local.inverse(), |f| f.local_from_world);
        let groups = groups_meeting(model, &local_from_world, bbox, |_, flags| {
            flags & EXTERIOR != 0 && flags & LINK_GROUP_SKIP == 0
        });
        decks.extend(groups.map(|group| WmoRoom { instance, group }));
    }
    decks
}

/// [`room_overlaps`] on one placement: every group but `hit` free of [`OVERLAP_SKIP`] whose box
/// meets the object's, in group order.
pub(crate) fn overlapping_groups(
    model: &WmoModel,
    local_from_world: &Affine3A,
    bbox: (Vec3, Vec3),
    hit: u16,
) -> Vec<u16> {
    groups_meeting(model, local_from_world, bbox, |g, flags| {
        g != hit && flags & OVERLAP_SKIP == 0
    })
    .collect()
}

/// The groups `takes` admits by index and flags whose box meets a world box, in group order. Box
/// tests are inclusive (`0x78f370`).
fn groups_meeting<'a>(
    model: &'a WmoModel,
    local_from_world: &Affine3A,
    (lo, hi): (Vec3, Vec3),
    takes: impl Fn(u16, u32) -> bool + 'a,
) -> impl Iterator<Item = u16> + 'a {
    let (min, max) = (0..8).fold(
        ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]),
        |(mut min, mut max), i| {
            let corner = Vec3::new(
                if i & 1 == 0 { lo.x } else { hi.x },
                if i & 2 == 0 { lo.y } else { hi.y },
                if i & 4 == 0 { lo.z } else { hi.z },
            );
            let local = bevy_to_wow(local_from_world.transform_point3(corner));
            for k in 0..3 {
                min[k] = min[k].min(local[k]);
                max[k] = max[k].max(local[k]);
            }
            (min, max)
        },
    );
    let meets = move |bmin: [f32; 3], bmax: [f32; 3]| {
        (0..3).all(|k| bmax[k] >= min[k] && bmin[k] <= max[k])
    };
    let groups: &[benilla_assets::WmoGroupNav] = match model.root_bbox {
        Some((bmin, bmax)) if !meets(bmin, bmax) => &[],
        _ => &model.group_nav,
    };
    groups
        .iter()
        .zip(0u16..)
        .filter(move |&(nav, g)| takes(g, nav.flags) && meets(nav.bbox_min, nav.bbox_max))
        .map(|(_, g)| g)
}

/// A body's link cast pose (`0x7c2a70`, `0x7c2e70`): each cast leg's start and the point its
/// interior-group MOGI box must hold (`0x7c26a1`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct LinkPose {
    /// The downward cast's start (`0x7c28f0` `[ebp+0xc]`).
    pub(crate) probe: Vec3,
    /// The point the downward cast's box test reads (`0x7c28f0` `[ebp+0x14]`): a unit's shared
    /// probe buffer (`0x7c2a70`), a GameObject's anchor + 0.15 buffer (`0x7c2e70`).
    pub(crate) probe_box: Vec3,
    /// The upward retry's start: the unit's shared buffer overwritten with the entity position
    /// (`0x7c29a0`-`0x7c29c9`), a GameObject's own anchor.
    pub(crate) origin: Vec3,
    /// The point the upward retry's box test reads: the unit's overwritten buffer (its origin), a
    /// GameObject's own anchor + 0.15 buffer, never overwritten.
    pub(crate) origin_box: Vec3,
    /// Both links are kept, a moved placement's and a fixed one's; a GameObject keeps the first
    /// there is alone (`0x7c2867`-`0x7c2898`, `0x7c29ec`-`0x7c29fb`).
    pub(crate) both: bool,
}

impl LinkPose {
    /// A unit's link pose (`0x7c2a70`): from half its collision height (`0x7370d0`), one buffer
    /// at position + 0.1 yd (`0x9e3004`) is both the downward cast's start and its box point; the
    /// upward retry overwrites that buffer with the position itself.
    pub(crate) fn unit(mid: Vec3) -> Self {
        let probe = mid + Vec3::Y * POSITION_PROBE_LIFT;
        Self {
            probe,
            probe_box: probe,
            origin: mid,
            origin_box: mid,
            both: true,
        }
    }

    /// A GameObject's link pose (`0x7c2e70`): the probe starts the downward cast, the anchor +
    /// 0.15 box point is its own buffer through both casts, and the retry starts at the anchor.
    pub(crate) fn object(probe: Vec3, mid: Vec3, at: Vec3) -> Self {
        Self {
            probe,
            probe_box: mid,
            origin: at,
            origin_box: mid,
            both: false,
        }
    }

    /// The cast's two legs in the map's frame: each ends [`floor::REACH`] past the origin, under
    /// it (`0x7c2abd`, `0x7c2ea1`) and over it (`0x7c29d2`).
    fn legs(self) -> floor::Pose {
        let wow = |p: Vec3| {
            let [x, y, z] = bevy_to_wow(p);
            MVec3::new(x, y, z)
        };
        let origin = wow(self.origin);
        let past = |dz: f32| MVec3::new(origin.x, origin.y, origin.z + dz);
        floor::Pose {
            down: floor::Leg {
                from: wow(self.probe),
                to: past(-floor::REACH),
                point: wow(self.probe_box),
            },
            up: floor::Leg {
                from: origin,
                to: past(floor::REACH),
                point: wow(self.origin_box),
            },
            both: self.both,
        }
    }
}

/// The placements a link's claims and box overlaps read, each with whether it moved
/// ([`WmoMovedPlacement`]).
///
/// [`WmoMovedPlacement`]: super::WmoMovedPlacement
pub(crate) type LinkPlacements<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static WmoPortalInstance,
        Has<super::WmoMovedPlacement>,
    ),
>;

/// What a body's link cast found (`0x7c2a70` -> `0x7c28f0` -> `0x7c2700`): the entity's link list,
/// a moved placement's (`0x400`) group ahead of a fixed one's (`0x7c2b39`-`0x7c2b5c`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct LinkClaims {
    pub(crate) moved: Option<LinkClaim>,
    /// The one the name walks take, past every moved placement (`0x7a1430`, from `0x7a1500` and
    /// `0x7a15b0`).
    pub(crate) fixed: Option<LinkClaim>,
}

impl LinkClaims {
    /// The list's first link (`0x77fbf0` through `0x7a13e0`, which skips none there).
    pub(crate) fn first(self) -> Option<LinkClaim> {
        self.moved.or(self.fixed)
    }

    /// The link the map-object walks stop at, past an exterior group of a moved placement
    /// (`0x7a14d4`, `0x7a16ac`, `0x7a183f`, `0x7a1923`): on a ship's open deck the ground's own.
    pub(crate) fn standing(self) -> Option<LinkClaim> {
        self.moved.filter(|c| !c.exterior).or(self.fixed)
    }

    /// The room the body is in: [`Self::standing`]'s group when it is interior (`0x7a14ce`). On the
    /// Ulduar tram it is the tunnel's.
    fn room(self) -> Option<WmoRoom> {
        self.standing()
            .filter(|c| !c.exterior)
            .map(LinkClaim::place)
    }

    /// The fixed placement's group under the moved one's room the body is in, its second link.
    fn under(self) -> Option<WmoRoom> {
        self.moved
            .filter(|c| !c.exterior)
            .and(self.fixed)
            .map(LinkClaim::place)
    }

    /// The moved placement's exterior group the body stands on, its first link.
    fn deck(self) -> Option<WmoRoom> {
        self.moved.filter(|c| c.exterior).map(LinkClaim::place)
    }
}

/// One group link of a body ([`LinkClaims`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinkClaim {
    /// The placement entity holding the hit.
    pub instance: Entity,
    /// The group's raw per-WMO index (`0x7a1968`).
    pub group: usize,
    /// The group carries `MOGP` `0x8`: exterior class (`0x77f090` reports outside for it).
    pub exterior: bool,
}

impl LinkClaim {
    pub(crate) fn place(self) -> WmoRoom {
        WmoRoom {
            instance: self.instance,
            group: self.group as u16,
        }
    }
}

/// What a body's link cast reads (`0x7c28f0`): the map's WMO defs in list order, a game object's
/// among them ([`FacetMap`]), the placements they are by unique id, and the terrain under it. The
/// cast itself is movement's ([`floor::links`]), the one cast the footsteps' terrain type comes
/// from too, as 12340 takes both from one record pair (`0x7c2a70`).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct LinkCast<'w, 's> {
    facets: Option<Res<'w, FacetMap>>,
    placements: Query<
        'w,
        's,
        (
            Entity,
            &'static super::WmoPlacementId,
            &'static WmoPortalInstance,
        ),
    >,
    wmos: Res<'w, Assets<WmoModel>>,
    streamer: Res<'w, TerrainStreamer>,
    adt_tiles: Res<'w, Assets<AdtTile>>,
    memo: Option<Res<'w, LinkCastMemo>>,
}

/// The frame's link casts by their exact inputs: the defs' revision, both legs and the ground
/// under them, bit for bit. The cast reads nothing else and keeps nothing, so a second one with
/// the same inputs answers as the first; the rooms, the area, the minimap and the sounds each
/// cast a body's link of their own, where 12340 casts it once when the body moves
/// (`0x7c2f80`) and they all read the list it made. Emptied at the start of every frame
/// ([`clear_link_cast_memo`]); a def that may have changed gives the list a new revision, so
/// what was cast before misses.
#[derive(Resource, Default)]
pub(crate) struct LinkCastMemo(
    std::sync::Mutex<std::collections::HashMap<LinkCastKey, floor::Links>>,
);

/// A link cast's inputs, bit for bit ([`LinkCastMemo`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct LinkCastKey {
    revision: u64,
    legs: [u32; 18],
    both: bool,
    ground: Option<u32>,
}

impl LinkCastKey {
    fn of(revision: u64, legs: &floor::Pose, ground: Option<f32>) -> Self {
        let mut bits = [0; 18];
        let points = [legs.down, legs.up]
            .into_iter()
            .flat_map(|l| [l.from, l.to, l.point])
            .flat_map(|p| [p.x, p.y, p.z]);
        for (b, v) in bits.iter_mut().zip(points) {
            *b = v.to_bits();
        }
        Self {
            revision,
            legs: bits,
            both: legs.both,
            ground: ground.map(f32::to_bits),
        }
    }
}

impl LinkCastMemo {
    fn get(&self, key: &LinkCastKey) -> Option<floor::Links> {
        self.0.lock().ok()?.get(key).copied()
    }

    fn put(&self, key: LinkCastKey, links: floor::Links) {
        if let Ok(mut held) = self.0.lock() {
            held.insert(key, links);
        }
    }

    /// Test only: holds one cast of no pose.
    #[cfg(test)]
    pub(crate) fn hold_one(&self) {
        let none = floor::Pose {
            down: floor::Leg {
                from: MVec3::new(0.0, 0.0, 0.0),
                to: MVec3::new(0.0, 0.0, 0.0),
                point: MVec3::new(0.0, 0.0, 0.0),
            },
            up: floor::Leg {
                from: MVec3::new(0.0, 0.0, 0.0),
                to: MVec3::new(0.0, 0.0, 0.0),
                point: MVec3::new(0.0, 0.0, 0.0),
            },
            both: true,
        };
        self.put(LinkCastKey::of(0, &none, None), floor::Links::default());
    }

    /// The casts held now.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.lock().map_or(0, |h| h.len())
    }
}

#[cfg(test)]
thread_local! {
    static LINK_CASTS_RUN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test only: how many link casts this thread ran, not taken from [`LinkCastMemo`].
#[cfg(test)]
pub(crate) fn link_casts_run() -> usize {
    LINK_CASTS_RUN.get()
}

/// Empties [`LinkCastMemo`], in `First`: it keeps one frame's casts, whatever moves between frames.
pub(crate) fn clear_link_cast_memo(memo: Res<LinkCastMemo>) {
    if let Ok(mut held) = memo.0.lock() {
        held.clear();
    }
}

impl LinkCast<'_, '_> {
    /// A body's link cast (`0x7c2a70` -> `0x7c28f0` -> `0x7c2700`) at `pose`: the claimed groups,
    /// any class, the way 12340 builds the entity's link list and the map-object walks read it. A
    /// def with no placement here (its model not read yet) claims nothing.
    pub(crate) fn at(&self, pose: LinkPose) -> LinkClaims {
        let Some(facets) = self.facets.as_deref() else {
            return LinkClaims::default();
        };
        // None on a WMO-only map; the cast drops ground over its start.
        let ground = terrain_height_under(&self.streamer, &self.adt_tiles, pose.probe);
        let legs = pose.legs();
        let key = LinkCastKey::of(facets.wmo_defs_revision(), &legs, ground);
        let links = match self.memo.as_deref().and_then(|m| m.get(&key)) {
            Some(links) => links,
            None => {
                #[cfg(test)]
                LINK_CASTS_RUN.set(LINK_CASTS_RUN.get() + 1);
                let links = floor::links(facets.wmo_defs(), legs, ground);
                if let Some(memo) = self.memo.as_deref() {
                    memo.put(key, links);
                }
                links
            }
        };
        LinkClaims {
            moved: links.moved.and_then(|l| self.claim(l)),
            fixed: links.placed.and_then(|l| self.claim(l)),
        }
    }

    /// The placement and group a link names, with the group's exterior bit (MOGP `0x8`, which
    /// the record keeps at `+0xe`, `0x7c1e35`).
    fn claim(&self, link: floor::Link) -> Option<LinkClaim> {
        let (instance, _, inst) = self.placements.iter().find(|(_, id, _)| id.0 == link.def)?;
        let exterior = self
            .wmos
            .get(&inst.handle)
            .and_then(|m| m.group_nav.get(link.group))
            .is_some_and(|g| g.flags & EXTERIOR != 0);
        Some(LinkClaim {
            instance,
            group: link.group,
            exterior,
        })
    }
}

/// A placement [`mirror_link_defs`] made a map def of.
#[derive(Component)]
pub struct MirroredLinkDef;

/// The defs [`mirror_link_defs`] put in the map, by placement, and the last unique id it gave one.
#[derive(Resource)]
struct MirroredLinkDefs {
    defs: Vec<(Entity, u32)>,
    last: u32,
}

/// Test support: a map def ([`FacetMap`]) of each placement a test spawned as it stands, one with
/// no [`WmoPlacementId`] or one this made before, which the streamed tiles make in the game. Its
/// faces are the world's own link set's ([`benilla_assets::WmoLinkFaces`]): the drawn and collision
/// ones drawn faces (MOPY `0x20`), the ground-only ones detail faces (`0x04`), one BSP leaf a
/// group; its groups' MOGP flags and boxes stand for their MOGI ones. Not `#[cfg(test)]`:
/// `benilla-app`'s tests run it too.
///
/// [`WmoPlacementId`]: super::WmoPlacementId
pub fn mirror_link_defs(world: &mut World) {
    use super::{WmoMovedPlacement, WmoPlacementId};
    let mut state = world
        .remove_resource::<MirroredLinkDefs>()
        .unwrap_or(MirroredLinkDefs {
            defs: Vec::new(),
            last: 0x4000_0000,
        });
    let mut placements = world.query_filtered::<(
        Entity,
        &WmoPortalInstance,
        Has<WmoMovedPlacement>,
        Option<&WmoPlacementId>,
    ), Or<(Without<WmoPlacementId>, With<MirroredLinkDef>)>>();
    let placed: Vec<_> = placements
        .iter(world)
        .map(|(e, inst, moved, id)| {
            let id = id.map(|i| i.0);
            (e, inst.handle.clone(), inst.world_from_local, moved, id)
        })
        .collect();
    let (mut defs, mut made) = (Vec::new(), Vec::new());
    for (entity, handle, world_from_local, moved, id) in placed {
        let ours = state.defs.iter().find(|(e, _)| *e == entity).map(|d| d.1);
        let uid = match (id, ours) {
            (None, _) => {
                state.last += 1;
                state.last
            }
            (Some(id), Some(ours)) if id == ours => id,
            // The game named it since: its def is the map's own.
            (Some(_), _) => {
                world.entity_mut(entity).remove::<MirroredLinkDef>();
                continue;
            }
        };
        world
            .entity_mut(entity)
            .insert((WmoPlacementId(uid), MirroredLinkDef));
        made.push((entity, uid));
        let model = world.get_resource::<Assets<WmoModel>>();
        if let Some(model) = model.and_then(|m| m.get(&handle)) {
            defs.push(link_def(model, &world_from_local, uid, moved));
        }
    }
    let gone: Vec<u32> = state.defs.iter().map(|d| d.1).collect();
    world
        .get_resource_or_insert_with(FacetMap::default)
        .mirror_defs(&gone, defs);
    state.defs = made;
    world.insert_resource(state);
}

/// A placement's frame in the map's, as a def's matrix: `p·M` is where the local point `p` stands.
pub fn matrix_of(world_from_local: &Affine3A) -> benilla_movement::math::Matrix {
    let map = |p: [f32; 3]| bevy_to_wow(world_from_local.transform_point3(wow_to_bevy(p)));
    let o = map([0.0; 3]);
    let row = |e: [f32; 3]| {
        let q = map(e);
        [q[0] - o[0], q[1] - o[1], q[2] - o[2], 0.0]
    };
    benilla_movement::math::Matrix {
        rows: [
            row([1.0, 0.0, 0.0]),
            row([0.0, 1.0, 0.0]),
            row([0.0, 0.0, 1.0]),
            [o[0], o[1], o[2], 1.0],
        ],
    }
}

/// [`mirror_link_defs`]'s def of one placement.
fn link_def(
    model: &WmoModel,
    world_from_local: &Affine3A,
    unique_id: u32,
    moved: bool,
) -> benilla_movement::wmo::PlacedWmo {
    use benilla_movement::math::Bounds;
    use benilla_movement::portal::{Portal, PortalRef, Portals};
    use benilla_movement::wmo::{BspNode, Group, Model, PlacedWmo, LEAF, NO_CHILD};
    use std::sync::Arc;
    let v = |p: [f32; 3]| MVec3::new(p[0], p[1], p[2]);
    let boxed = |(lo, hi): ([f32; 3], [f32; 3])| Bounds::new(v(lo), v(hi));
    fn faces(set: &[Vec<[[f32; 3]; 3]>], gi: usize) -> &[[[f32; 3]; 3]] {
        set.get(gi).map_or(&[][..], Vec::as_slice)
    }
    let groups = model
        .group_nav
        .iter()
        .enumerate()
        .map(|(gi, nav)| {
            let mut g = Group {
                portal_refs: (nav.ref_start, nav.ref_count),
                ..Group::default()
            };
            let sets = [
                (faces(&model.link_faces.interior, gi), 0x20),
                (faces(&model.link_faces.ground, gi), 0x04),
            ];
            for (tris, flags) in sets {
                for tri in tris {
                    for p in tri {
                        g.indices.push(g.vertices.len() as u16);
                        g.vertices.push(v(*p));
                    }
                    g.face_flags.push(flags);
                    g.face_materials.push(0xff);
                }
            }
            let count = g.face_flags.len() as u16;
            g.nodes = vec![BspNode {
                flags: LEAF,
                neg: NO_CHILD,
                pos: NO_CHILD,
                count,
                start: 0,
                dist: 0.0,
            }];
            g.refs = (0..count).collect();
            Some(Arc::new(g))
        })
        .collect();
    let all = model.group_nav.iter().fold(None, |b, n| {
        benilla_assets::union_bounds(b, Some((n.bbox_min, n.bbox_max)))
    });
    let corners = |start: u16, count: u16| {
        let start = usize::from(start);
        let corners = model.portal_vertices.get(start..start + usize::from(count));
        corners.unwrap_or_default().to_vec()
    };
    let root = Model {
        bounds: boxed(model.root_bbox.or(all).unwrap_or_default()),
        group_bounds: model
            .group_nav
            .iter()
            .map(|n| boxed((n.bbox_min, n.bbox_max)))
            .collect(),
        group_flags: model.group_nav.iter().map(|n| n.flags).collect(),
        ground_types: Vec::new(),
        portals: Portals {
            all: model
                .portal_infos
                .iter()
                .map(|i| Portal {
                    plane: i.plane,
                    corners: corners(i.start_vertex, i.count),
                })
                .collect(),
            refs: model
                .portal_refs
                .iter()
                .map(|r| PortalRef {
                    portal: r.portal,
                    group: r.group,
                    side: r.side,
                })
                .collect(),
        },
        loaded: true,
        groups,
    };
    let matrix = matrix_of(world_from_local);
    let mut def = PlacedWmo {
        unique_id,
        flags: if moved { floor::DEF_MOVED } else { 0 },
        matrix,
        inverse: benilla_movement::matrix::affine_inverse(&matrix),
        ..PlacedWmo::default()
    };
    def.prepare(Arc::new(root));
    def
}

/// Whether a world position is indoors for the unit light law: the nearest surface under it is a
/// face of a WMO group with neither `0x8` nor `0x40`, the lighting-class fork on `MOGI & 0x48`. A
/// WMO without a `WMOAreaTable` identity counts.
pub fn indoors_at<'a>(
    wmos: &Assets<WmoModel>,
    instances: impl IntoIterator<Item = &'a WmoPortalInstance>,
    streamer: &TerrainStreamer,
    adt_tiles: &Assets<AdtTile>,
    feet_world: Vec3,
) -> bool {
    matches!(
        indoor_verdict_at(
            wmos,
            instances.into_iter().map(|inst| ((), inst)),
            streamer,
            adt_tiles,
            feet_world,
            LightAttach::DownRay,
        )
        .0,
        IndoorVerdict::DayNight | IndoorVerdict::Baked { .. }
    )
}

/// Which attach a light node uses to find its WMO group: `[node+0x90]` bit `0x2000`, set at node
/// creation from the typemask and read by the dispatch, which has no subclass test: the lane
/// follows the object kind, not the shading law.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LightAttach {
    /// Units, players and ADT/WMO doodads: the down-ray attach, from the node position
    /// (`[node+0xa8]`).
    DownRay,
    /// GameObjects: the containment attach, from the world bounding-box centre (`[node+0x5c]`); on
    /// a downward miss it retries 1000 yd up.
    Containment,
}

/// A position's interior light verdict, with the footprint bake when indoors.
pub enum IndoorVerdict {
    /// No WMO face under the position: the exterior law, MCSH-driven 2.5/0.5 intensity.
    Outdoors,
    /// An outdoor-class WMO face (`MOGI & 0x48`) is nearest: the exterior law at the forced-lit
    /// 2.5, not sampling the terrain MCSH beneath (the reference sets skip-shadow
    /// `[node+0xd] |= 0x2` on its WMO branch for every node subclass).
    OutdoorsOnWmo,
    /// Indoors, but the footprint ray missed every MOCV face: the plain matte variant.
    DayNight,
    /// Indoors over a baked floor: the hit's barycentric MOCV bytes.
    Baked {
        mocv: [u8; 3],
        /// On a face with MOPY `0x1` (a TRANS batch's, by a doorway), how far the floor blends its
        /// light toward the outdoors, 255 all the way: the sample's alpha. `None` on any other face,
        /// which the shadow maps tell from a share of 0 (`0x7a0e60`).
        outdoor: Option<u8>,
    },
}

/// A position's interior light verdict: the [`down_ray_claim`] classify runs per placement and the
/// nearest claim across placements wins, the client's one global nearest hit. An interior winner
/// runs the footprint ray on that placement's mesh.
///
/// `anchor_world` is the attach's anchor ([`LightAttach`]). Also returns the winning room as
/// `(key, group)`, or `None` outdoors: the per-(instance, group) render record the attach creates
/// (`[P+0x98]`), where the interior-fog gate is asked. Pass `()` as the key to skip it.
pub fn indoor_verdict_at<'a, K: Copy>(
    wmos: &'a Assets<WmoModel>,
    instances: impl IntoIterator<Item = (K, &'a WmoPortalInstance)>,
    streamer: &TerrainStreamer,
    adt_tiles: &Assets<AdtTile>,
    anchor_world: Vec3,
    attach: LightAttach,
) -> (IndoorVerdict, Option<(K, usize)>) {
    let buildings = verdict_buildings(wmos, instances);
    indoor_verdict_among(&buildings, streamer, adt_tiles, anchor_world, attach)
}

/// A placed building's cached inverse and the world XZ box (Bevy x, z) of its walking and link
/// faces' bounds together, stamped once its model loads. A down-ray outside the box can hit none of
/// either set's faces, the same rejection each local-space bounds test makes, without the transform.
#[derive(Component, Clone, Copy, Debug)]
pub struct WmoFootprint {
    pub local_from_world: bevy::math::Affine3A,
    lo: Vec2,
    hi: Vec2,
}

impl WmoFootprint {
    pub(super) fn of(inst: &WmoPortalInstance, model: &WmoModel) -> Self {
        // Padded past float noise in the corner transforms; a model without bounds holds nothing.
        const PAD: f32 = 0.05;
        let bounds = benilla_assets::union_bounds(model.collision_bounds, model.link_faces.bounds);
        let (lo, hi) = bounds.map_or(
            (Vec2::splat(f32::INFINITY), Vec2::splat(f32::NEG_INFINITY)),
            |(min, max)| {
                let mut lo = Vec2::splat(f32::INFINITY);
                let mut hi = Vec2::splat(f32::NEG_INFINITY);
                for i in 0..8 {
                    let c = [
                        if i & 1 == 0 { min[0] } else { max[0] },
                        if i & 2 == 0 { min[1] } else { max[1] },
                        if i & 4 == 0 { min[2] } else { max[2] },
                    ];
                    let w = inst.world_from_local.transform_point3(wow_to_bevy(c));
                    lo = lo.min(Vec2::new(w.x, w.z));
                    hi = hi.max(Vec2::new(w.x, w.z));
                }
                (lo - PAD, hi + PAD)
            },
        );
        Self {
            local_from_world: inst.world_from_local.inverse(),
            lo,
            hi,
        }
    }

    /// Whether a vertical column through `world` crosses the building's collision bounds.
    pub fn holds(&self, world: Vec3) -> bool {
        world.x >= self.lo.x && world.x <= self.hi.x && world.z >= self.lo.y && world.z <= self.hi.y
    }
}

/// Stamp [`WmoFootprint`] on each building whose model has loaded; a map placement never moves, and
/// a GameObject's is stamped as it does.
pub(super) fn stamp_wmo_footprints(
    mut commands: Commands,
    wmos: Res<Assets<WmoModel>>,
    pending: Query<(Entity, &WmoPortalInstance), Without<WmoFootprint>>,
) {
    for (entity, inst) in &pending {
        if let Some(model) = wmos.get(&inst.handle) {
            commands
                .entity(entity)
                .try_insert(WmoFootprint::of(inst, model));
        }
    }
}

/// A resident building made ready for many verdicts in one frame: its loaded model and inverse
/// placement, so each verdict skips the asset lookup and the inverse per building.
pub struct VerdictBuilding<'a, K> {
    key: K,
    model: &'a WmoModel,
    local_from_world: bevy::math::Affine3A,
    footprint: Option<WmoFootprint>,
}

/// The loaded buildings among `instances`, for [`indoor_verdict_among`].
pub fn verdict_buildings<'a, K: Copy>(
    wmos: &'a Assets<WmoModel>,
    instances: impl IntoIterator<Item = (K, &'a WmoPortalInstance)>,
) -> Vec<VerdictBuilding<'a, K>> {
    instances
        .into_iter()
        .filter_map(|(key, inst)| {
            Some(VerdictBuilding {
                key,
                model: wmos.get(&inst.handle)?,
                local_from_world: inst.world_from_local.inverse(),
                footprint: None,
            })
        })
        .collect()
}

/// [`verdict_buildings`] over stamped buildings: each keeps its [`WmoFootprint`], so a ray skips
/// the transform of every building whose box its column misses.
pub fn verdict_buildings_stamped<'a>(
    wmos: &'a Assets<WmoModel>,
    instances: impl IntoIterator<Item = (Entity, &'a WmoPortalInstance, Option<&'a WmoFootprint>)>,
) -> Vec<VerdictBuilding<'a, Entity>> {
    instances
        .into_iter()
        .filter_map(|(key, inst, footprint)| {
            Some(VerdictBuilding {
                key,
                model: wmos.get(&inst.handle)?,
                local_from_world: footprint
                    .map_or_else(|| inst.world_from_local.inverse(), |f| f.local_from_world),
                footprint: footprint.copied(),
            })
        })
        .collect()
}

/// [`indoor_verdict_at`] against buildings prepared once for the frame.
pub fn indoor_verdict_among<K: Copy>(
    buildings: &[VerdictBuilding<'_, K>],
    streamer: &TerrainStreamer,
    adt_tiles: &Assets<AdtTile>,
    anchor_world: Vec3,
    attach: LightAttach,
) -> (IndoorVerdict, Option<(K, usize)>) {
    let probe_world = anchor_world + Vec3::Y * POSITION_PROBE_LIFT;
    let terrain = terrain_height_under(streamer, adt_tiles, probe_world);
    let mut best: Option<(DownRayClaim, &WmoModel, [f32; 3], K)> = None;
    // The containment lane's upward retry (+1000 yd) runs only when the whole downward pass found
    // nothing, so no claim is arbitrated against one cast the other way.
    for retry_up in [false, true] {
        if retry_up && (best.is_some() || !matches!(attach, LightAttach::Containment)) {
            break;
        }
        for b in buildings {
            if b.footprint.is_some_and(|f| !f.holds(probe_world)) {
                continue; // the bounds test below would reject it
            }
            let (key, model, local_from_world) = (b.key, b.model, b.local_from_world);
            let probe_local = bevy_to_wow(local_from_world.transform_point3(probe_world));
            if !column_in_collision_bounds(model.collision_bounds, probe_local, retry_up) {
                continue; // no face of this building can own the probe column
            }
            let terrain_local = terrain.map(|z| terrain_z_local(&local_from_world, probe_world, z));
            let claim = if retry_up {
                up_ray_claim(
                    &model.group_collision_tris,
                    &model.group_collision_bounds,
                    &model.group_collision_grids,
                    &model.group_nav,
                    probe_local,
                    EXTERIOR | EXTERIOR_LIT,
                )
            } else {
                down_ray_claim(
                    &model.group_collision_tris,
                    &model.group_collision_bounds,
                    &model.group_collision_grids,
                    &model.group_nav,
                    probe_local,
                    terrain_local,
                    EXTERIOR | EXTERIOR_LIT,
                )
            };
            let Some(claim) = claim else {
                continue;
            };
            if best.as_ref().is_none_or(|(b, ..)| claim.depth < b.depth) {
                best = Some((claim, model, probe_local, key));
            }
        }
    }
    let Some((claim, model, probe_local, key)) = best else {
        return (IndoorVerdict::Outdoors, None);
    };
    if claim.outdoor {
        return (IndoorVerdict::OutdoorsOnWmo, None);
    }
    // The room is the attach ray's group, not the footprint sample's: the render record hangs off
    // the attach, and the footprint ray only picks the bake colours.
    let room = Some((key, claim.group));
    // The footprint sample, on the winning placement only (an unbounded upward retry would let a
    // deck overhead adopt a unit in the open); the down-ray lane never retries upward.
    let sample = footprint_sample(model, probe_local).or_else(|| {
        matches!(attach, LightAttach::Containment)
            .then(|| footprint_sample_above(model, probe_local))
            .flatten()
    });
    let Some((_, mocv, outdoor)) = sample else {
        return (IndoorVerdict::DayNight, room);
    };
    (IndoorVerdict::Baked { mocv, outdoor }, room)
}

/// The footprint down-ray: the nearest render face below the probe in the interior groups (faces
/// pre-filtered by the client's BSP mask 0x88), with its group, its barycentric MOCV in bytes (the
/// reference takes a byte colour) and its outdoor share, the MOCV's alpha where the face's MOPY has
/// `0x1` (`0x7c833f`) and `None` elsewhere. An exact tie keeps
/// the later face, in face order rather than BSP order; no floor was seen with one.
pub fn footprint_sample(
    model: &WmoModel,
    probe_local: [f32; 3],
) -> Option<(usize, [u8; 3], Option<u8>)> {
    footprint_scan(model, probe_local, false)
}

/// The containment attach's upward retry (re-cast to `anchor.z + 1000`): the nearest render face
/// above the probe.
pub(super) fn footprint_sample_above(
    model: &WmoModel,
    probe_local: [f32; 3],
) -> Option<(usize, [u8; 3], Option<u8>)> {
    footprint_scan(model, probe_local, true)
}

/// The footprint ray: `up` flips which side of the probe a face must lie on (the nearest in the
/// cast's direction wins).
fn footprint_scan(
    model: &WmoModel,
    probe_local: [f32; 3],
    up: bool,
) -> Option<(usize, [u8; 3], Option<u8>)> {
    let (px, py, pz) = (probe_local[0], probe_local[1], probe_local[2]);
    let mut best: Option<(f32, usize, [f32; 4], bool)> = None;
    for (gi, fp) in model.group_footprints.iter().enumerate() {
        let Some(fp) = fp else { continue };
        // Broad phase on the face-derived bounds, never an authored box, so the cull is exact: skip
        // a group whose XY bounds exclude the column or whose faces all lie past the probe.
        if let Some(Some((min, max))) = model.group_footprint_bounds.get(gi) {
            let past_probe = if up { max[2] < pz } else { min[2] > pz };
            if px < min[0] || px > max[0] || py < min[1] || py > max[1] || past_probe {
                continue;
            }
        }
        // Narrow phase: the column index, else every face. The index yields faces in ascending
        // order, so the later-face-wins tie resolves as the linear scan does.
        let mut consider = |ti: usize| {
            let Some(tri) = fp.indices.get(ti * 3..ti * 3 + 3) else {
                return;
            };
            let (Some(&a), Some(&b), Some(&c)) = (
                fp.positions.get(tri[0] as usize),
                fp.positions.get(tri[1] as usize),
                fp.positions.get(tri[2] as usize),
            ) else {
                return;
            };
            // 2D barycentric in the down-ray's projection (x/y), inclusive edges.
            let det = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
            if det.abs() < 1e-9 {
                return;
            }
            let wb = ((px - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (py - a[1])) / det;
            let wc = ((b[0] - a[0]) * (py - a[1]) - (px - a[0]) * (b[1] - a[1])) / det;
            let wa = 1.0 - wb - wc;
            if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                return;
            }
            let z = wa * a[2] + wb * b[2] + wc * c[2];
            let (past_probe, farther) = match up {
                false => (z > pz, best.is_some_and(|(bz, ..)| z < bz)),
                true => (z < pz, best.is_some_and(|(bz, ..)| z > bz)),
            };
            if past_probe || farther {
                return;
            }
            let (Some(ca), Some(cb), Some(cc)) = (
                fp.mocv.get(tri[0] as usize),
                fp.mocv.get(tri[1] as usize),
                fp.mocv.get(tri[2] as usize),
            ) else {
                return;
            };
            let mocv = std::array::from_fn(|i| {
                wa * f32::from(ca[i]) + wb * f32::from(cb[i]) + wc * f32::from(cc[i])
            });
            let mopy = fp.mopy_flags.get(ti).is_some_and(|f| f & 0x1 != 0);
            best = Some((z, gi, mocv, mopy));
        };
        match model.group_footprint_grids.get(gi).and_then(Option::as_ref) {
            Some(grid) => grid.candidates(px, py).for_each(&mut consider),
            None => (0..fp.indices.len() / 3).for_each(&mut consider),
        }
    }
    best.map(|(_, gi, mocv, mopy)| {
        let [r, g, b, alpha] = mocv.map(|v| v.round().clamp(0.0, 255.0) as u8);
        let bytes = [r, g, b];
        let light = model
            .group_footprints
            .get(gi)
            .and_then(Option::as_ref)
            .map_or(bytes, |fp| fp.sample_light(bytes));
        (gi, light, mopy.then_some(alpha))
    })
}

/// Whether a probe column (model-local) can hit any of a building's collision faces: inside the
/// face AABB in XY with faces on the cast's side. Exact, and one test per building in open country.
pub(crate) fn column_in_collision_bounds(
    bounds: Option<([f32; 3], [f32; 3])>,
    probe: [f32; 3],
    up: bool,
) -> bool {
    bounds.is_some_and(|(min, max)| {
        probe[0] >= min[0]
            && probe[0] <= max[0]
            && probe[1] >= min[1]
            && probe[1] <= max[1]
            // The cast's own half-space: a downward ray hits nothing in a building wholly above the
            // probe, an upward one nothing in a building wholly below it.
            && if up { max[2] >= probe[2] } else { min[2] <= probe[2] }
    })
}

/// The terrain surface under `eye_world` (raw WoW `z`) as a placement's model-space `z`, the frame
/// the down-ray races in; exact for a yaw-only placement, where a vertical column stays vertical.
pub fn terrain_z_local(local_from_world: &Affine3A, eye_world: Vec3, terrain_wow_z: f32) -> f32 {
    let eye_wow = bevy_to_wow(eye_world);
    let surface = wow_to_bevy([eye_wow[0], eye_wow[1], terrain_wow_z]);
    bevy_to_wow(local_from_world.transform_point3(surface))[2]
}

/// Test only: [`mirror_link_defs`] before a system runs, `world.synced().run_system_once(..)`.
#[cfg(test)]
pub(crate) trait SyncedLinks {
    fn synced(&mut self) -> &mut Self;
}

#[cfg(test)]
impl SyncedLinks for World {
    fn synced(&mut self) -> &mut Self {
        mirror_link_defs(self);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_assets::footprint_tri_bounds;
    use benilla_formats::FootprintTris;

    /// A model with nothing but footprint groups, all the sample reads.
    fn bare_model() -> WmoModel {
        WmoModel {
            root_bbox: None,
            convex_volume: Vec::new(),
            wmo_id: 0,
            hash: 0,
            submeshes: Vec::new(),
            submesh_group: Vec::new(),
            portal_vertices: Vec::new(),
            portal_infos: Vec::new(),
            portal_refs: Vec::new(),
            group_nav: Vec::new(),
            group_occluder_segments: Vec::new(),
            group_loaded: Vec::new(),
            fogs: Vec::new(),
            skybox: None,
            group_collision_tris: Vec::new(),
            group_detail_tris: Vec::new(),
            group_detail_grids: Vec::new(),
            group_collision_bounds: Vec::new(),
            group_collision_grids: Vec::new(),
            collision_bounds: None,
            collision: None,
            collision_camera: None,
            link_faces: Default::default(),
            collision_pick: None,
            collision_decal_blended: None,
            doodads: Vec::new(),
            doodad_sets: Vec::new(),
            group_bounds: Vec::new(),
            group_footprints: Vec::new(),
            material_diff_color: Vec::new(),
            group_footprint_bounds: Vec::new(),
            group_footprint_grids: Vec::new(),
            group_liquids: Vec::new(),
            group_doodad_refs: Vec::new(),
            movement: None,
            doodad_base: Default::default(),
            doodad_owner: Default::default(),
            doodad_groups: Default::default(),
            doodad_modr: Default::default(),
        }
    }

    /// Two single-face footprint groups: group 0 owns the floor under the probe (z = 0), group 1
    /// sits far off in XY with a higher face (z = 5) that would shadow it through a broken cull.
    fn two_group_footprints() -> Vec<Option<FootprintTris>> {
        let face = |offset: [f32; 3]| FootprintTris {
            positions: vec![
                [offset[0], offset[1], offset[2]],
                [offset[0] + 10.0, offset[1], offset[2]],
                [offset[0], offset[1] + 10.0, offset[2]],
            ],
            indices: vec![0, 1, 2],
            mocv: vec![[5, 10, 15, 0]; 3],
            mopy_flags: vec![0],
            sample_ambient: [0; 3],
        };
        vec![
            Some(face([-5.0, -5.0, 0.0])),
            Some(face([100.0, 100.0, 5.0])),
        ]
    }

    /// A dungeon-scale footprint group: an `n × n` grid of floor quads at a sawtooth height, so a
    /// column's answer depends on which face wins; 64 faces or more, so `ColumnGrid` indexes it.
    fn slab_field(n: usize) -> FootprintTris {
        let (mut positions, mut indices, mut mocv, mut mopy_flags) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for iy in 0..n {
            for ix in 0..n {
                let (x, y) = (ix as f32 * 4.0, iy as f32 * 4.0);
                // Sawtooth z: a mis-picked face changes the verdict.
                let z = ((ix + iy) % 3) as f32 * 0.5;
                let base = positions.len() as u16;
                positions.extend_from_slice(&[
                    [x, y, z],
                    [x + 4.0, y, z],
                    [x + 4.0, y + 4.0, z],
                    [x, y + 4.0, z],
                ]);
                let shade = ((ix * 7 + iy * 13) % 200) as u8;
                mocv.extend_from_slice(&[[shade, shade / 2, shade / 3, 0]; 4]);
                indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
                mopy_flags.extend_from_slice(&[0, 0]);
            }
        }
        FootprintTris {
            positions,
            indices,
            mocv,
            mopy_flags,
            sample_ambient: [0; 3],
        }
    }

    /// The column index never changes a verdict, the sawtooth's exact-z ties included.
    #[test]
    fn footprint_column_index_is_exact() {
        let mut model = bare_model();
        model.group_footprints = vec![Some(slab_field(12))];
        model.group_footprint_bounds = footprint_tri_bounds(&model.group_footprints);
        let grids = benilla_assets::footprint_tri_grids(&model.group_footprints);
        assert!(grids[0].is_some(), "the field must actually be indexed");
        let mut probed_hits = 0;
        for gx in -2..=50 {
            for gy in -2..=50 {
                let probe = [gx as f32 * 1.1, gy as f32 * 0.9, 3.0];
                model.group_footprint_grids = Vec::new();
                let linear = footprint_sample(&model, probe);
                model.group_footprint_grids = grids.clone();
                let indexed = footprint_sample(&model, probe);
                assert_eq!(
                    linear, indexed,
                    "column {probe:?}: the index changed the footprint verdict"
                );
                probed_hits += usize::from(linear.is_some());
            }
        }
        assert!(
            probed_hits > 500,
            "the sweep must land on the field, got {probed_hits} hits"
        );
    }

    /// A floor face's alpha is its outdoor share only where its MOPY has `0x1`, a share of 0 too.
    #[test]
    fn the_floor_alpha_counts_on_a_transition_face_alone() {
        let mut model = bare_model();
        let mut fps = two_group_footprints();
        let fp = fps[0].as_mut().expect("group 0 has a floor");
        // Alpha 0, 128 and 255 at the corners; the probe is at their middle.
        for (c, a) in fp.mocv.iter_mut().zip([0, 128, 255]) {
            c[3] = a;
        }
        let middle = [-5.0 + 10.0 / 3.0, -5.0 + 10.0 / 3.0, 2.0];
        model.group_footprints = fps.clone();
        assert_eq!(
            footprint_sample(&model, middle),
            Some((0, [10, 20, 30], None))
        );
        fps[0].as_mut().expect("group 0").mopy_flags = vec![0x1];
        model.group_footprints = fps.clone();
        assert_eq!(
            footprint_sample(&model, middle),
            Some((0, [10, 20, 30], Some(128)))
        );
        for c in &mut fps[0].as_mut().expect("group 0").mocv {
            c[3] = 0;
        }
        model.group_footprints = fps;
        assert_eq!(
            footprint_sample(&model, middle),
            Some((0, [10, 20, 30], Some(0)))
        );
    }

    /// The broad phase is a pure skip: the verdict with face bounds equals the verdict with none.
    #[test]
    fn footprint_bounds_cull_is_exact() {
        let mut model = bare_model();
        model.group_footprints = two_group_footprints();
        // Over group 0's face; the unculled baseline first.
        let probe = [-1.0, -1.0, 2.0];
        let unculled = footprint_sample(&model, probe);
        assert_eq!(unculled, Some((0, [10, 20, 30], None)));
        model.group_footprint_bounds = footprint_tri_bounds(&model.group_footprints);
        assert_eq!(footprint_sample(&model, probe), unculled);
        // Between the groups: both agree on a miss.
        model.group_footprint_bounds = Vec::new();
        assert_eq!(footprint_sample(&model, [50.0, 50.0, 2.0]), None);
        model.group_footprint_bounds = footprint_tri_bounds(&model.group_footprints);
        assert_eq!(footprint_sample(&model, [50.0, 50.0, 2.0]), None);
        // Below every face: the min-z leg and the scan agree on a miss.
        model.group_footprint_bounds = Vec::new();
        assert_eq!(footprint_sample(&model, [-1.0, -1.0, -1.0]), None);
        model.group_footprint_bounds = footprint_tri_bounds(&model.group_footprints);
        assert_eq!(footprint_sample(&model, [-1.0, -1.0, -1.0]), None);
    }

    /// The empty world with what the player's place is read from and published to.
    fn place_world() -> World {
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        world.init_resource::<Assets<AdtTile>>();
        world.init_resource::<TerrainStreamer>();
        world.init_resource::<crate::view::Viewer>();
        world.init_resource::<CurrentAreaInterior>();
        world.init_resource::<PlayerWmoRoom>();
        world.init_resource::<CurrentWmoGroup>();
        world.init_resource::<CurrentAreaWmo>();
        world
    }

    fn track_place(world: &mut World) {
        use bevy::ecs::system::RunSystemOnce;
        world
            .synced()
            .run_system_once(track_current_interior)
            .unwrap();
        world.synced().run_system_once(track_area_wmo).unwrap();
    }

    /// Gives the link cast the model's walking faces.
    fn link_as_walked(model: &mut WmoModel) {
        let tris = model.group_collision_tris.clone();
        let none = vec![Vec::new(); tris.len()];
        model.link_faces = benilla_assets::WmoLinkFaces::new(tris, none);
    }

    /// The area tracker names the group under the player interior or exterior (`0x7a1640`), while
    /// the zone-text claim stays the interior one: a room, a courtyard, then open ground.
    #[test]
    fn the_standing_group_is_named_indoors_and_out() {
        // Group 0 a room over x < 0, group 1 an EXTERIOR courtyard over x > 0, both floored at 0.
        let slab = |x0: f32, x1: f32| {
            vec![
                [[x0, -5.0, 0.0], [x1, -5.0, 0.0], [x1, 5.0, 0.0]],
                [[x0, -5.0, 0.0], [x1, 5.0, 0.0], [x0, 5.0, 0.0]],
            ]
        };
        let nav = |flags, area_table_id| benilla_assets::WmoGroupNav {
            flags,
            bbox_min: [-10.0, -5.0, 0.0],
            bbox_max: [10.0, 5.0, 10.0],
            ref_start: 0,
            ref_count: 0,
            area_table_id,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        };
        let mut model = bare_model();
        model.wmo_id = 77;
        model.group_collision_tris = vec![slab(-10.0, 0.0), slab(0.0, 10.0)];
        let (bounds, all) = benilla_assets::collision_tri_bounds(&model.group_collision_tris);
        model.group_collision_bounds = bounds;
        model.collision_bounds = all;
        link_as_walked(&mut model);
        model.group_nav = vec![nav(0, 501), nav(EXTERIOR, 502)];

        let mut world = place_world();
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: Affine3A::IDENTITY,
                name_set: 3,
                visible: vec![true; 2],
                interior_fog: vec![false; 2],
                liquid_visited: vec![false; 2],
                views: Vec::new(),
                flooded: vec![None; 2],
            })
            .id();
        let stand = |world: &mut World, wow: [f32; 3]| {
            world.resource_mut::<crate::view::Viewer>().at = Some(wow_to_bevy(wow));
            track_place(world);
            (
                world.resource::<CurrentAreaInterior>().0,
                world.resource::<CurrentWmoGroup>().0,
                world.resource::<CurrentAreaWmo>().0,
            )
        };
        let keys = |group_area_id| WmoInteriorKeys {
            wmo_id: 77,
            name_set: 3,
            group_area_id,
        };
        let (room, courtyard) = (keys(501), keys(502));
        assert_eq!(
            stand(&mut world, [-5.0, 0.0, 0.0]),
            (Some(room), 501, Some(room))
        );
        // The area lookup names the courtyard too, as Dalaran's streets.
        assert_eq!(
            stand(&mut world, [5.0, 0.0, 0.0]),
            (None, 502, Some(courtyard)),
            "the courtyard"
        );
        assert_eq!(
            stand(&mut world, [50.0, 0.0, 0.0]),
            (None, 0, None),
            "open ground"
        );

        // A moved placement's exterior group is stepped over (`0x7a16ac`), its room is not, and
        // the area query casts past both (`0x7a3167`).
        world
            .entity_mut(building)
            .insert(super::super::WmoMovedPlacement);
        assert_eq!(
            stand(&mut world, [5.0, 0.0, 0.0]),
            (None, 0, None),
            "a ship's open deck"
        );
        assert_eq!(
            stand(&mut world, [-5.0, 0.0, 0.0]),
            (Some(room), 501, None),
            "its cabin"
        );
    }

    /// No `wmoID` skip in the area trackers (`0x77fa00`, the camera locate): an unnamed WMO's
    /// interior group names the area and the interior claim.
    #[test]
    fn an_unnamed_wmo_tracks_its_group() {
        let slab = vec![
            [[-10.0, -5.0, 0.0], [10.0, -5.0, 0.0], [10.0, 5.0, 0.0]],
            [[-10.0, -5.0, 0.0], [10.0, 5.0, 0.0], [-10.0, 5.0, 0.0]],
        ];
        let mut model = bare_model();
        model.wmo_id = 0;
        model.group_collision_tris = vec![slab];
        let (bounds, all) = benilla_assets::collision_tri_bounds(&model.group_collision_tris);
        model.group_collision_bounds = bounds;
        model.collision_bounds = all;
        link_as_walked(&mut model);
        model.group_nav = vec![benilla_assets::WmoGroupNav {
            flags: 0,
            bbox_min: [-10.0, -5.0, 0.0],
            bbox_max: [10.0, 5.0, 10.0],
            ref_start: 0,
            ref_count: 0,
            area_table_id: 501,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        }];
        let mut world = place_world();
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        world.spawn(WmoPortalInstance {
            handle,
            world_from_local: Affine3A::IDENTITY,
            name_set: 0,
            visible: vec![true],
            interior_fog: vec![false],
            liquid_visited: vec![false],
            views: Vec::new(),
            flooded: vec![None],
        });
        world.resource_mut::<crate::view::Viewer>().at = Some(wow_to_bevy([0.0, 0.0, 0.0]));
        track_place(&mut world);
        let keys = WmoInteriorKeys {
            wmo_id: 0,
            name_set: 0,
            group_area_id: 501,
        };
        assert_eq!(world.resource::<CurrentAreaInterior>().0, Some(keys));
        assert_eq!(world.resource::<CurrentWmoGroup>().0, 501);
        assert_eq!(world.resource::<CurrentAreaWmo>().0, Some(keys));
    }

    /// Across buildings the floor key is the nearest hit's group (`0x7c28f0` keeps one per slot),
    /// an exterior one included, which leaves the player outdoors over an interior (`0x7a14db`).
    #[test]
    fn the_standing_group_is_the_nearest_hit_across_buildings() {
        // One single-group building: a 20 x 10 floor at `z` with the given flags and MOGP id.
        let building = |wmo_id: u32, z: f32, flags: u32, area_table_id: u32| {
            let mut model = bare_model();
            model.wmo_id = wmo_id;
            model.group_collision_tris = vec![vec![
                [[-10.0, -5.0, z], [10.0, -5.0, z], [10.0, 5.0, z]],
                [[-10.0, -5.0, z], [10.0, 5.0, z], [-10.0, 5.0, z]],
            ]];
            let (bounds, all) = benilla_assets::collision_tri_bounds(&model.group_collision_tris);
            model.group_collision_bounds = bounds;
            model.collision_bounds = all;
            link_as_walked(&mut model);
            model.group_nav = vec![benilla_assets::WmoGroupNav {
                flags,
                bbox_min: [-10.0, -5.0, z],
                bbox_max: [10.0, 5.0, z + 10.0],
                ref_start: 0,
                ref_count: 0,
                area_table_id,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }];
            model
        };
        // The exterior building is spawned first, so query order alone cannot decide.
        let run = |exterior_z: f32, interior_z: f32| {
            let mut world = place_world();
            for model in [
                building(10, exterior_z, EXTERIOR, 601),
                building(20, interior_z, 0, 701),
            ] {
                let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
                world.spawn(WmoPortalInstance {
                    handle,
                    world_from_local: Affine3A::IDENTITY,
                    name_set: 0,
                    visible: vec![true],
                    interior_fog: vec![false],
                    liquid_visited: vec![false],
                    views: Vec::new(),
                    flooded: vec![None],
                });
            }
            world.resource_mut::<crate::view::Viewer>().at = Some(wow_to_bevy([0.0, 0.0, 1.0]));
            track_place(&mut world);
            (
                world.resource::<CurrentAreaInterior>().0,
                world.resource::<CurrentWmoGroup>().0,
                world.resource::<CurrentAreaWmo>().0,
            )
        };
        let keys = |wmo_id, group_area_id| WmoInteriorKeys {
            wmo_id,
            name_set: 0,
            group_area_id,
        };
        let interior = Some(keys(20, 701));
        // The area lookup takes the nearest group, the exterior deck included.
        assert_eq!(
            run(0.0, -3.0),
            (None, 601, Some(keys(10, 601))),
            "the nearer exterior deck"
        );
        assert_eq!(
            run(-3.0, 0.0),
            (interior, 701, interior),
            "the nearer interior floor"
        );
    }

    /// The player's place is the first link's that names one: a ship's cabin ahead of any fixed
    /// floor, however near that one is, and past its open deck the fixed one (`0x7a1480`), whichever
    /// placement came first. Over the cabin's box the ship takes no link (`0x7c26a1`), as a lift's
    /// platform far below takes none.
    #[test]
    fn the_players_place_is_the_ships_cabin_or_the_fixed_floor_under_its_deck() {
        use super::super::WmoMovedPlacement;
        let building = |z: f32, flags: u32, area_table_id: u32| {
            let mut model = floors(&[(-5.0, z, flags)]);
            let (x, y) = ([-5.0, 5.0], [0.0, 10.0]);
            model.group_collision_tris = vec![vec![
                [[x[0], y[0], z], [x[1], y[0], z], [x[1], y[1], z]],
                [[x[0], y[0], z], [x[1], y[1], z], [x[0], y[1], z]],
            ]];
            let (bounds, all) = benilla_assets::collision_tri_bounds(&model.group_collision_tris);
            model.group_collision_bounds = bounds;
            model.collision_bounds = all;
            model.group_nav[0].area_table_id = area_table_id;
            model
        };
        // A far fixed floor, a near one, and a ship's floor under both.
        let run = |z: f32, ship_flags: u32, ship_first: bool| {
            let mut world = place_world();
            let mut models = vec![
                (building(-8.0, 0, 1), false),
                (building(-1.0, 0, 2), false),
                (building(-9.0, ship_flags, 3), true),
            ];
            if ship_first {
                models.rotate_right(1);
            }
            for (model, moved) in models {
                let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
                let placed = WmoPortalInstance {
                    handle,
                    world_from_local: Affine3A::IDENTITY,
                    name_set: 0,
                    visible: vec![true],
                    interior_fog: vec![false],
                    liquid_visited: vec![false],
                    views: Vec::new(),
                    flooded: vec![None],
                };
                let mut placed = world.spawn(placed);
                if moved {
                    placed.insert(WmoMovedPlacement);
                }
            }
            world.resource_mut::<crate::view::Viewer>().at = Some(wow_to_bevy([0.0, 5.0, z]));
            track_place(&mut world);
            let room = world.resource::<PlayerWmoRoom>().0.expect("in a room");
            [
                world.resource::<CurrentAreaInterior>().0,
                world.resource::<CurrentAreaWmo>().0,
            ]
            .map(|keys| keys.map_or(0, |k| k.group_area_id))
            .into_iter()
            .chain([
                world.resource::<CurrentWmoGroup>().0,
                u32::from(world.get::<WmoMovedPlacement>(room.instance).is_some()),
            ])
            .collect::<Vec<_>>()
        };
        for ship_first in [false, true] {
            assert_eq!(run(0.0, 0, ship_first), [3, 2, 3, 1], "in the cabin");
            assert_eq!(run(0.0, EXTERIOR, ship_first), [2, 2, 2, 0], "on the deck");
            assert_eq!(run(1.5, 0, ship_first), [2, 2, 2, 0], "over its box");
        }
    }

    /// The containment attach's upward retry: after a downward miss the nearest face above answers,
    /// with the group, MOCV and MOPY it gives from below.
    #[test]
    fn the_upward_retry_finds_the_floor_a_sunk_object_sits_under() {
        let mut model = bare_model();
        model.group_footprints = two_group_footprints();
        model.group_footprint_bounds = footprint_tri_bounds(&model.group_footprints);

        // 2 cm under group 0's face at z = 0, as a portcullis spawned below its own slab sits.
        let sunk = [-1.0, -1.0, -0.02];
        assert_eq!(
            footprint_sample(&model, sunk),
            None,
            "the downward leg has nothing below it — this is the whole defect"
        );
        assert_eq!(
            footprint_sample_above(&model, sunk),
            Some((0, [10, 20, 30], None)),
            "the retry finds the slab it is sunk into, and reads the same bake"
        );
        // From above the legs swap roles: the retry must not become a second downward scan.
        let over = [-1.0, -1.0, 2.0];
        assert_eq!(
            footprint_sample(&model, over),
            Some((0, [10, 20, 30], None))
        );
        assert_eq!(
            footprint_sample_above(&model, over),
            None,
            "nothing above the probe, so the retry declines rather than re-finding the floor"
        );
        // The upward leg honours the broad phase: group 1's face (z = 5) is off this column in XY.
        assert_eq!(footprint_sample_above(&model, [-1.0, -1.0, 1.0]), None);
    }

    /// The derived bounds cover only vertices a face references: an orphan must not inflate them.
    #[test]
    fn footprint_bounds_ignore_unreferenced_vertices() {
        let mut fps = two_group_footprints();
        if let Some(fp) = fps[0].as_mut() {
            fp.positions.push([1000.0, 1000.0, 1000.0]); // orphan
        }
        let bounds = footprint_tri_bounds(&fps);
        let (min, max) = bounds[0].expect("group 0 has faces");
        assert!(max[0] <= 5.0 + 1e-6 && max[1] <= 5.0 + 1e-6);
        assert_eq!(min[2], 0.0);
    }

    /// `0x7c2e70` on `VR_Anvil_Glow_01` (collision box z 1.47..5.65, header box top 5.59, scale
    /// 0.98): the cast starts at the box top + 0.1, under the centre + 4, and `mid` is the
    /// collision-box centre + 0.15, both above an origin that sits 3.5 yd under the centre.
    #[test]
    fn an_object_links_from_its_collision_box_centre() {
        let feet = Vec3::new(10.0, 20.0, -5.0);
        let t = GlobalTransform::from(
            Transform::from_translation(feet)
                .with_rotation(Quat::from_rotation_y(2.0))
                .with_scale(Vec3::splat(0.98)),
        );
        let anchor = Vec3::new(0.0, (1.47 + 5.65) * 0.5, 0.0);
        let link = |bbox| ObjectLink { anchor, bbox };
        let cast = object_link_cast(
            &t,
            &link([Vec3::new(-1.0, 1.45, -1.0), Vec3::new(1.0, 5.59, 1.0)]),
        );
        assert!(
            (cast.mid.y - (feet.y + 3.56 * 0.98 + 0.15)).abs() < 1e-4,
            "{}",
            cast.mid
        );
        assert!(
            (cast.probe.y - (feet.y + 5.59 * 0.98 + 0.1)).abs() < 1e-4,
            "{}",
            cast.probe
        );
        assert!((cast.probe.xz() - feet.xz()).length() < 1e-4);
        assert!((cast.at.y - (feet.y + 3.56 * 0.98)).abs() < 1e-4);
        assert!((cast.bbox.1.y - (feet.y + 5.59 * 0.98)).abs() < 1e-4);
        // A tall box: the cast starts the full 4 yd above the anchor.
        let cast = object_link_cast(
            &t,
            &link([Vec3::new(-1.0, 0.0, -1.0), Vec3::new(1.0, 20.0, 1.0)]),
        );
        assert!((cast.probe.y - (feet.y + 3.56 * 0.98 + 4.0)).abs() < 1e-4);
        // A degenerate box is a point at the origin (`0x780240`), which caps the cast there.
        let cast = object_link_cast(&t, &link([Vec3::ZERO; 2]));
        assert_eq!(cast.bbox, (feet, feet));
        assert!((cast.probe.y - (feet.y + 0.1)).abs() < 1e-4);
    }

    /// A GameObject is claimed on its first frame, before its model resolves; the link inputs that
    /// arrive with the model re-cast the claim, though the body has not moved.
    #[test]
    fn a_late_link_anchor_recasts_the_claim() {
        use bevy::ecs::system::RunSystemOnce;

        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        world.init_resource::<Assets<AdtTile>>();
        world.init_resource::<TerrainStreamer>();
        world.init_resource::<crate::interior::WmoResidency>();
        world.init_resource::<RoomLinkCursor>();
        let body = world
            .spawn((GlobalTransform::from_xyz(1.0, 2.0, 3.0), unit(None)))
            .id();
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();
        assert_eq!(world.get::<UnitWmoRoom>(body).unwrap().link, None);

        let link = Some(ObjectLink {
            anchor: Vec3::new(0.0, 3.5, 0.0),
            bbox: [Vec3::splat(-1.0), Vec3::splat(4.0)],
        });
        world.entity_mut(body).insert(unit(link));
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();
        assert_eq!(world.get::<UnitWmoRoom>(body).unwrap().link, link);
    }

    /// A body with the given GameObject link inputs, or a unit with none.
    fn unit(link: Option<ObjectLink>) -> crate::world_unit::WorldUnit {
        crate::world_unit::WorldUnit {
            wades: false,
            character_light: false,
            scale: 1.0,
            height: 1.0,
            bound: None,
            link,
            head_links: link.is_some(),
        }
    }

    /// A building of groups, each a 10 x 10 floor (WoW XY) at `z` under its MOGI box `[x, x+10] x
    /// [0, 10] x [z, z+10]`, linked by its interior faces.
    fn floors(groups: &[(f32, f32, u32)]) -> WmoModel {
        let mut model = bare_model();
        model.wmo_id = 1;
        model.root_bbox = Some(([-100.0; 3], [100.0; 3]));
        let tris: Vec<_> = groups
            .iter()
            .map(|&(x, z, _)| {
                vec![
                    [[x, 0.0, z], [x + 10.0, 0.0, z], [x + 10.0, 10.0, z]],
                    [[x, 0.0, z], [x + 10.0, 10.0, z], [x, 10.0, z]],
                ]
            })
            .collect();
        model.link_faces = benilla_assets::WmoLinkFaces::new(tris, vec![Vec::new(); groups.len()]);
        model.group_nav = groups
            .iter()
            .map(|&(x, z, flags)| benilla_assets::WmoGroupNav {
                flags,
                bbox_min: [x, 0.0, z],
                bbox_max: [x + 10.0, 10.0, z + 10.0],
                ref_start: 0,
                ref_count: 0,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            })
            .collect();
        model
    }

    /// A world with one building at the identity placement, its PVS bits as given.
    fn world_with(model: WmoModel, visible: Vec<bool>) -> (World, Entity) {
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        world.init_resource::<Assets<AdtTile>>();
        world.init_resource::<TerrainStreamer>();
        world.init_resource::<crate::interior::WmoResidency>();
        world.init_resource::<RoomLinkCursor>();
        let n = visible.len();
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: Affine3A::IDENTITY,
                name_set: 0,
                visible,
                interior_fog: vec![false; n],
                liquid_visited: vec![false; n],
                views: Vec::new(),
                flooded: vec![None; n],
            })
            .id();
        (world, building)
    }

    /// `0x7c2e70` → `0x7c2d30`: a GameObject straddling two interior rooms is linked into the one
    /// its cast hits and the other its box overlaps, never into an exterior group (`0x8`), a
    /// `0x410080` group or one its box misses; a unit at the same spot takes one room. The draw
    /// election (`0x793270`) then submits the object when either room is in the PVS.
    #[test]
    fn an_object_links_into_every_interior_room_its_box_overlaps() {
        use bevy::ecs::system::RunSystemOnce;

        // Rooms 0 and 1 meet at x = 0; 2 is exterior and 3 flagged `0x80`, their floors below and
        // their boxes around the object; 4 is an interior room 20 yd off.
        let model = floors(&[
            (-10.0, 0.0, 0),
            (0.0, 0.0, 0),
            (-10.0, -5.0, EXTERIOR),
            (-10.0, -5.0, 0x80),
            (20.0, 0.0, 0),
        ]);
        let (mut world, building) = world_with(model, vec![false, true, true, true, true]);
        // 1 yd inside room 0 on its floor; a 4 yd box reaches 1 yd into room 1.
        let at = GlobalTransform::from_translation(wow_to_bevy([-1.0, 5.0, 0.0]));
        let link = ObjectLink {
            anchor: Vec3::new(0.0, 1.0, 0.0),
            bbox: [Vec3::new(-2.0, 0.0, -2.0), Vec3::new(2.0, 2.0, 2.0)],
        };
        let object = world.spawn((at, unit(Some(link)))).id();
        let body = world.spawn((at, unit(None))).id();
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();

        let room = |g| {
            Some(WmoRoom {
                instance: building,
                group: g,
            })
        };
        let claim = world.get::<UnitWmoRoom>(object).unwrap().clone();
        assert_eq!(claim.room(), room(0), "the cast's hit");
        assert_eq!(claim.also_linked(), &[1], "and the room its box overlaps");
        let unit_claim = world.get::<UnitWmoRoom>(body).unwrap().clone();
        assert_eq!(unit_claim.room(), room(0));
        assert!(
            unit_claim.also_linked().is_empty(),
            "a unit links into one room"
        );
    }

    /// A unit made with the static flag `0x2000` (`0x743853`, `0x781ac6`) links as a GameObject does
    /// (`0x7c2fc4`), from half its height, and is linked again as it moves; one without the flag
    /// takes one room at either place.
    #[test]
    fn a_flagged_unit_links_into_every_room_its_box_overlaps_as_it_moves() {
        use bevy::ecs::system::RunSystemOnce;

        let model = floors(&[(-10.0, 0.0, 0), (0.0, 0.0, 0)]);
        let (mut world, _) = world_with(model, vec![true; 2]);
        let at = |x: f32| GlobalTransform::from_translation(wow_to_bevy([x, 5.0, 0.0]));
        let flagged = crate::world_unit::WorldUnit {
            head_links: false,
            ..unit(Some(ObjectLink {
                anchor: Vec3::Y * 0.5,
                bbox: [Vec3::new(-2.0, 0.0, -2.0), Vec3::new(2.0, 2.0, 2.0)],
            }))
        };
        let bodies = [flagged, unit(None)].map(|body| world.spawn((at(-1.0), body)).id());
        let rooms = |world: &mut World| {
            world
                .synced()
                .run_system_once(track_unit_interiors)
                .unwrap();
            bodies.map(|body| {
                let claim = world.get::<UnitWmoRoom>(body).unwrap();
                (claim.room().unwrap().group, claim.also_linked().to_vec())
            })
        };
        assert_eq!(rooms(&mut world), [(0, vec![1]), (0, vec![])]);
        for body in bodies {
            world.entity_mut(body).insert(at(5.0));
        }
        assert_eq!(rooms(&mut world), [(1, vec![]), (1, vec![])]);
        for body in bodies {
            world.entity_mut(body).insert(at(1.0));
        }
        assert_eq!(rooms(&mut world), [(1, vec![0]), (1, vec![])]);
    }

    /// A unit on a tram in a tunnel is linked to the tram's exterior group first and to the tunnel's
    /// room second (`0x7c2b39`-`0x7c2b5c`), the room that names it; a GameObject on it keeps the
    /// first link alone (`0x7c29ec`), no interior one, and links to every exterior group its box
    /// overlaps instead (`0x7c2f10`).
    #[test]
    fn a_body_on_a_moved_deck_is_linked_to_it_ahead_of_the_room_below() {
        use bevy::ecs::system::RunSystemOnce;

        let (mut world, tunnel) = world_with(floors(&[(-10.0, 0.0, 0)]), vec![true]);
        let decks = [
            (-10.0, 3.0, EXTERIOR),
            (0.0, 3.0, EXTERIOR),
            (-10.0, 3.0, 0x88),
        ];
        let handle = world.resource_mut::<Assets<WmoModel>>().add(floors(&decks));
        let tram = world.get::<WmoPortalInstance>(tunnel).unwrap();
        let tram = WmoPortalInstance {
            handle,
            world_from_local: tram.world_from_local,
            name_set: 0,
            visible: vec![true; 3],
            interior_fog: vec![false; 3],
            liquid_visited: vec![false; 3],
            views: Vec::new(),
            flooded: vec![None; 3],
        };
        let tram = world.spawn((tram, super::super::WmoMovedPlacement)).id();
        let at = GlobalTransform::from_translation(wow_to_bevy([-1.0, 5.0, 3.0]));
        let link = ObjectLink {
            anchor: Vec3::new(0.0, 1.0, 0.0),
            bbox: [Vec3::new(-2.0, 0.0, -2.0), Vec3::new(2.0, 2.0, 2.0)],
        };
        let object = world.spawn((at, unit(Some(link)))).id();
        let body = world.spawn((at, unit(None))).id();
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();

        let place = |instance, group| WmoRoom { instance, group };
        let claim = world.get::<UnitWmoRoom>(body).unwrap();
        assert_eq!(claim.room(), Some(place(tunnel, 0)));
        assert_eq!(claim.decks(), [place(tram, 0)]);
        let claim = world.get::<UnitWmoRoom>(object).unwrap();
        assert_eq!(claim.room(), None);
        assert_eq!(claim.decks(), [place(tram, 0), place(tram, 1)]);
    }

    /// A [`MapModel`] links as the entity bit `0x2000` says (`0x7c2fc4`): a missile or effect model
    /// into the one room under its own link point (`0x7c2a70`), a shard emitter into every room its
    /// box overlaps (`0x7c2e70`).
    #[test]
    fn a_map_model_links_by_its_own_point_and_room_rule() {
        use crate::scene_list::ModelReach;
        use bevy::ecs::system::RunSystemOnce;

        // Rooms 0 and 1 meet at x = 0; 2 is above room 0.
        let model = floors(&[(-10.0, 0.0, 0), (0.0, 0.0, 0), (-10.0, 20.0, 0)]);
        let (mut world, building) = world_with(model, vec![true; 3]);
        let at = GlobalTransform::from_translation(wow_to_bevy([-1.0, 5.0, 1.0]));
        let bounds = SceneBounds {
            bbox: [Vec3::splat(-2.0), Vec3::splat(2.0)],
            radius: 2.0,
        };
        let model = |link_point, all_rooms| MapModel {
            reach: ModelReach::Any,
            link_point,
            all_rooms,
        };
        let missile = world.spawn((at, bounds, model(Vec3::ZERO, false))).id();
        let raised = world.spawn((at, bounds, model(Vec3::Y * 20.0, false))).id();
        let emitter = world.spawn((at, bounds, model(Vec3::ZERO, true))).id();
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();
        let claim = |e| world.get::<UnitWmoRoom>(e).unwrap().clone();
        let room = |group| {
            Some(WmoRoom {
                instance: building,
                group,
            })
        };
        assert_eq!(claim(missile).room(), room(0));
        assert!(claim(missile).also_linked().is_empty(), "one room");
        assert_eq!(
            claim(raised).room(),
            room(2),
            "from the point, not the origin"
        );
        assert_eq!(claim(emitter).room(), room(0));
        assert_eq!(
            claim(emitter).also_linked(),
            &[1],
            "and the room it overlaps"
        );
    }

    /// `0x7c2d30` tests the object's box against the building's MOHD box first, and its world box
    /// re-boxed in the placement's frame (`0x7c2d30` boxes the world box again).
    #[test]
    fn overlap_links_need_the_building_box_and_take_the_placement_frame() {
        let mut model = floors(&[(-10.0, 0.0, 0), (0.0, 0.0, 0)]);
        let local = Affine3A::IDENTITY;
        let near = (wow_to_bevy([-3.0, 4.0, 0.0]), wow_to_bevy([1.0, 6.0, 2.0]));
        let (a, b) = near;
        let near = (a.min(b), a.max(b));
        assert_eq!(overlapping_groups(&model, &local, near, 0), vec![1]);
        // A touching face counts (`0x78f370` is inclusive).
        let (a, b) = (wow_to_bevy([-3.0, 4.0, 0.0]), wow_to_bevy([0.0, 6.0, 2.0]));
        assert_eq!(
            overlapping_groups(&model, &local, (a.min(b), a.max(b)), 0),
            vec![1]
        );
        // Turned 90 degrees, room 1 lies along the world's other axis.
        let turned = Affine3A::from_rotation_y(std::f32::consts::FRAC_PI_2).inverse();
        let (a, b) = (wow_to_bevy([-3.0, 4.0, 0.0]), wow_to_bevy([-1.0, 6.0, 2.0]));
        let world_box = (a.min(b), a.max(b));
        assert_eq!(
            overlapping_groups(&model, &local, world_box, 0),
            Vec::<u16>::new()
        );
        assert_eq!(overlapping_groups(&model, &turned, world_box, 0), vec![1]);
        // Outside the MOHD box nothing links.
        model.root_bbox = Some(([-10.0, 0.0, 5.0], [10.0, 10.0, 10.0]));
        assert!(overlapping_groups(&model, &local, near, 0).is_empty());
    }

    /// `0x7370d0`: a unit links from half its collision height through its model matrix, so a box
    /// that holds its feet but not its middle does not take it; a smaller or scaled-down body's
    /// middle falls inside.
    #[test]
    fn a_unit_links_from_half_its_collision_height() {
        use bevy::ecs::system::RunSystemOnce;

        let mut model = floors(&[(-10.0, 0.0, 0)]);
        model.group_nav[0].bbox_max[2] = 0.5;
        let (mut world, building) = world_with(model, vec![true]);
        let at = Transform::from_translation(wow_to_bevy([-5.0, 5.0, 0.0]));
        let body = |height: f32| crate::world_unit::WorldUnit {
            height,
            ..unit(None)
        };
        let tall = world.spawn((GlobalTransform::from(at), body(2.0))).id();
        let short = world.spawn((GlobalTransform::from(at), body(0.6))).id();
        let scaled = world
            .spawn((
                GlobalTransform::from(at.with_scale(Vec3::splat(0.5))),
                body(1.2),
            ))
            .id();
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();
        let room = |e| world.get::<UnitWmoRoom>(e).unwrap().room();
        let inside = Some(WmoRoom {
            instance: building,
            group: 0,
        });
        assert_ne!(room(tall), inside, "the middle is above the box");
        assert_eq!(room(short), inside);
        assert_eq!(room(scaled), inside, "the matrix scales the point");
    }

    /// `0x7c2a70` hands `0x7c28f0` one buffer, the position + 0.1 yd (`0x9e3004`), as both the
    /// downward cast's start and the point its box test reads (`0x7c26a1`): an interior group
    /// whose box tops out between the half-height point and the probe is not admitted, and one
    /// whose box bottom starts between them is.
    #[test]
    fn a_unit_link_tests_its_group_box_at_the_probe() {
        use bevy::ecs::system::RunSystemOnce;

        // Body height 2.0 at z 0: half-height point z 1.0, probe z 1.1.
        let claims = |floor_z: f32, min_z: f32, max_z: f32| -> bool {
            let mut model = floors(&[(-10.0, floor_z, 0)]);
            model.group_nav[0].bbox_min[2] = min_z;
            model.group_nav[0].bbox_max[2] = max_z;
            let (mut world, _) = world_with(model, vec![true]);
            let at = Transform::from_translation(wow_to_bevy([-5.0, 5.0, 0.0]));
            let body = world
                .spawn((
                    GlobalTransform::from(at),
                    crate::world_unit::WorldUnit {
                        height: 2.0,
                        ..unit(None)
                    },
                ))
                .id();
            world
                .synced()
                .run_system_once(track_unit_interiors)
                .unwrap();
            world.get::<UnitWmoRoom>(body).unwrap().room().is_some()
        };
        assert!(
            !claims(0.0, 0.0, 1.05),
            "box top between the point and the probe: the probe is outside"
        );
        assert!(
            claims(1.05, 1.05, 11.05),
            "box bottom between the point and the probe: the probe is inside"
        );
        assert!(claims(0.0, 0.0, 1.1), "the probe on the box top counts");
    }

    /// `0x7c28f0` at `0x7c29a0`-`0x7c29db` overwrites the unit's shared buffer with the entity
    /// position: the upward retry tests the box at the origin (the half-height point), not the
    /// probe 0.1 yd above it.
    #[test]
    fn a_unit_retry_tests_its_group_box_at_the_origin() {
        use bevy::ecs::system::RunSystemOnce;

        // A room floored 3 yd above the body, its box topping out at 1.05: the half-height point
        // 1.0 is inside, the probe 1.1 is outside, and the down cast hits nothing.
        let mut model = floors(&[(-10.0, 3.0, 0)]);
        model.group_nav[0].bbox_min[2] = 0.0;
        model.group_nav[0].bbox_max[2] = 1.05;
        let (mut world, building) = world_with(model, vec![true]);
        let at = Transform::from_translation(wow_to_bevy([-5.0, 5.0, 0.0]));
        let body = world
            .spawn((
                GlobalTransform::from(at),
                crate::world_unit::WorldUnit {
                    height: 2.0,
                    ..unit(None)
                },
            ))
            .id();
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();
        assert_eq!(
            world.get::<UnitWmoRoom>(body).unwrap().room(),
            Some(WmoRoom {
                instance: building,
                group: 0
            })
        );
    }

    /// `0x7c2e70` gives `0x7c28f0` three separate buffers: a GameObject's downward cast starts at
    /// its probe and tests its box at anchor + 0.15, so a group boxing that point but not the
    /// higher probe still links; the probe stays the cast's start.
    #[test]
    fn an_object_link_tests_its_group_box_at_the_anchor_offset() {
        use bevy::ecs::system::RunSystemOnce;

        // The anchor 1.0 above the feet puts the box point at 1.15; the probe caps at the box top
        // + 0.1 = 2.1. The group's box tops out at 1.5, between the two.
        let mut model = floors(&[(-10.0, 0.0, 0)]);
        model.group_nav[0].bbox_max[2] = 1.5;
        let (mut world, building) = world_with(model, vec![true]);
        let at = GlobalTransform::from_translation(wow_to_bevy([-5.0, 5.0, 0.0]));
        let object = world
            .spawn((
                at,
                unit(Some(ObjectLink {
                    anchor: Vec3::new(0.0, 1.0, 0.0),
                    bbox: [Vec3::new(-0.5, 0.0, -0.5), Vec3::new(0.5, 2.0, 0.5)],
                })),
            ))
            .id();
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();
        assert_eq!(
            world.get::<UnitWmoRoom>(object).unwrap().room(),
            Some(WmoRoom {
                instance: building,
                group: 0
            })
        );
    }

    /// The upward cast through the real ray: a body under a floor with nothing below it links into
    /// the room above, as an object, and as a unit.
    #[test]
    fn a_body_under_a_floor_with_nothing_below_links_into_the_room_above() {
        use bevy::ecs::system::RunSystemOnce;

        // One interior room whose floor is 3 yd above the bodies; its box reaches down to them.
        let mut model = floors(&[(-10.0, 3.0, 0)]);
        model.group_nav[0].bbox_min[2] = -2.0;
        let (mut world, building) = world_with(model, vec![true]);
        let at = GlobalTransform::from_translation(wow_to_bevy([-5.0, 5.0, 0.0]));
        let object = world
            .spawn((
                at,
                unit(Some(ObjectLink {
                    anchor: Vec3::new(0.0, 0.5, 0.0),
                    bbox: [Vec3::splat(-0.5), Vec3::splat(1.0)],
                })),
            ))
            .id();
        let body = world.spawn((at, unit(None))).id();
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();
        let room = Some(WmoRoom {
            instance: building,
            group: 0,
        });
        assert_eq!(world.get::<UnitWmoRoom>(object).unwrap().room(), room);
        assert_eq!(world.get::<UnitWmoRoom>(body).unwrap().room(), room);
    }

    /// The group entity link list order (`0x7c1ff0`): `0x7c2f80` relinks a move past `0x780240`'s threshold onto the tail, a smaller move stays put.
    #[test]
    fn a_moved_unit_relinks_to_the_tail_of_the_group_list() {
        use bevy::ecs::system::RunSystemOnce;

        let model = floors(&[(-10.0, 0.0, 0)]);
        let (mut world, _building) = world_with(model, vec![true]);
        let at = GlobalTransform::from_translation(wow_to_bevy([-5.0, 5.0, 0.0]));
        let unit_one = world.spawn((at, unit(None))).id();
        let unit_two = world.spawn((at, unit(None))).id();
        let object = world.spawn((at, unit(None))).id();
        world
            .entity_mut(object)
            .get_mut::<crate::world_unit::WorldUnit>()
            .unwrap()
            .head_links = true;
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();
        let order = |world: &World, e: Entity| world.get::<UnitWmoRoom>(e).unwrap().link_order();
        let (one, two, head) = (
            order(&world, unit_one),
            order(&world, unit_two),
            order(&world, object),
        );
        assert!(head < one && one < two, "the head-linked GO and tail order");

        // A move below the 0.001 yd position threshold (`0x780240`): no relink.
        let nudge = wow_to_bevy([-5.0 + 0.0005, 5.0, 0.0]);
        *world.get_mut::<GlobalTransform>(unit_one).unwrap() =
            GlobalTransform::from_translation(nudge);
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();
        assert_eq!(order(&world, unit_one), one, "below the threshold");
        // Past the threshold: `0x7c2f80` relinks it onto the tail.
        let moved = wow_to_bevy([-5.0 + 0.01, 5.0, 0.0]);
        *world.get_mut::<GlobalTransform>(unit_one).unwrap() =
            GlobalTransform::from_translation(moved);
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();
        assert!(
            order(&world, unit_one) > two,
            "a move past the threshold puts the unit at the tail"
        );
    }

    /// A generation or link-change resample with no move past `0x780240`'s threshold keeps the group link key (`0x7c2f80` relinks only on a move).
    #[test]
    fn a_resample_with_no_move_keeps_the_units_link_order_in_the_room_lane() {
        use bevy::ecs::system::RunSystemOnce;

        let model = floors(&[(-10.0, 0.0, 0)]);
        let (mut world, building) = world_with(model, vec![true]);
        let at = GlobalTransform::from_translation(wow_to_bevy([-5.0, 5.0, 0.0]));
        let one = world.spawn((at, unit(None))).id();
        let two = world.spawn((at, unit(None))).id();
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();
        let order = |world: &World, e: Entity| world.get::<UnitWmoRoom>(e).unwrap().link_order();
        let first = order(&world, one);
        assert!(
            first < order(&world, two),
            "the first unit is ahead on the tail"
        );

        // A late link re-casts the claim without moving the body: no relink.
        let link = Some(ObjectLink {
            anchor: Vec3::ZERO,
            bbox: [Vec3::splat(-0.5), Vec3::splat(0.5)],
        });
        world.entity_mut(one).insert(unit(link));
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();
        assert_eq!(
            order(&world, one),
            first,
            "a link change with no move keeps the link key"
        );
        assert!(order(&world, one) < order(&world, two));

        // A building streaming in bumps the residency generation: a resample, not a relink.
        let handle = world
            .get::<WmoPortalInstance>(building)
            .unwrap()
            .handle
            .id();
        world
            .resource_mut::<crate::interior::WmoResidency>()
            .update([handle]);
        world
            .synced()
            .run_system_once(track_unit_interiors)
            .unwrap();
        assert_eq!(
            order(&world, one),
            first,
            "a generation resample with no move keeps the link key"
        );
        assert!(order(&world, one) < order(&world, two));
    }
}
