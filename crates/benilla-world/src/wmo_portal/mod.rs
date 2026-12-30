//! WMO portal culling: each frame, which of a building's groups are reachable through portals from
//! the camera's current group.
//!
//! The 1.12 client's recursion floods the portal graph from the camera's group with a screen rect
//! as its frustum: per portal it tests that the camera is on the front side, projects the portal to
//! a screen rect, intersects that with the carried rect and recurses with the result, ending a
//! branch when the rect collapses. That is why the Stormwind cathedral culls from the Trade
//! District but draws from the gates.
//!
//! From inside, exterior shells draw only through deferred windows, doorways the flood reached onto
//! a `0x10008` destination — an exterior (`0x8`) or callback-pass (`0x10000`) group (none skips
//! the pass): per window, every `0x8` group inside a frustum clipped to that doorway becomes a
//! flood root, carrying its rect on.
//!
//! This module computes each group's visible bit ([`WmoPortalInstance::visible`]); the one
//! `Visibility` authority, `crate::model_render`'s `apply_model_visibility`, ANDs it with the rest.
//! The seed is the down-ray in [`seed`]. The epsilons here (the side test at exactly `0.0`, rect
//! collapse `0.001`, the `w`-clamp pair, the `0.1` near-parallel snap) are the client's own: do
//! not loosen them into tolerances.

use std::sync::Arc;

mod fog;
mod interior;
mod objects;
mod probe;
mod seed;

use fog::select_wmo_fog;
pub use fog::{CameraWmoFog, WmoFogTarget};
#[cfg(test)]
pub(crate) use interior::SyncedLinks;
#[cfg(test)]
pub(crate) use interior::{clear_link_cast_memo, link_casts_run, LinkCastMemo};
pub(crate) use interior::{column_in_collision_bounds, WmoAreas, POSITION_PROBE_LIFT};
pub use interior::{
    indoor_verdict_among, indoor_verdict_at, indoors_at, terrain_z_local, verdict_buildings,
    verdict_buildings_stamped, IndoorVerdict, LightAttach, VerdictBuilding, WmoFootprint,
};
pub use interior::{mirror_link_defs, MirroredLinkDef};
use interior::{track_area_wmo, track_current_interior, track_unit_interiors};
pub use interior::{
    CurrentAreaInterior, CurrentAreaWmo, CurrentWmoGroup, PlayerWmoRoom, UnitWmoRoom,
    WmoInteriorKeys,
};
pub(crate) use interior::{LinkCast, LinkClaim, LinkClaims, LinkPlacements, LinkPose};
pub use objects::WmoObject;
pub(crate) use objects::{place_wmo_objects, pool_wmo_objects};
use probe::TraceLog;
pub use probe::WmoCullProbe;
pub(crate) use seed::down_ray_claim;
pub use seed::{down_ray_seeds, floor_z_at, DownRaySeeds};
use seed::{viewer_hit, ViewerHit};

use crate::occlusion::{OcclusionFrame, OcclusionQueries, OcclusionVolumes};
use crate::terrain_stream::{terrain_height_under, TerrainStreamer};
use crate::view::{ViewDistance, WorldCamera};
use crate::world_map::CurrentMap;
use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_assets::{AdtTile, WmoGroupNav, WmoModel, WmoPortalInfo};
use benilla_movement::portal::holds as outline_holds;
use bevy::camera::primitives::{Aabb, Frustum};
use bevy::camera::Projection;
use bevy::ecs::system::SystemParam;
use bevy::math::{Affine3A, Vec4};
use bevy::prelude::*;

/// MOGP EXTERIOR, an outdoor group: it seeds the outside leg, and a portal onto one opens a window.
pub(crate) const EXTERIOR: u32 = 0x8;

/// MOGP EXTERIOR_LIT, an interior-graph group lit as outdoors: the unit light classify takes the
/// exterior leg on `MOGI & 0x48`, the zone-text bit on `0x8` alone. Stormwind's streets (115 of 306
/// groups) and Orgrimmar's valleys are `0x40` without `0x8`.
const EXTERIOR_LIT: u32 = 0x40;

/// MOGP bits the object link cast skips (`0x7c2664`): a group flagged `0x410080` takes no link.
const LINK_GROUP_SKIP: u32 = 0x0041_0080;

/// Eye-on-portal-plane band (yd): an eye this close to a portal's plane and inside its polygon gets
/// the full-screen rect (`|d| <= 0.01`). The side test still runs: the recorded skip flag is dead
/// code.
const ON_PLANE_EPS: f32 = 0.01;
/// The `|w|` band below which a clip-space vertex's `w` is substituted before the divide (`0.001`,
/// strict `<`).
const W_CLAMP_BAND: f32 = 0.001;
/// The substituted `w`, positive whatever the vertex's sign (the `1e-5` immediate `0x3727c5ac`); a
/// vertex with `w <= -0.001` divides by its real negative `w`.
const W_CLAMP_SUB: f32 = 1.0e-5;
/// Minimum NDC extent of a narrowed rect (`0.001`); a collapse kills the branch.
const RECT_EPS: f32 = 0.001;
/// Nearest-crossing accept eps for the portal leg, in yards: a portal crossing this close below
/// the nearest face hit still wins, so a floor-hole portal flips the room. The room search
/// (`0x7d59b0`) compares hit fractions of the 1760 yd ray (`portal - face < 0.0001`), so the
/// window is `1e-4` of [`MAX_FLOOR_DROP`], 0.176 yd.
const NEAREST_TIE_EPS: f32 = 1.0e-4 * MAX_FLOOR_DROP;
/// MOGI/MOGP `0x10000`, the callback-pass group: drawn in a third pass against the full camera
/// frustum, gated on nothing, and skipped by Pass 2. Both passes read MOGI; [`WmoGroupNav::flags`]
/// is MOGP, which differs only by `0x1|0x4|0x200|0x800|0x1000` in all 5219 shipped groups, so the
/// two agree here and on [`EXTERIOR`]. 24 groups carry it: 14 in `stormwind.wmo`, 6 in Dire Maul
/// and the 4 Razorfen enclosing shells.
const CALLBACK_PASS: u32 = 0x10000;
/// Destination flags whose portal ref stamps the portal record (`0x7ac3c0`-`0x7ac3d8`, `0x7a8f3b`) and merges into the frustum rect only on `0x10008` (`0x7a9069`-`0x7a9072`).
const EXTERIOR_VIEW: u32 = 0x50148;
/// Destination flags that merge the portal view and end the recursion: exterior `0x8` or callback-pass `0x10000` (`0x7ac3ce`, `0x7ac3ea`).
const NO_RECURSE: u32 = 0x10008;
/// A viewer's group with any of these sees the outdoors itself: the locate opens a full-screen
/// view for it (`0x795d40`).
const OPEN_VIEW: u32 = 0x40140;
/// Destination flags an exterior walk records no doorway view for: an outdoor-lit group (`0x40`,
/// `0x100`), which draws under the sky itself (`0x7ac416`).
const OPEN_LIT: u32 = 0x140;
/// The most vertices of a portal the occlusion test and its views read (`0x7a85e0`).
const PORTAL_VERTS: usize = 12;
/// How far past its plane, away from the eye, a portal's view is taken (`0x7a8f20`, `0x7a9200`).
const VIEW_OFFSET: f32 = 0.01;
/// The client's deferred-window worklist holds a fixed 16 records with no bound check. Shipped data
/// never nears it, so a flood past it is flagged as our bug.
const WORKLIST_CAP: usize = 16;
/// Recursion depth cap, the client's own: the counter is seeded from 10 at every depth-0 entry, so
/// each Pass-2 root gets ten fresh hops. A cycle backstop, not a visibility term.
const DEPTH_CAP: u32 = 10;
/// Hard cap on flood iterations, a runaway-graph backstop; real WMOs settle far below it.
const MAX_ITERS: u32 = 1 << 16;

/// An NDC rectangle `[min_x, min_y, max_x, max_y]`, the screen frustum the flood carries.
pub(crate) type Rect = [f32; 4];
const FULL_SCREEN: Rect = [-1.0, -1.0, 1.0, 1.0];
/// [`FULL_SCREEN`] in the render's `[0, 1]` coordinates.
pub(crate) const FULL_VIEW: Rect = [0.0, 0.0, 1.0, 1.0];

/// An NDC rect in the render's `[0, 1]` coordinates.
fn view_of(rect: Rect) -> Rect {
    rect.map(|v| (v + 1.0) * 0.5)
}

/// The deferred exterior-window worklist: the doorways the outdoor world may draw through this
/// frame, as NDC rects. The client's list, which the scene driver copies and walks once per window,
/// the frustum narrowed to it; that walk is the only exterior producer, so no window means no
/// exterior content.
#[derive(Resource, Default, Clone, PartialEq, Debug)]
pub enum ExteriorWindows {
    /// The driver's outside leg: no containing WMO, the whole frustum is the window.
    #[default]
    Unrestricted,
    /// The camera is inside: exterior content draws only where it survives one of these, and an
    /// empty list, the sealed room, draws none.
    Windows(Vec<Rect>),
}

/// The sort-table cull's portal view (`0x00adf58c`): whether the viewer stands inside a WMO group
/// (`0x00cd87a4`), the farthest distance (`0x00adf59c`) of the exterior-destination portal views
/// its walk reached and the union of their screen rects in the render's `[0,1]` coordinates.
/// Outdoors the depth is 0 (`0x0079aaf3`) and the rect is full screen (`0x0079aae3`-`0x0079ab17`).
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub struct SortPortalView {
    pub inside: bool,
    pub view_depth: f32,
    /// `[min_x, min_y, max_x, max_y]` in `[0, 1]` screen coordinates (`0x00adf58c`).
    pub rect: [f32; 4],
}

impl Default for SortPortalView {
    fn default() -> Self {
        Self {
            inside: false,
            view_depth: 0.0,
            rect: [0.0, 0.0, 1.0, 1.0],
        }
    }
}

impl SortPortalView {
    /// Whether the sort-table cull runs: outdoors, or indoors with a portal view (`0x0079aa42`
    /// clears the table when the depth is negative).
    pub fn cull_runs(&self) -> bool {
        !self.inside || self.view_depth >= 0.0
    }

    /// The rect in NDC while it narrows the cull; `None` outdoors, with no portal view, or
    /// collapsed to no area.
    pub(crate) fn narrowed(&self) -> Option<Rect> {
        let [x0, y0, x1, y1] = self.rect;
        (self.inside && self.cull_runs() && x1 > x0 && y1 > y0)
            .then(|| [x0, y0, x1, y1].map(|v| v * 2.0 - 1.0))
    }
}

/// The scene render's exterior portal views and its world rect (`0xadf570`), left by the viewer's
/// walk: what the sky is drawn through.
///
/// The render draws the portal lists and the sky only with a world rect (`0x79ac3f`-`0x79ac4c`),
/// so a sealed room has neither. The world rect also scissors the sky (`0x7f09b0`), which needs no
/// scissor here: what lies outside it lies outside every exterior view and is covered.
#[derive(Resource, Clone, PartialEq, Debug)]
pub struct ScenePortalViews {
    /// The union of the exterior portal views in `[0, 1]` screen coordinates; `None` with none
    /// (the negative depth of `0x79ac3f`). Outdoors the full screen (`0x79aae3`-`0x79ab17`).
    pub world: Option<Rect>,
    /// The exterior portal views (`0x795d00`), in `[0, 1]`: the render covers what lies outside
    /// them all with the room's fog.
    pub exterior: Vec<Rect>,
}

impl Default for ScenePortalViews {
    fn default() -> Self {
        Self {
            world: Some(FULL_VIEW),
            exterior: Vec::new(),
        }
    }
}

impl ScenePortalViews {
    /// Whether the frame draws the sky and the portal lists.
    pub fn sky(&self) -> bool {
        self.world.is_some()
    }

    /// The viewer's walk's views: with none the world rect stays unset.
    fn inside(views: impl IntoIterator<Item = Rect>) -> Self {
        let exterior: Vec<Rect> = views.into_iter().collect();
        // `0x790ab0`, once a view.
        let world = exterior.iter().copied().reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        });
        Self { world, exterior }
    }
}

/// The doorways a placement's exterior walks look in through (`0x795d20`), each covered with the
/// scene's fog so the sky never shows through the building.
#[derive(Component, Clone, PartialEq, Debug, Default)]
pub struct ExteriorDoorways(pub Vec<Doorway>);

/// One doorway seen from outside.
#[derive(Clone, PartialEq, Debug)]
pub struct Doorway {
    /// The exterior group whose walk saw it, a walk only when that group is culled in.
    pub root: u16,
    /// Its polygon clipped to the screen, convex, in NDC.
    pub verts: Vec<[f32; 2]>,
}

/// Tag on every portal-culled WMO piece (a group submesh, a group's MLIQ surface, a MODD prop): its
/// placement instance and the absolute groups that can draw it. Geometry and liquid belong to one
/// group; a prop can be named by many, as the reference admits a prop from any visited group whose
/// MODR names it. Built once per group or prop at spawn.
#[derive(Component, Clone)]
pub struct WmoGroupVis {
    pub(crate) instance: Entity,
    pub(crate) groups: Arc<[u16]>,
}

impl WmoGroupVis {
    /// Drawn iff any referencing group is in this frame's PVS; an index past the visible set reads
    /// visible, so a lookup miss never blanks a building.
    pub fn drawn_by(&self, inst: &WmoPortalInstance) -> bool {
        self.groups
            .iter()
            .any(|&g| inst.visible.get(g as usize).copied().unwrap_or(true))
    }

    /// Takes the building's MFOG triple iff any naming group does
    /// ([`WmoPortalInstance::interior_fog`]). A miss reads false, unlike `drawn_by`: a missing bit
    /// must not paint a room's fog onto the open world.
    pub fn interior_fogged_by(&self, inst: &WmoPortalInstance) -> bool {
        self.groups.iter().any(|&g| inst.fogs_group(g))
    }
}

/// One placed WMO's portal-cull state, spawned with its geometry and despawned with the placement;
/// a GameObject's is on its own entity ([`WmoObject`]).
#[derive(Component)]
#[require(ExteriorDoorways)]
pub struct WmoPortalInstance {
    /// The building asset (portal graph and per-group nav).
    pub handle: Handle<WmoModel>,
    /// Placement transform, Bevy model→world: a WoW-space portal vertex reaches world as
    /// `world_from_local * wow_to_bevy(v)`, the path the rendered geometry takes.
    pub world_from_local: Affine3A,
    /// The placement's `MODF.nameSet`, the `WMOAreaTable.NameSetID` variant (one abbey model
    /// serves Northshire and Tyr's Hand by name set).
    pub name_set: u16,
    /// Per-group PVS bit this frame, by absolute group index; seeded all-true, which a portal-less
    /// prop keeps.
    pub visible: Vec<bool>,
    /// Per-group interior-fog gate this frame (see [`GroupPvs`]): `true` draws the group and its
    /// doodads with the building's MFOG triple, `false` with the scene fog. Seeded all-false, which
    /// a portal-less prop keeps.
    pub interior_fog: Vec<bool>,
    /// Per-group ever-visited latch: once the flood visits a group, its MLIQ surface draws for the
    /// rest of the placement's residency, whatever this frame's PVS. Latched by
    /// [`compute_wmo_pvs`]; starts all-false.
    pub liquid_visited: Vec<bool>,
    /// Per-group whole-group submersion from MOGP `groupLiquid`: `Some(kind)` means anywhere in the
    /// group is under liquid, at every z. Baked at spawn; empty on a placement spawned before its
    /// model resolved.
    pub flooded: Vec<Option<benilla_formats::LiquidKind>>,
    /// Each view the portal walk carried into a group this frame, in visit order: the
    /// portal-clipped frustum chain the room walk tests a group's objects against (`0x793270`,
    /// followed through `[edi+0xf8]` at `0x7932fb`). Empty until a flood narrows the building.
    pub views: Vec<RoomView>,
}

/// One view the portal walk carried into a group.
#[derive(Clone, Copy, Debug)]
pub struct RoomView {
    /// The absolute index of the group visited.
    pub group: u16,
    /// The exterior group whose walk came here (`0x79a160` -> `0x7b3a10` -> `0x7ad350`), a visit
    /// only when that group is culled in; `None` for the walk from the viewer's own groups.
    pub root: Option<u16>,
    /// The view, clipped to the portals behind it.
    pub frustum: Frustum,
}

impl WmoPortalInstance {
    /// The bit for one group, the grain every consumer asks at: a WMO piece ORs it over its groups,
    /// a unit asks it of the room its light node attached to. A group past the set reads false.
    pub fn fogs_group(&self, group: u16) -> bool {
        self.interior_fog
            .get(group as usize)
            .copied()
            .unwrap_or(false)
    }
}

/// A WMO placement's MODF unique id, or the one its GameObject's def counted down to, on its
/// [`WmoPortalInstance`] entity: the key the facet map holds the placement by.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct WmoPlacementId(pub u32);

/// A WMO placement's place in the map object defs' prepare order (`0x7bf120` tail-links defs at `0x7bf1a5`, `0x7b6110` walks them at `0x7b6135`; `0x792ad0` at `0x7b6412` tail-links exterior groups into buckets).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WmoPlacementOrder(pub u32);

/// A WMO placement a transform update has placed (def flag `0x400`, set by `0x7b64f0` from
/// `0x7b66e0` and `0x7b67b0`): a lift, a ship or a trapdoor, never a map placement. The viewer's
/// locate keeps it a slot of its own (`0x7d59b0`), and its exterior groups wait on a list of their
/// own for the render to bucket or cull (`0x792ad0`, `0x792bd0`, `0x799f80`). Touched when the
/// placement moves.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WmoMovedPlacement;

/// One WMO room: a placement's instance entity and an absolute group index in it, the client's
/// containing placed map object for the camera, with the group its containing-group set carries. It
/// is also the liquid query's scope key: a liquid footprint has no floor, so an unowned pool would
/// claim every position under it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WmoRoom {
    /// The placement's [`WmoPortalInstance`] entity.
    pub instance: Entity,
    /// Absolute group index within the building.
    pub group: u16,
}

/// The camera's interior claim this frame: `None` over the open world or an EXTERIOR (`0x8`)
/// group's floor, while an EXTERIOR_LIT-only porch still claims (the writer rejects on `0x8`
/// alone). Written by [`compute_wmo_pvs`] from the flood's own seed; the reference's environment
/// probe picks the WMO group's MLIQ over the ADT liquid on it.
#[derive(Resource, Default, Clone, Copy, PartialEq)]
pub struct CameraInteriorClaim(pub Option<InteriorClaim>);

/// See [`CameraInteriorClaim`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct InteriorClaim {
    /// The room the camera eye is in: the placement and its current group.
    pub room: WmoRoom,
    /// A group with any of `0x148` is in the placement's PVS: the weather flag, so rain shows
    /// through a doorway the camera can see.
    pub(crate) exterior_visible: bool,
    /// The moved placement ([`WmoMovedPlacement`]) the eye is in as well (`0xcd87a0`), whose rooms
    /// the render walks ahead of this one's (`0x79a99e`).
    pub moved: Option<Entity>,
}

/// Ordering handle so the `Visibility` authority runs after this frame's PVS.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WmoPvsSet;

/// Registers the per-frame PVS compute; the apply side is `crate::model_render`'s.
pub struct WmoPortalPlugin;

impl Plugin for WmoPortalPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Startup,
            interior::load_wmo_areas.after(benilla_assets::AssetSet::Open),
        )
        .init_resource::<PlayerWmoRoom>()
        .init_resource::<CurrentAreaInterior>()
        .init_resource::<CurrentWmoGroup>()
        .init_resource::<CurrentAreaWmo>()
        .init_resource::<CameraWmoFog>()
        .init_resource::<CameraInteriorClaim>()
        .init_resource::<interior::RoomLinkCursor>()
        .init_resource::<interior::LinkCastMemo>()
        .init_resource::<ExteriorWindows>()
        .init_resource::<SortPortalView>()
        .init_resource::<ScenePortalViews>()
        .init_resource::<OcclusionQueries>()
        .init_resource::<WmoCullProbe>()
        // In `First`: a building spawned mid-frame casts through its untransformed bounds until
        // the next frame stamps it.
        .add_systems(First, interior::stamp_wmo_footprints)
        .add_systems(First, interior::clear_link_cast_memo)
        .add_systems(
            Update,
            (
                // The viewer's locate (`0x795d40` at `0x783381`) claims the groups in the world's
                // update; the portal flood runs from them in the scene render (`0x79a260` at
                // `0x79ab2a`).
                (track_current_interior, track_area_wmo, track_unit_interiors),
                compute_wmo_pvs,
            )
                .chain()
                .in_set(WmoPvsSet)
                // On this frame's camera pose: the flood, the claim and the windows key on the eye
                // and decide what the frame may draw.
                .after(crate::view::CameraPoseSet),
        );
    }
}

/// Max drop (yd) for the current-group down-ray, the client's ray length: a floor further below
/// is not the room you are in.
const MAX_FLOOR_DROP: f32 = 1760.0;

/// `WOW_CULLDUMP=<path>`, read once.
fn cull_dump_path() -> &'static Option<std::path::PathBuf> {
    static ENV_DUMP: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    ENV_DUMP.get_or_init(|| std::env::var_os("WOW_CULLDUMP").map(std::path::PathBuf::from))
}

/// Whether a placement of `model` needs the per-frame flood: it has a portal graph, or a group
/// the outside leg would not seed. The scene takes a group from outside only under `0x10008`
/// (`0x792ad0`), so a portal-less model's interior group draws only while the camera's down-ray
/// stands in it (`0x795d40`): the `ND_WinterOrc_Wall` core, a `0x2000` slab lit near-black inside
/// the `0x8` shell. A model of outside groups alone keeps every group drawn without the walk.
pub fn floods(model: &WmoModel) -> bool {
    let has_portals = !model.portal_refs.is_empty() && !model.portal_infos.is_empty();
    has_portals
        || model
            .group_nav
            .iter()
            .any(|g| g.flags & (EXTERIOR | CALLBACK_PASS) == 0)
}

/// The placements the eye stands in, by the viewer's locate (`0x7d59b0`): each with its portal
/// walk's seeds.
#[derive(Clone, Copy, Default, PartialEq)]
struct ViewerPlacements {
    /// The viewer's placement (`0xcd87a4`), a moved one when no map placement holds the eye.
    viewer: Option<(Entity, DownRaySeeds)>,
    /// The moved placement beside it (`0xcd87a0`).
    moved: Option<(Entity, DownRaySeeds)>,
}

impl ViewerPlacements {
    /// Picks each slot's nearest crossing, an exterior group's leaving its slot empty. `hits` are
    /// each placement's own nearest and whether it is a moved one, in the defs' prepare order.
    fn of(hits: &[(Entity, bool, ViewerHit)]) -> Self {
        let slot = |moved: bool| {
            let mut nearest: Option<&(Entity, bool, ViewerHit)> = None;
            for hit in hits.iter().filter(|h| h.1 == moved) {
                if hit.2.takes(nearest.map(|n| n.2.depth)) {
                    nearest = Some(hit);
                }
            }
            nearest.filter(|n| !n.2.exterior).map(|n| (n.0, n.2.seeds))
        };
        match (slot(false), slot(true)) {
            (None, moved) => Self {
                viewer: moved,
                moved: None,
            },
            (viewer, moved) => Self { viewer, moved },
        }
    }

    /// The placement's own walk's seeds, none for one the eye is outside of.
    fn seeds(&self, placement: Entity) -> DownRaySeeds {
        [self.viewer, self.moved]
            .into_iter()
            .flatten()
            .find(|(e, _)| *e == placement)
            .map_or_else(DownRaySeeds::default, |(_, seeds)| seeds)
    }
}

/// The viewer's locate's inputs and hits, kept across frames for their storage.
#[derive(Default)]
pub(crate) struct Locate {
    placements: Vec<Located>,
    hits: Vec<(Entity, bool, ViewerHit)>,
    /// The last walks' viewer placements and portal view, which every other walk is run under.
    last: (ViewerPlacements, Option<SortPortalView>),
}

/// One placement as the locate reads it.
struct Located {
    entity: Entity,
    order: u32,
    moved: bool,
    /// The eye in model space (WoW axes): the down-ray origin and the front-side test point.
    eye: [f32; 3],
    /// The terrain height under the eye, in model space.
    terrain: Option<f32>,
}

/// What a placement's exterior groups' walks carry in.
#[derive(Clone, Copy, PartialEq, Debug)]
enum ExteriorRoots {
    /// The exterior windows of the placement's own walk, the viewer's.
    Windows,
    /// One rect: the sort-table cull's, or the full screen a moved placement's take
    /// (`0x799f80`).
    Rect(Rect),
}

/// What the portal walks last read: the camera, the placements and moved ones, and the volumes'
/// map and far wall.
type PvsKey = (bevy::math::Affine3A, Mat4, usize, usize, (u32, u32));

/// The occlusion volumes' inputs for the portal walks, which run ahead of the frame's own build.
#[derive(SystemParam)]
pub(crate) struct WalkOccluders<'w> {
    queries: Res<'w, OcclusionQueries>,
    map: Option<Res<'w, CurrentMap>>,
    distance: Option<Res<'w, ViewDistance>>,
}

impl WalkOccluders<'_> {
    fn farclip(&self) -> f32 {
        self.distance
            .as_deref()
            .map_or_else(|| ViewDistance::default().farclip, |view| view.farclip)
    }

    fn map_id(&self) -> u32 {
        self.map.as_deref().map_or(0, |map| map.0)
    }

    fn key(&self) -> (u32, u32) {
        (self.map_id(), self.farclip().to_bits())
    }

    /// Builds the volumes the exterior walks ask (`0x7cd850`), or none for a room with no exterior
    /// portal view, which clears the sort table instead (`0x79aa67`).
    fn build(
        &self,
        camera: &GlobalTransform,
        projection: &Projection,
        sort: Option<SortPortalView>,
        out: &mut OcclusionVolumes,
    ) {
        let sort = sort.unwrap_or_default();
        out.clear();
        if !sort.cull_runs() {
            return;
        }
        let frame = OcclusionFrame::new(camera, projection, self.farclip(), self.map_id());
        if let Some(mut frame) = frame {
            frame.set_sort_portal(&sort);
            self.queries.volumes_into(&frame, out);
        }
    }
}

/// Recompute each resident WMO's per-group visible set from the camera; a model the
/// flood cannot narrow ([`floods`]) stays all-visible.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn compute_wmo_pvs(
    wmos: Res<Assets<WmoModel>>,
    cam: Query<(&GlobalTransform, &Projection), With<WorldCamera>>,
    mut instances: Query<(
        Entity,
        &mut WmoPortalInstance,
        Option<&WmoPlacementOrder>,
        Option<Ref<WmoMovedPlacement>>,
        &mut ExteriorDoorways,
    )>,
    streamer: Res<TerrainStreamer>,
    adt_tiles: Res<Assets<AdtTile>>,
    occluders: WalkOccluders,
    mut probe: ResMut<WmoCullProbe>,
    mut camera_fog: ResMut<CameraWmoFog>,
    mut camera_claim: ResMut<CameraInteriorClaim>,
    mut camera_windows: ResMut<ExteriorWindows>,
    mut sort_portal: ResMut<SortPortalView>,
    mut portal_views: ResMut<ScenePortalViews>,
    mut wmo_events: MessageReader<AssetEvent<WmoModel>>,
    mut last_pvs: Local<Option<PvsKey>>,
    mut locate: Local<Locate>,
    mut volumes: Local<OcclusionVolumes>,
) {
    // No world camera yet: keep last frame's sets, all visible.
    let Some((cam_t, proj)) = cam.iter().next() else {
        return;
    };
    let dump_to = probe.dump_to.take().or_else(|| cull_dump_path().clone());
    let wmo_changed = wmo_events
        .read()
        .any(|e| matches!(e, AssetEvent::Added { .. } | AssetEvent::Modified { .. }));
    let mut any_added = false;
    let mut stirred = bevy::ecs::entity::EntityHashSet::default();
    let mut moved_placements = 0;
    for (entity, inst, _, moved, _) in &mut instances {
        // This system wrote its own fields before this read, so a change is a placement that
        // landed or moved.
        if inst.is_changed() || moved.as_ref().is_some_and(|m| m.is_changed()) {
            any_added = true;
            stirred.insert(entity);
        }
        moved_placements += usize::from(moved.is_some());
    }
    let pvs_key = (
        cam_t.affine(),
        proj.get_clip_from_view(),
        instances.iter().len(),
        moved_placements,
        occluders.key(),
    );
    // Nothing every walk reads moved, so a walk comes out as the last one did unless its own
    // placement or the viewer's moved. Performance deviation: 12340 walks them all each frame.
    let still =
        dump_to.is_none() && !wmo_changed && !streamer.is_changed() && *last_pvs == Some(pvs_key);
    if still && !any_added {
        return;
    }
    *last_pvs = Some(pvs_key);
    let clip_from_world = proj.get_clip_from_view() * cam_t.to_matrix().inverse();
    let eye_world = cam_t.translation();
    probe.eye = eye_world;
    // The world camera plane in the portal-distance form `0x7a70d0` reads in model space: the
    // normalized forward and `-forward · eye`.
    let cam_vec = Vec3::from(bevy_to_wow(*cam_t.forward())).normalize_or_zero();
    let eye_wow = Vec3::from(bevy_to_wow(eye_world));
    let cam_plane_d = -cam_vec.dot(eye_wow);
    // The seed's terrain leg, sampled once for the camera's column.
    let terrain = terrain_height_under(&streamer, &adt_tiles, eye_world);
    // The full camera pose: replaying a dump needs forward, fov and aspect, not just the eye.
    let mut dump_text = dump_to.is_some().then(|| {
        let fwd = cam_t.forward();
        let (fovy, aspect) = match proj {
            Projection::Perspective(p) => (p.fov, p.aspect_ratio),
            _ => (f32::NAN, f32::NAN),
        };
        format!("eye world: {eye_world:?}\nforward: {fwd:?} fovy {fovy:.4} aspect {aspect:.4}\n")
    });

    // The viewer's locate, over every placement in the defs' order (`0x7d59b0`).
    let Locate {
        placements,
        hits,
        last: last_within,
    } = &mut *locate;
    placements.clear();
    hits.clear();
    placements.extend(instances.iter().map(|(entity, inst, order, moved, _)| {
        let local_from_world = inst.world_from_local.inverse();
        Located {
            entity,
            order: order.map_or(0, |o| o.0),
            moved: moved.is_some(),
            eye: bevy_to_wow(local_from_world.transform_point3(eye_world)),
            terrain: terrain.map(|z| terrain_z_local(&local_from_world, eye_world, z)),
        }
    }));
    placements.sort_by_key(|at| at.order);
    for at in placements.iter() {
        let model = instances
            .get(at.entity)
            .ok()
            .and_then(|(_, inst, ..)| wmos.get(&inst.handle));
        if let Some(hit) = model.and_then(|model| viewer_hit(model, at.eye, at.terrain)) {
            hits.push((at.entity, at.moved, hit));
        }
    }
    let within = ViewerPlacements::of(hits);
    let same_viewer = still && last_within.0 == within;
    let viewer = within.viewer.map(|(entity, _)| entity);
    // The viewer's walk runs first: its portal view is the rect the others' exterior groups are
    // culled in (`0x79aa56`).
    placements.sort_by_key(|at| Some(at.entity) != viewer);

    // The fog target and the claim are the viewer's placement's.
    let mut fog_target: Option<WmoFogTarget> = None;
    let mut claim: Option<InteriorClaim> = None;
    // `None` is the driver's outside leg: no containing map object, one full-screen walk.
    let mut windows: Option<Vec<Rect>> = None;
    // The claiming placement's portal view: `None` is outdoors, where the render sets the depth 0
    // (`0x79aaf3`) and the full-screen rect (`0x79aae3`-`0x79ab17`).
    let mut sort_view: Option<SortPortalView> = None;
    let mut scene_views = ScenePortalViews::default();
    // The volumes stand cleared for the viewer's own walk and are built on the first walk after it.
    let mut built = false;
    for at in placements.iter() {
        let entity = at.entity;
        // The viewer's walk came first and published what the others are run under.
        if same_viewer
            && Some(entity) != viewer
            && last_within.1 == sort_view
            && !stirred.contains(&entity)
        {
            continue;
        }
        let Ok((_, mut inst, _, _, mut doorways)) = instances.get_mut(entity) else {
            continue;
        };
        let Some(model) = wmos.get(&inst.handle) else {
            continue;
        };
        let groups = model.group_nav.len();
        // A WMO the flood could not narrow (no portal graph, every group drawn from outside) is
        // never culled, and never on the interior-fog lane. Written through the change gate:
        // marking every prop changed each frame would defeat `Changed<WmoPortalInstance>`.
        if !floods(model) {
            let held = inst.bypass_change_detection();
            let mut changed = false;
            if held.visible.len() != groups || held.visible.iter().any(|v| !*v) {
                held.visible = vec![true; groups];
                changed = true;
            }
            if held.interior_fog.len() != groups || held.interior_fog.iter().any(|v| *v) {
                held.interior_fog = vec![false; groups];
                changed = true;
            }
            held.views.clear();
            if changed {
                inst.set_changed();
            }
            doorways.set_if_neq(ExteriorDoorways::default());
            continue;
        }
        let world_from_local = inst.world_from_local;
        let (eye_local, terrain_local) = (at.eye, at.terrain);
        let seeds = within.seeds(entity);
        let roots = if at.moved {
            ExteriorRoots::Rect(FULL_SCREEN)
        } else if Some(entity) == viewer {
            ExteriorRoots::Windows
        } else {
            ExteriorRoots::Rect(
                sort_view
                    .and_then(|view| view.narrowed())
                    .unwrap_or(FULL_SCREEN),
            )
        };
        let mut log = dump_text
            .is_some()
            .then(|| TraceLog::new(model, eye_local, terrain_local));
        let mut flood = Flood::new(model, eye_local, &clip_from_world, &world_from_local);
        flood.walk_viewer(seeds, &mut log);
        // The claim rejects on `0x8` alone: a `0x40`-only porch still claims the camera.
        let claimed = (Some(entity) == viewer)
            .then_some(seeds.in_group)
            .flatten()
            .filter(|&gi| {
                model
                    .group_nav
                    .get(gi)
                    .is_some_and(|n| n.flags & EXTERIOR == 0)
            });
        if claimed.is_some() {
            let view = sort_portal_view(
                model,
                &world_from_local,
                &flood.sort_views,
                cam_vec,
                cam_plane_d,
            );
            sort_view = Some(view);
            // A group open to the sky opens the whole screen in the locate, which the reset after a
            // moved placement's walk drops (`0x79a9a3`-`0x79aa1c`).
            let open = within.moved.is_none()
                && [seeds.in_group, seeds.across]
                    .into_iter()
                    .flatten()
                    .filter_map(|g| model.group_nav.get(g))
                    .any(|n| n.flags & OPEN_VIEW != 0);
            scene_views = ScenePortalViews::inside(
                open.then_some(FULL_VIEW)
                    .into_iter()
                    .chain(flood.exterior_views.iter().map(|&rect| view_of(rect))),
            );
        }
        if !std::mem::replace(&mut built, true) {
            occluders.build(cam_t, proj, sort_view, &mut volumes);
        }
        flood.walk_outside(roots, Some(&*volumes), &mut log);
        // Compare, then write: a blind write would mark every instance changed.
        let mut fresh = flood.finish();
        doorways.set_if_neq(ExteriorDoorways(std::mem::take(&mut fresh.doorways)));
        if inst.bypass_change_detection().visible != fresh.visible {
            inst.bypass_change_detection().visible = fresh.visible;
            inst.set_changed();
        }
        if inst.bypass_change_detection().interior_fog != fresh.interior_fog {
            inst.bypass_change_detection().interior_fog = fresh.interior_fog;
            inst.set_changed();
        }
        // The room walk's views, read per object, never through change detection.
        let held = inst.bypass_change_detection();
        held.views.clear();
        held.views.extend(
            fresh
                .views
                .iter()
                .zip(&fresh.roots)
                .map(|(&(group, rect), &root)| RoomView {
                    group,
                    root,
                    frustum: crate::exterior_cull::window_frustum(rect, &clip_from_world),
                }),
        );
        if let (Some(text), Some(log)) = (&mut dump_text, &log) {
            // The origin tells apart two placements of one model in the dump.
            let o = world_from_local.translation;
            text.push_str(&format!(
                "placement @ world ({:.1}, {:.1}, {:.1}) — {} deferred window(s) {:?}, {} walk steps\n",
                o.x,
                o.y,
                o.z,
                fresh.windows.len(),
                fresh.windows,
                fresh.iters
            ));
            text.push_str(&log.text);
            text.push_str(&format!("visible: {:?}\n\n", inst.visible));
        }
        if let Some(gi) = claimed {
            // The MFOG target exists only when one of the camera's containing groups (the
            // in-group and across-group) is a true interior, with no `0x48`. Its candidates
            // come from the first such group's fog indices.
            fog_target = [Some(gi), seeds.across]
                .into_iter()
                .flatten()
                .find_map(|g| {
                    model
                        .group_nav
                        .get(g)
                        .filter(|n| n.flags & (EXTERIOR | EXTERIOR_LIT) == 0)
                })
                .and_then(|n| select_wmo_fog(&model.fogs, n.fog_indices, eye_local));
            claim = Some(InteriorClaim {
                room: WmoRoom {
                    instance: entity,
                    group: gi as u16,
                },
                exterior_visible: model
                    .group_nav
                    .iter()
                    .zip(&inst.visible)
                    .any(|(n, v)| *v && n.flags & 0x148 != 0),
                moved: within.moved.map(|(entity, _)| entity),
            });
            // The exterior windows are the claiming placement's alone: the reference floods
            // the containing map object and defers that flood's windows, the list Pass 2
            // already used. Its push test is `0x10008` (`opens_a_window`), not the `0x148`
            // of `exterior_visible` above.
            windows = Some(std::mem::take(&mut fresh.windows));
        }
        // The `liquid_visited` latch, through the change gate: only a slot that flips marks the
        // instance changed.
        let held = inst.bypass_change_detection();
        let mut latched = false;
        if held.liquid_visited.len() != groups {
            held.liquid_visited = vec![false; groups];
            latched = true;
        }
        for g in 0..groups {
            if held.visible.get(g).copied().unwrap_or(false) && !held.liquid_visited[g] {
                held.liquid_visited[g] = true;
                latched = true;
            }
        }
        if latched {
            inst.set_changed();
        }
    }
    *last_within = (within, sort_view);
    if camera_fog.0 != fog_target {
        camera_fog.0 = fog_target;
    }
    if camera_claim.0 != claim {
        camera_claim.0 = claim;
    }
    let want_windows = match windows {
        Some(rects) => ExteriorWindows::Windows(rects),
        None => ExteriorWindows::Unrestricted,
    };
    if *camera_windows != want_windows {
        *camera_windows = want_windows;
    }
    let want_sort = sort_view.unwrap_or_default();
    if *sort_portal != want_sort {
        *sort_portal = want_sort;
    }
    portal_views.set_if_neq(scene_views);
    if let Some((mut text, path)) = dump_text.zip(dump_to) {
        // The frame's published verdict, after every placement: the claim and the windows.
        text.push_str(&format!("CAMERA CLAIM: {:?}\n", camera_claim.0));
        text.push_str(&format!("EXTERIOR WINDOWS: {:?}\n", *camera_windows));
        text.push_str(&format!("PORTAL VIEWS: {:?}\n", *portal_views));
        // The folder is made only when there is a trace to put in it.
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match std::fs::write(&path, &text) {
            Ok(()) => info!("wmo cull trace written to {}", path.display()),
            Err(e) => warn!("wmo cull trace: cannot write {}: {e}", path.display()),
        }
    }
}

/// The deferred-window push test: merges into the exterior rect on `0x10008` (`0x7a9069`-`0x7a9072`) after stamping any `0x50148` destination (`0x7a8f3b`).
fn opens_a_window(nav: &[WmoGroupNav], to: usize) -> bool {
    nav.get(to).is_some_and(|n| n.flags & NO_RECURSE != 0)
}

/// A tap on the flood's per-portal decisions: `()` is the per-frame no-op, and the probe dump and
/// the audit harness pass a recorder, so there is one flood and no traced copy.
pub(crate) trait FloodTrace {
    fn seed(&mut self, _seeds: DownRaySeeds) {}
    fn side_fail(&mut self, _from: usize, _portal: u16, _to: usize, _d: f32) {}
    fn rect_none(&mut self, _from: usize, _portal: u16, _to: usize) {}
    fn rect_collapse(&mut self, _from: usize, _portal: u16, _to: usize) {}
    fn entered(&mut self, _from: usize, _portal: u16, _to: usize, _rect: Rect, _on_plane: bool) {}
    /// One Pass-2 verdict: an EXTERIOR group against one deferred window.
    fn pass2(&mut self, _group: usize, _flags: u32, _window: usize, _admitted: bool) {}
    /// One Pass-3 verdict: a `0x10000` callback-pass group against the full frustum.
    fn pass3(&mut self, _group: usize, _flags: u32, _admitted: bool) {}
    /// More deferred windows than the reference's worklist holds: a tripwire on our flood
    /// ([`WORKLIST_CAP`]).
    fn worklist_over_cap(&mut self, _windows: usize) {}
}
impl FloodTrace for () {}

/// An absent recorder records nothing, so the dump costs no second flood.
impl<T: FloodTrace> FloodTrace for Option<T> {
    fn seed(&mut self, seeds: DownRaySeeds) {
        if let Some(t) = self {
            t.seed(seeds);
        }
    }
    fn side_fail(&mut self, from: usize, portal: u16, to: usize, d: f32) {
        if let Some(t) = self {
            t.side_fail(from, portal, to, d);
        }
    }
    fn rect_none(&mut self, from: usize, portal: u16, to: usize) {
        if let Some(t) = self {
            t.rect_none(from, portal, to);
        }
    }
    fn rect_collapse(&mut self, from: usize, portal: u16, to: usize) {
        if let Some(t) = self {
            t.rect_collapse(from, portal, to);
        }
    }
    fn entered(&mut self, from: usize, portal: u16, to: usize, rect: Rect, on_plane: bool) {
        if let Some(t) = self {
            t.entered(from, portal, to, rect, on_plane);
        }
    }
    fn pass2(&mut self, group: usize, flags: u32, window: usize, admitted: bool) {
        if let Some(t) = self {
            t.pass2(group, flags, window, admitted);
        }
    }
    fn pass3(&mut self, group: usize, flags: u32, admitted: bool) {
        if let Some(t) = self {
            t.pass3(group, flags, admitted);
        }
    }
    fn worklist_over_cap(&mut self, windows: usize) {
        if let Some(t) = self {
            t.worklist_over_cap(windows);
        }
    }
}

/// The portal flood's per-group visible set, for the audit harness. `eye_local` is the camera in
/// WMO model space (WoW axes), the seed and the front-side test point; a portal vertex reaches clip
/// space as `clip_from_world * world_from_local * wow_to_bevy(v)`.
#[cfg(test)]
fn compute_pvs(
    model: &WmoModel,
    eye_local: [f32; 3],
    terrain_z: Option<f32>,
    clip_from_world: &Mat4,
    world_from_local: &Affine3A,
) -> Vec<bool> {
    compute_pvs_traced(
        model,
        eye_local,
        terrain_z,
        clip_from_world,
        world_from_local,
        &mut (),
    )
    .visible
}

/// What one flood publishes per group: this frame's PVS bit and the interior-fog bit, the client's
/// fog gate, which gates both interior-fog pushes (the group drawer and the group liquid drawer). A
/// group takes the fog when the walk reaches it from one of the camera's containing groups through
/// true interiors only: the recursion's interior-chain anchor clears at any `flags & 0x48` hop. A
/// `0x48` group is drawn by the exterior drawer, which pushes no fog, so the break decides the
/// rooms beyond it.
pub(crate) struct GroupPvs {
    /// Per absolute group index: in this frame's portal PVS.
    pub(crate) visible: Vec<bool>,
    /// Per absolute group index: draws with the interior fog triple.
    pub(crate) interior_fog: Vec<bool>,
    /// The deferred exterior-window worklist: one clipped NDC rect per `0x10008` doorway reached, read by Pass 2 and [`ExteriorWindows`].
    pub(crate) windows: Vec<Rect>,
    /// Each visit's group and the screen rect it carried in, in visit order.
    pub(crate) views: Vec<(u16, Rect)>,
    /// Per visit, the exterior group whose walk it is ([`RoomView::root`]).
    pub(crate) roots: Vec<Option<u16>>,
    /// The doorways the exterior walks pushed (`0x795d20` at `0x7ac650`).
    pub(crate) doorways: Vec<Doorway>,
    /// Stack steps across every run of the walk this frame, Pass 1 and each Pass-2 replay; the dump
    /// prints it.
    pub(crate) iters: u32,
}

/// One portal-walk step: the group, the group entered from (so its portal is never re-crossed), the screen rect, depth and interior-chain flag.
struct Step {
    group: usize,
    came: usize,
    rect: Rect,
    depth: u32,
    chain: bool,
}

/// What a building's walks have made of one portal this frame, reset when the reference's walks
/// change buildings (`0x7ad350`, `0x7ad1f0`).
#[derive(Clone, Copy, Default)]
struct PortalState {
    /// The portal's screen rect, `None` when nothing of it is on screen; taken on the first ref
    /// that reaches it.
    rect: Option<Option<Rect>>,
    /// The eye is in the portal, which then takes the full screen.
    on_plane: bool,
    /// Its exterior view was taken (bit `0x4`: `0x7a8f2e` tests, `0x7a8f3b` sets).
    exterior_viewed: bool,
    /// Its doorway view was taken (bit `0x8`, `0x7a9200`).
    doorway_viewed: bool,
}

/// Which way a walk looks: out from the viewer's groups (`0x7ad1f0`) or in from an exterior group
/// (`0x7ad350`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pass {
    Interior,
    Exterior,
}

/// The portal walk and the per-frame state its runs share. The inside leg runs it from the camera's
/// groups (Pass 1) and again from every exterior group a deferred window admits (Pass 2, the same
/// recursion); the visible set, the fog lane, the window stamps and the backstop are per frame, not
/// per pass.
struct Flood<'a> {
    model: &'a WmoModel,
    eye_local: [f32; 3],
    clip_from_world: &'a Mat4,
    world_from_local: &'a Affine3A,
    visible: Vec<bool>,
    interior_fog: Vec<bool>,
    /// The deferred exterior-window worklist Pass 1 leaves: the client's window records, reset at
    /// the flood's start and filled at each push.
    windows: Vec<Rect>,
    /// The first-pushed exterior destination portal views (`0x7a8f20`), for `SortPortalView`.
    sort_views: Vec<(u16, Rect)>,
    /// Per portal, what the walks have made of it: one exterior view and one doorway view each a
    /// frame, the first wins.
    portals: Vec<PortalState>,
    /// The occlusion volumes, once built: the render clears them ahead of the viewer's own walk and
    /// builds them at the head of the sort-table cull (`0x7cd850` at `0x79a7a5`), which every
    /// exterior walk runs in or after.
    volumes: Option<&'a OcclusionVolumes>,
    /// The exterior portal views the viewer's walk pushed (`0x795d00`).
    exterior_views: Vec<Rect>,
    /// The doorways the exterior walks pushed (`0x795d20`).
    doorways: Vec<Doorway>,
    /// The doorways the exterior walk under way recorded, pushed at its end.
    pending: Vec<Doorway>,
    /// Each visit's group and the rect it carried in.
    views: Vec<(u16, Rect)>,
    /// Per visit, the exterior group whose walk it is.
    roots: Vec<Option<u16>>,
    /// The exterior group the walk under way starts from.
    root: Option<u16>,
    /// Runaway backstop, counted across every entry of the walk this frame ([`MAX_ITERS`]).
    iters: u32,
}

impl Flood<'_> {
    /// The portal's vertices in WoW world axes, moved `offset` along its plane's normal, as
    /// `0x7a85e0` reads them.
    fn world_verts(&self, info: &WmoPortalInfo, offset: f32) -> ([Vec3; PORTAL_VERTS], usize) {
        let mut out = [Vec3::ZERO; PORTAL_VERTS];
        let verts = portal_poly(&self.model.portal_vertices, info).unwrap_or(&[]);
        let count = verts.len().min(PORTAL_VERTS);
        let [nx, ny, nz, _] = info.plane;
        for (dst, v) in out.iter_mut().zip(verts) {
            let v = [v[0] + nx * offset, v[1] + ny * offset, v[2] + nz * offset];
            let world = self.world_from_local.transform_point3(wow_to_bevy(v));
            *dst = Vec3::from(bevy_to_wow(world));
        }
        (out, count)
    }

    /// Whether an occlusion volume hides the portal (`0x7ccfa0` at `0x7a86b2`). A portal between
    /// two groups that are both no exterior shell (`0x8`) is never asked.
    fn hidden(&self, info: &WmoPortalInfo, flags: u32, offset: f32) -> bool {
        let Some(volumes) = self.volumes.filter(|v| !v.is_empty()) else {
            return false;
        };
        if flags & EXTERIOR == 0 {
            return false;
        }
        let (verts, count) = self.world_verts(info, offset);
        volumes.query_polygon(&verts[..count])
    }

    /// The portal's screen rect and whether the eye is in it, worked out once a frame.
    fn portal_rect(
        &mut self,
        portal: u16,
        info: &WmoPortalInfo,
        flags: u32,
    ) -> (Option<Rect>, bool) {
        let state = self.portals[portal as usize];
        if let Some(rect) = state.rect {
            return (rect, state.on_plane);
        }
        // An eye in the portal gets the full screen, or a camera crossing a doorway would clip the
        // room ahead to nothing for a frame.
        let on_plane = eye_on_portal(&self.model.portal_vertices, info, self.eye_local);
        let rect = if on_plane {
            Some(FULL_SCREEN)
        } else if self.hidden(info, flags, 0.0) {
            None
        } else {
            portal_screen_rect(
                self.model,
                info,
                self.clip_from_world,
                self.world_from_local,
            )
        };
        let state = &mut self.portals[portal as usize];
        state.rect = Some(rect);
        state.on_plane = on_plane;
        (rect, on_plane)
    }

    /// The view through a portal (`0x7a8f20`, `0x7a9200`): its whole polygon, a hundredth of a yard
    /// past its plane from the eye, against the camera's own frustum and the volumes, whatever rect
    /// the walk carries. `None` when no more than two vertices are left.
    fn portal_view(&self, info: &WmoPortalInfo, side: i16, flags: u32) -> Option<ScreenPoly> {
        let offset = if side > 0 { -VIEW_OFFSET } else { VIEW_OFFSET };
        if self.hidden(info, flags, offset) {
            return None;
        }
        let (verts, count) = self.world_verts(info, offset);
        let mut clip = [Vec4::ZERO; PORTAL_VERTS];
        for (dst, v) in clip.iter_mut().zip(&verts[..count]) {
            *dst = *self.clip_from_world * wow_to_bevy(v.to_array()).extend(1.0);
        }
        ScreenPoly::clipped(&clip[..count])
    }

    /// Walk from an exterior group (`0x7ad350`), then push the doorways it looks in through. A ref
    /// of the group facing away covers the whole screen (`0x7ac261`-`0x7ac291`), which touches
    /// every view, so the walk then pushes none (`0x7ac650`).
    fn enter_exterior<T: FloodTrace>(&mut self, group: usize, rect: Rect, trace: &mut T) {
        self.root = Some(group as u16);
        self.pending.clear();
        self.enter(
            Step {
                group,
                came: usize::MAX,
                rect,
                depth: 0,
                chain: false,
            },
            Pass::Exterior,
            trace,
        );
        if self.pending.is_empty() {
            return;
        }
        let model = self.model;
        let covered = model.group_nav.get(group).is_some_and(|nav| {
            refs_of(model, nav).iter().any(|r| {
                r.group != u16::MAX
                    && model
                        .portal_infos
                        .get(r.portal as usize)
                        .is_some_and(|info| side_of(info, r.side, self.eye_local) < 0.0)
            })
        });
        if !covered {
            self.doorways.append(&mut self.pending);
        }
    }

    /// Enter a group: callback (`0x7ac0ea`), then refs in table order (`0x7ac4a1`-`0x7ac4ad`); the
    /// interior pass records each exterior view before its recursion (`0x7ac3d8`, `0x7ac48d`).
    fn enter<T: FloodTrace>(&mut self, step: Step, pass: Pass, trace: &mut T) {
        let Step {
            group: g,
            came,
            rect,
            depth,
            chain,
        } = step;
        self.iters += 1;
        let model = self.model;
        let nav = &model.group_nav;
        // The depth cap returns before the callback (`0x7ac069` at `0x7ac072`); a group past the
        // nav table is our guard against a corrupt ref.
        if depth > DEPTH_CAP || self.iters > MAX_ITERS || g >= nav.len() {
            return;
        }
        let nav_g = &nav[g];
        // A `0x10000` callback-pass group returns before the callback (`0x7ac097`-`0x7ac09d`).
        if nav_g.flags & CALLBACK_PASS != 0 {
            return;
        }
        let eye_local = self.eye_local;
        self.visible[g] = true;
        self.views.push((g as u16, rect));
        self.roots.push(self.root);
        // The interior fog, ORed over paths: an unbroken interior chain, and a true interior
        // group, since the drawer router (`flags & 0x48`) sends any other, which pushes no fog,
        // the seed's own group included.
        self.interior_fog[g] |= chain && nav_g.flags & (EXTERIOR | EXTERIOR_LIT) == 0;
        // The chain breaks past an exterior or exterior-lit group, where the anchor clears.
        let chain_on = chain && nav_g.flags & (EXTERIOR | EXTERIOR_LIT) == 0;
        for r in refs_of(model, nav_g) {
            let neighbour = r.group as usize;
            // Never re-cross the entry portal, and skip the "no group" sentinel.
            if r.group == u16::MAX || neighbour == came {
                continue;
            }
            let Some(info) = model.portal_infos.get(r.portal as usize) else {
                continue;
            };
            // Front-side test on the `side`-oriented half-space: skip only on `d < 0`, enter on
            // exactly 0 (0.0); it always runs, as the on-plane skip flag is dead code.
            let d = side_of(info, r.side, eye_local);
            if d < 0.0 {
                trace.side_fail(g, r.portal, neighbour, d);
                continue;
            }
            let dest_flags = nav.get(neighbour).map(|n| n.flags).unwrap_or(0);
            // The portal's screen rect, intersected with the carried one; a collapse kills the
            // branch.
            let (prect, on_plane) = self.portal_rect(r.portal, info, dest_flags | nav_g.flags);
            let Some(prect) = prect else {
                trace.rect_none(g, r.portal, neighbour);
                continue;
            };
            let Some(inter) = intersect_rect(rect, prect) else {
                trace.rect_collapse(g, r.portal, neighbour);
                continue;
            };
            trace.entered(g, r.portal, neighbour, inter, on_plane);
            match pass {
                Pass::Interior => {
                    // Any `0x50148` destination takes an exterior portal view, once a portal
                    // (`0x7a8f3b`); only a `0x10008` one also merges into the sort-table cull's
                    // rect and ends the recursion (`0x7ac3bd`-`0x7ac3df`, `0x7a9069`-`0x7a9072`).
                    if dest_flags & EXTERIOR_VIEW != 0 {
                        let state = &mut self.portals[r.portal as usize];
                        if !std::mem::replace(&mut state.exterior_viewed, true) {
                            if let Some(view) =
                                self.portal_view(info, r.side, dest_flags | nav_g.flags)
                            {
                                self.exterior_views.push(view.bounds());
                            }
                            if opens_a_window(nav, neighbour) {
                                self.windows.push(inter);
                                self.sort_views.push((r.portal, inter));
                            }
                        }
                    }
                    if dest_flags & NO_RECURSE != 0 {
                        continue;
                    }
                }
                Pass::Exterior => {
                    // The exterior pass does not recurse through a `0x10008` destination
                    // (`0x7ac3e7`-`0x7ac3ef`).
                    if dest_flags & NO_RECURSE != 0 {
                        continue;
                    }
                    // A doorway of the exterior group itself onto a room takes a doorway view, once
                    // a portal and never one an exterior view took (`0x7a9200` at `0x7ac416`).
                    let state = &mut self.portals[r.portal as usize];
                    if depth == 0
                        && self.root.is_some()
                        && dest_flags & OPEN_LIT == 0
                        && !state.exterior_viewed
                        && !std::mem::replace(&mut state.doorway_viewed, true)
                    {
                        if let Some(view) = self.portal_view(info, r.side, dest_flags | nav_g.flags)
                        {
                            self.pending.push(Doorway {
                                root: g as u16,
                                verts: view.verts().to_vec(),
                            });
                        }
                    }
                }
            }
            self.enter(
                Step {
                    group: neighbour,
                    came: g,
                    rect: inter,
                    depth: depth + 1,
                    chain: chain_on,
                },
                pass,
                trace,
            );
        }
    }
}

/// A group's portal refs; a start past the table (a portal-less group's) reads none.
fn refs_of<'a>(model: &'a WmoModel, nav: &WmoGroupNav) -> &'a [benilla_assets::WmoPortalRef] {
    let start = nav.ref_start as usize;
    let end = (start + nav.ref_count as usize).min(model.portal_refs.len());
    model.portal_refs.get(start..end).unwrap_or(&[])
}

/// The eye's distance from a portal's plane on a ref's side of it, negative from behind.
fn side_of(info: &WmoPortalInfo, side: i16, eye: [f32; 3]) -> f32 {
    let d =
        info.plane[0] * eye[0] + info.plane[1] * eye[1] + info.plane[2] * eye[2] + info.plane[3];
    if side < 0 {
        -d
    } else {
        d
    }
}

/// [`flood_from`] a lone placement's own down-ray, for the audits and tests.
#[cfg(test)]
fn compute_pvs_traced<T: FloodTrace>(
    model: &WmoModel,
    eye_local: [f32; 3],
    terrain_z: Option<f32>,
    clip_from_world: &Mat4,
    world_from_local: &Affine3A,
    trace: &mut T,
) -> GroupPvs {
    let seeds = down_ray_seeds(model, eye_local, terrain_z);
    let roots = if seeds.in_group.is_some() {
        ExteriorRoots::Windows
    } else {
        ExteriorRoots::Rect(FULL_SCREEN)
    };
    flood_from(
        model,
        eye_local,
        seeds,
        roots,
        clip_from_world,
        world_from_local,
        trace,
    )
}

/// The portal flood with a [`FloodTrace`] tap on every decision: the walk from `seeds`, the
/// viewer's own groups, then the walks from the exterior groups `exterior` lets in, with no
/// occlusion volumes.
#[cfg(test)]
fn flood_from<T: FloodTrace>(
    model: &WmoModel,
    eye_local: [f32; 3],
    seeds: DownRaySeeds,
    exterior: ExteriorRoots,
    clip_from_world: &Mat4,
    world_from_local: &Affine3A,
    trace: &mut T,
) -> GroupPvs {
    let mut flood = Flood::new(model, eye_local, clip_from_world, world_from_local);
    flood.walk_viewer(seeds, trace);
    flood.walk_outside(exterior, None, trace);
    flood.finish()
}

impl<'a> Flood<'a> {
    fn new(
        model: &'a WmoModel,
        eye_local: [f32; 3],
        clip_from_world: &'a Mat4,
        world_from_local: &'a Affine3A,
    ) -> Self {
        let groups = model.group_nav.len();
        Self {
            model,
            eye_local,
            clip_from_world,
            world_from_local,
            visible: vec![false; groups],
            interior_fog: vec![false; groups],
            windows: Vec::new(),
            sort_views: Vec::new(),
            portals: vec![PortalState::default(); model.portal_infos.len()],
            volumes: None,
            exterior_views: Vec::new(),
            doorways: Vec::new(),
            pending: Vec::new(),
            views: Vec::new(),
            roots: Vec::new(),
            root: None,
            iters: 0,
        }
    }

    /// The walk from the viewer's own groups, the down-ray's set, each an independent full-screen
    /// root (the client appends both to the containing-group set and visits each).
    fn walk_viewer<T: FloodTrace>(&mut self, seeds: DownRaySeeds, trace: &mut T) {
        trace.seed(seeds);
        // The inside-leg flag: Pass 1 of the flood alone records windows, and the flood runs only
        // with a containing map object, whose writer rejects an `0x8` group. An eye over a
        // building's own `0x8` porch is the driver's outside leg: no worklist, no Pass 2.
        let inside_leg = seeds
            .in_group
            .and_then(|gi| self.model.group_nav.get(gi))
            .is_some_and(|n| n.flags & EXTERIOR == 0);
        let pass = if inside_leg {
            Pass::Interior
        } else {
            Pass::Exterior
        };
        // The containing-group set, the seed group then the across group, is the set `0x795d40`
        // builds, walked in order at `0x7ad261`-`0x7ad2b5`.
        if let Some(c) = seeds.in_group {
            for group in std::iter::once(c).chain(seeds.across) {
                self.enter(
                    Step {
                        group,
                        came: usize::MAX,
                        rect: FULL_SCREEN,
                        depth: 0,
                        chain: true,
                    },
                    pass,
                    trace,
                );
            }
        }
    }

    /// The walks from the exterior groups `exterior` lets in, against the frame's occlusion
    /// volumes, then the callback groups.
    fn walk_outside<T: FloodTrace>(
        &mut self,
        exterior: ExteriorRoots,
        volumes: Option<&'a OcclusionVolumes>,
        trace: &mut T,
    ) {
        self.volumes = volumes;
        let model = self.model;
        let nav = &model.group_nav;
        // The outside leg: every EXTERIOR group, no interior fog; its roots flood in ascending
        // group order, and the frame's walk takes those its exterior-group cull keeps
        // ([`RoomView::root`]).
        if let ExteriorRoots::Rect(rect) = exterior {
            for (gi, g) in nav.iter().enumerate() {
                if g.flags & EXTERIOR != 0 {
                    self.enter_exterior(gi, rect, trace);
                }
            }
        }

        // Pass 2, the deferred-window replay: skipped with an empty worklist, so a sealed room
        // draws no exterior shell. Per window, each `0x8` group inside a frustum clipped to that
        // window is flooded from, not merely marked, the walk carrying the window's rect on. The
        // sub-frustum is `crate::exterior_cull::window_frustum`.
        if self.windows.len() > WORKLIST_CAP {
            trace.worklist_over_cap(self.windows.len());
        }
        // The worklist is fixed once Pass 1 ends, so it is replayed by value.
        let worklist = std::mem::take(&mut self.windows);
        let replayed = if exterior == ExteriorRoots::Windows {
            &worklist[..]
        } else {
            &[]
        };
        for (wi, rect) in replayed.iter().enumerate() {
            let frustum = crate::exterior_cull::window_frustum(*rect, self.clip_from_world);
            // Every group is a candidate against every window: the reference has no already-drawn
            // skip, and skipping a visible group would also skip the walk through it.
            for (gi, g) in nav.iter().enumerate() {
                // `¬0x10000 ∧ 0x8`: a callback-pass group is Pass 3's alone.
                if g.flags & (EXTERIOR | CALLBACK_PASS) != EXTERIOR {
                    continue;
                }
                let admitted =
                    frustum.intersects_obb(&group_aabb(g), self.world_from_local, true, true);
                trace.pass2(gi, g.flags, wi, admitted);
                if admitted {
                    self.enter_exterior(gi, *rect, trace);
                }
            }
        }
        self.windows = worklist;

        // Pass 3, the callback pass: each `0x10000` group against the full camera frustum, and the
        // `jbe` fall-through, so it runs with an empty worklist too and a callback group draws even
        // from a sealed room (the flood's per-group callback without the recursion). Both legs run
        // it: the camera-outside seed forks on the same bit. Every arm frustum-tests the MOGI AABB
        // first.
        let base = Frustum::from_clip_from_world(self.clip_from_world);
        for (gi, g) in nav.iter().enumerate() {
            if self.visible[gi] || g.flags & CALLBACK_PASS == 0 {
                continue;
            }
            let aabb = group_aabb(g);
            let admitted = base.intersects_obb(&aabb, self.world_from_local, true, true);
            trace.pass3(gi, g.flags, admitted);
            self.visible[gi] |= admitted;
            if admitted {
                self.views.push((gi as u16, FULL_SCREEN));
                self.roots.push(Some(gi as u16));
            }
        }
    }

    fn finish(self) -> GroupPvs {
        GroupPvs {
            visible: self.visible,
            interior_fog: self.interior_fog,
            windows: self.windows,
            views: self.views,
            roots: self.roots,
            doorways: self.doorways,
            iters: self.iters,
        }
    }
}

/// The sort-table cull's portal view over the viewer's walk's exterior portal views; none leaves
/// the depth negative, so the render clears the sort table (`0x79aa42`, `0x79aa67`). `cam_vec` and
/// `cam_plane_d` are the camera's plane in WoW world axes.
fn sort_portal_view(
    model: &WmoModel,
    world_from_local: &Affine3A,
    sort_views: &[(u16, Rect)],
    cam_vec: Vec3,
    cam_plane_d: f32,
) -> SortPortalView {
    let mut view = SortPortalView {
        inside: true,
        view_depth: -1.0,
        rect: [0.0, 0.0, 0.0, 0.0],
    };
    if sort_views.is_empty() {
        return view;
    }
    let mut depth = 0.0f32;
    let mut rect = [f32::MAX, f32::MAX, -f32::MAX, -f32::MAX];
    for &(portal, window) in sort_views {
        let [x0, y0, x1, y1] = view_of(window);
        rect = [
            rect[0].min(x0),
            rect[1].min(y0),
            rect[2].max(x1),
            rect[3].max(y1),
        ];
        let verts = model
            .portal_infos
            .get(portal as usize)
            .and_then(|info| portal_poly(&model.portal_vertices, info));
        for v in verts.unwrap_or(&[]) {
            let w = Vec3::from(bevy_to_wow(
                world_from_local.transform_point3(wow_to_bevy(*v)),
            ));
            let d = cam_vec.dot(w) + cam_plane_d;
            if d > depth {
                depth = d;
            }
        }
    }
    view.view_depth = depth;
    view.rect = rect;
    view
}

/// A group's MOGI bounding box as a Bevy-space [`Aabb`] in the placement's local frame, the bound
/// the frustum tests take. `wow_to_bevy` is a signed axis permutation, so the two corners' min and
/// max are the whole conversion.
fn group_aabb(nav: &WmoGroupNav) -> Aabb {
    let a = wow_to_bevy(nav.bbox_min);
    let b = wow_to_bevy(nav.bbox_max);
    Aabb::from_min_max(a.min(b), a.max(b))
}

/// The portal's polygon (WoW model space), or `None` if the span is out of range or under 3.
fn portal_poly<'a>(
    portal_vertices: &'a [[f32; 3]],
    info: &WmoPortalInfo,
) -> Option<&'a [[f32; 3]]> {
    let start = info.start_vertex as usize;
    let verts = portal_vertices.get(start..start + info.count as usize)?;
    (verts.len() >= 3).then_some(verts)
}

/// Does the eye lie in this portal: within [`ON_PLANE_EPS`] of its plane, inclusive, and inside its
/// polygon (dominant-axis projection)? The flood then gives it the full screen.
fn eye_on_portal(portal_vertices: &[[f32; 3]], info: &WmoPortalInfo, eye: [f32; 3]) -> bool {
    let [nx, ny, nz, d] = info.plane;
    if (nx * eye[0] + ny * eye[1] + nz * eye[2] + d).abs() > ON_PLANE_EPS {
        return false;
    }
    let Some(verts) = portal_poly(portal_vertices, info) else {
        return false;
    };
    outline_holds(verts, info.plane, eye)
}

/// A portal polygon's NDC bounding rect, as the client builds it: to clip space, clipped against
/// the four side planes only (no near plane), then the per-vertex NDC min and max, where
/// `|w| < 0.001` becomes `+1e-5` and a vertex with `w <= -0.001` divides by its own negative `w`,
/// its mirrored NDC entering the rect. So a doorway the eye straddles blows open instead of
/// collapsing. Unclamped; `None` when fully clipped (the client's `rc.flags |= 0x1` skip).
fn portal_screen_rect(
    model: &WmoModel,
    info: &WmoPortalInfo,
    clip_from_world: &Mat4,
    world_from_local: &Affine3A,
) -> Option<Rect> {
    let verts = portal_poly(&model.portal_vertices, info)?;
    // WoW model vertex → world → clip, the path the rendered geometry takes.
    if verts.len() <= 16 {
        let mut clip = [Vec4::ZERO; 16];
        for (dst, v) in clip.iter_mut().zip(verts) {
            let world = world_from_local.transform_point3(wow_to_bevy(*v));
            *dst = *clip_from_world * world.extend(1.0);
        }
        return ScreenPoly::clipped(&clip[..verts.len()]).map(|poly| poly.bounds());
    }
    let clip: Vec<Vec4> = verts
        .iter()
        .map(|v| {
            let world = world_from_local.transform_point3(wow_to_bevy(*v));
            *clip_from_world * world.extend(1.0)
        })
        .collect();
    let clipped = clip_side_planes(&clip)?;
    let (mut min_x, mut min_y) = (f32::INFINITY, f32::INFINITY);
    let (mut max_x, mut max_y) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for c in &clipped {
        let w = if c.w.abs() < W_CLAMP_BAND {
            W_CLAMP_SUB
        } else {
            c.w
        };
        let inv = 1.0 / w;
        let (x, y) = (c.x * inv, c.y * inv);
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    Some([min_x, min_y, max_x, max_y])
}

/// A portal polygon clipped to the screen, in NDC: a stack buffer, since the four planes add at
/// most four vertices to a portal's own.
struct ScreenPoly {
    verts: [[f32; 2]; Self::CAP],
    len: usize,
}

impl ScreenPoly {
    const CAP: usize = 24;

    /// A clip-space polygon of at most 16 vertices clipped as [`clip_side_planes`] clips it, then
    /// divided; `None` under 3 vertices.
    fn clipped(clip: &[Vec4]) -> Option<Self> {
        let mut buf_a = [Vec4::ZERO; Self::CAP];
        let mut buf_b = [Vec4::ZERO; Self::CAP];
        let mut len = clip.len().min(16);
        buf_a[..len].copy_from_slice(&clip[..len]);
        const PLANES: [fn(&Vec4) -> f32; 4] =
            [|v| v.w + v.x, |v| v.w - v.x, |v| v.w + v.y, |v| v.w - v.y];
        let (mut src, mut dst) = (&mut buf_a, &mut buf_b);
        for f in PLANES {
            let mut out_len = 0usize;
            for i in 0..len {
                let a = src[i];
                let b = src[(i + 1) % len];
                let (fa, fb) = (f(&a), f(&b));
                if fa >= 0.0 && out_len < Self::CAP {
                    dst[out_len] = a;
                    out_len += 1;
                }
                if (fa >= 0.0) != (fb >= 0.0) && out_len < Self::CAP {
                    let t = fa / (fa - fb);
                    dst[out_len] = a + (b - a) * t;
                    out_len += 1;
                }
            }
            len = out_len;
            if len < 3 {
                return None;
            }
            std::mem::swap(&mut src, &mut dst);
        }
        let mut verts = [[0.0; 2]; Self::CAP];
        for (dst, c) in verts.iter_mut().zip(&src[..len]) {
            let w = if c.w.abs() < W_CLAMP_BAND {
                W_CLAMP_SUB
            } else {
                c.w
            };
            let inv = 1.0 / w;
            *dst = [c.x * inv, c.y * inv];
        }
        Some(Self { verts, len })
    }

    fn verts(&self) -> &[[f32; 2]] {
        &self.verts[..self.len]
    }

    fn bounds(&self) -> Rect {
        let mut rect = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for &[x, y] in self.verts() {
            rect = [
                rect[0].min(x),
                rect[1].min(y),
                rect[2].max(x),
                rect[3].max(y),
            ];
        }
        rect
    }
}

/// Sutherland–Hodgman clip of a clip-space polygon against the four side planes (`x ≥ −w`, `x ≤ w`,
/// `y ≥ −w`, `y ≤ w`; the client's guard pyramid fed to its clipper). No near plane: a polygon
/// spanning the eye survives as points near `w = 0` for the caller's `w`-clamp. `None` under 3
/// vertices.
fn clip_side_planes(poly: &[Vec4]) -> Option<Vec<Vec4>> {
    const PLANES: [fn(&Vec4) -> f32; 4] =
        [|v| v.w + v.x, |v| v.w - v.x, |v| v.w + v.y, |v| v.w - v.y];
    let mut cur = poly.to_vec();
    for f in PLANES {
        let n = cur.len();
        let mut out: Vec<Vec4> = Vec::with_capacity(n + 2);
        for i in 0..n {
            let a = cur[i];
            let b = cur[(i + 1) % n];
            let (fa, fb) = (f(&a), f(&b));
            if fa >= 0.0 {
                out.push(a);
            }
            if (fa >= 0.0) != (fb >= 0.0) {
                let t = fa / (fa - fb);
                out.push(a + (b - a) * t);
            }
        }
        cur = out;
        if cur.len() < 3 {
            return None;
        }
    }
    Some(cur)
}

/// Intersect two NDC rects; `None` unless the overlap spans [`RECT_EPS`] on both axes.
fn intersect_rect(a: Rect, b: Rect) -> Option<Rect> {
    let rect = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    (rect[2] - rect[0] >= RECT_EPS && rect[3] - rect[1] >= RECT_EPS).then_some(rect)
}

#[cfg(test)]
mod audit;

#[cfg(test)]
mod tests {
    use super::*;

    use benilla_assets::WmoPortalRef;

    /// The portal plugin empties the link casts' memo at the start of every frame, in `First`,
    /// before any system of the frame casts: it holds one frame's casts at most.
    #[test]
    fn the_plugin_empties_the_link_cast_memo_every_frame() {
        let mut app = App::new();
        app.init_resource::<Assets<WmoModel>>()
            .add_plugins(WmoPortalPlugin);
        for frame in 0..2 {
            app.world().resource::<interior::LinkCastMemo>().hold_one();
            assert_eq!(app.world().resource::<interior::LinkCastMemo>().len(), 1);
            app.world_mut().run_schedule(First);
            assert_eq!(
                app.world().resource::<interior::LinkCastMemo>().len(),
                0,
                "frame {frame}"
            );
        }
    }

    /// Any visible referrer draws a prop; an index past the visible set fails open.
    #[test]
    fn a_prop_is_drawn_while_any_of_its_rooms_is_visible() {
        let inst = WmoPortalInstance {
            handle: Handle::default(),
            world_from_local: Affine3A::IDENTITY,
            name_set: 0,
            visible: vec![false, true, false],
            interior_fog: vec![false; 3],
            liquid_visited: vec![false; 3],
            views: Vec::new(),
            flooded: vec![None; 3],
        };
        let key = |groups: &[u16]| WmoGroupVis {
            instance: Entity::PLACEHOLDER,
            groups: Arc::from(groups),
        };
        assert!(key(&[1]).drawn_by(&inst), "its own room is visible");
        assert!(!key(&[0]).drawn_by(&inst), "its own room is culled");
        assert!(
            key(&[0, 2, 1]).drawn_by(&inst),
            "one visible referrer out of three draws the fall"
        );
        assert!(!key(&[0, 2]).drawn_by(&inst), "no referrer is visible");
        assert!(
            !key(&[]).drawn_by(&inst),
            "no referrers at all: nothing ORs"
        );
        assert!(key(&[9]).drawn_by(&inst), "index past the set fails open");
    }

    /// The interior-fog key ORs like `drawn_by`, but a lookup miss reads false.
    #[test]
    fn the_interior_fog_key_ors_over_rooms_and_fails_closed() {
        let inst = WmoPortalInstance {
            handle: Handle::default(),
            world_from_local: Affine3A::IDENTITY,
            name_set: 0,
            visible: vec![true; 3],
            interior_fog: vec![false, true, false],
            liquid_visited: vec![false; 3],
            views: Vec::new(),
            flooded: vec![None; 3],
        };
        let key = |groups: &[u16]| WmoGroupVis {
            instance: Entity::PLACEHOLDER,
            groups: Arc::from(groups),
        };
        assert!(key(&[1]).interior_fogged_by(&inst), "its own room is on it");
        assert!(
            !key(&[0]).interior_fogged_by(&inst),
            "its own room is off it"
        );
        assert!(
            key(&[0, 2, 1]).interior_fogged_by(&inst),
            "one referrer on the lane is enough"
        );
        assert!(
            !key(&[0, 2]).interior_fogged_by(&inst),
            "no referrer is on it"
        );
        assert!(
            !key(&[]).interior_fogged_by(&inst),
            "no referrers: nothing ORs"
        );
        assert!(
            !key(&[9]).interior_fogged_by(&inst),
            "index past the set fails CLOSED — the opposite of drawn_by"
        );
    }

    /// A `0x10008` destination merges a window: exterior `0x8` or callback-pass `0x10000`; Stormwind's `g46` (`0x08809`) is its only `0x8` group.
    #[test]
    fn an_exterior_or_callback_pass_group_opens_a_window_onto_the_open_world() {
        let g = |flags: u32| WmoGroupNav {
            flags,
            bbox_min: [0.0; 3],
            bbox_max: [0.0; 3],
            ref_start: 0,
            ref_count: 0,
            area_table_id: 0,
            fog_indices: [0; 4],
            group_liquid: 0xf,
        };
        // Stormwind rooms and streets…
        let nav = [
            g(0x0b841),
            g(0x0a841),
            g(0x0ba41),
            g(0x08809),
            g(0x02a05),
            g(CALLBACK_PASS),
        ];
        for to in [0, 1, 2] {
            assert!(
                !opens_a_window(&nav, to),
                "g{to} is EXTERIOR_LIT (0x40) without EXTERIOR (0x8) — a lit indoor room, not a \
                 doorway onto Elwynn"
            );
        }
        assert!(!opens_a_window(&nav, 4), "0x02a05 carries neither bit");
        // …and g46, the city's one exterior shell.
        assert!(
            opens_a_window(&nav, 3),
            "0x08809 carries 0x8 — this one IS the open world"
        );
        assert!(
            opens_a_window(&nav, 5),
            "0x10000 callback-pass also widens the exterior frustum rect"
        );
        // A destination past the nav (a corrupt MOPR ref) fails closed: no doorway.
        assert!(
            !opens_a_window(&nav, 99),
            "an out-of-range group is no window"
        );
    }

    #[test]
    fn eye_on_portal_only_within_the_band_and_polygon() {
        // A vertical doorway in the x=0 plane, spanning y ∈ [-2,2], z ∈ [0,4].
        let verts = vec![
            [0.0, -2.0, 0.0],
            [0.0, 2.0, 0.0],
            [0.0, 2.0, 4.0],
            [0.0, -2.0, 4.0],
        ];
        let info = WmoPortalInfo {
            start_vertex: 0,
            count: 4,
            plane: [1.0, 0.0, 0.0, 0.0],
        };
        assert!(eye_on_portal(&verts, &info, [0.0, 0.0, 2.0]));
        assert!(eye_on_portal(&verts, &info, [0.005, 1.5, 3.5]));
        // In the plane but above the door.
        assert!(!eye_on_portal(&verts, &info, [0.0, 0.0, 5.0]));
        // Within the door's span but off the plane.
        assert!(!eye_on_portal(&verts, &info, [0.5, 0.0, 2.0]));
        // On the outline itself (`0x9830d0`): the lintel and the posts are in, the sill is out.
        assert!(eye_on_portal(&verts, &info, [0.0, 0.0, 4.0]));
        assert!(
            eye_on_portal(&verts, &info, [0.0, -2.0, 2.0])
                && eye_on_portal(&verts, &info, [0.0, 2.0, 2.0])
        );
        assert!(!eye_on_portal(&verts, &info, [0.0, 0.0, 0.0]));
    }

    #[test]
    fn intersect_rect_collapses_to_none() {
        assert_eq!(
            intersect_rect([-1.0, -1.0, 0.0, 0.0], [-0.5, -0.5, 1.0, 1.0]),
            Some([-0.5, -0.5, 0.0, 0.0])
        );
        // Disjoint rects: the window collapses.
        assert_eq!(
            intersect_rect([-1.0, -1.0, -0.5, -0.5], [0.5, 0.5, 1.0, 1.0]),
            None
        );
        // A sliver thinner than the client's 0.001 zero-area eps also collapses.
        assert_eq!(
            intersect_rect([-1.0, -1.0, 1.0, 1.0], [0.0, -1.0, 0.0005, 1.0]),
            None
        );
    }

    #[test]
    fn clip_side_planes_drops_behind_and_off_screen_keeps_straddling() {
        // Fully behind the eye (w < 0, inside the mirror cone): outside every side half-space.
        let behind = [
            Vec4::new(0.0, 0.0, 0.0, -1.0),
            Vec4::new(0.1, 0.0, 0.0, -1.0),
            Vec4::new(0.0, 0.1, 0.0, -1.0),
        ];
        assert!(clip_side_planes(&behind).is_none());
        let front = [
            Vec4::new(0.0, 0.0, 0.0, 1.0),
            Vec4::new(0.5, 0.0, 0.0, 1.0),
            Vec4::new(0.0, 0.5, 0.0, 1.0),
        ];
        assert_eq!(clip_side_planes(&front).map(|p| p.len()), Some(3));
        // Off-screen laterally, x > w for every vertex.
        let off = [
            Vec4::new(2.0, 0.0, 0.0, 1.0),
            Vec4::new(3.0, 0.0, 0.0, 1.0),
            Vec4::new(2.0, 1.0, 0.0, 1.0),
        ];
        assert!(clip_side_planes(&off).is_none());
        // Straddling the eye plane, one vertex behind: survives, with boundary points near w = 0.
        let straddle = [
            Vec4::new(0.0, -0.5, 0.0, 1.0),
            Vec4::new(0.0, 0.5, 0.0, 1.0),
            Vec4::new(0.0, 0.0, 0.0, -0.5),
        ];
        assert!(clip_side_planes(&straddle).is_some());
    }

    #[test]
    fn portal_rect_explodes_open_on_the_doorway_approach() {
        // The camera 0.05 yd before the doorway plane, outside the 0.01 on-plane band, looking
        // through it: with no near-plane clip the rect blows out to the whole screen.
        let model = portal_model();
        let info = &model.portal_infos[0];
        // WoW (−0.05, 0, 0) → Bevy (0, 0, 0.05); looking along WoW +x <=> Bevy −z.
        let view = Mat4::look_at_rh(
            bevy::math::Vec3::new(0.0, 0.0, 0.05),
            bevy::math::Vec3::new(0.0, 0.0, -10.0),
            bevy::math::Vec3::Y,
        );
        let clip = Mat4::perspective_rh(0.9, 16.0 / 9.0, 0.1, 1000.0) * view;
        let rect = portal_screen_rect(&model, info, &clip, &Affine3A::IDENTITY)
            .expect("a doorway ahead must keep a rect");
        let inter = intersect_rect(FULL_SCREEN, rect).expect("must overlap the screen");
        assert!(inter[0] <= -0.99 && inter[1] <= -0.99 && inter[2] >= 0.99 && inter[3] >= 0.99);
    }

    #[test]
    fn portal_rect_is_none_when_fully_behind_the_camera() {
        let model = portal_model();
        let info = &model.portal_infos[0];
        // Camera 5 yd past the doorway (WoW +x is Bevy −z), looking on along −z.
        let view = Mat4::look_at_rh(
            bevy::math::Vec3::new(0.0, 0.0, -5.0),
            bevy::math::Vec3::new(0.0, 0.0, -10.0),
            bevy::math::Vec3::Y,
        );
        let clip = Mat4::perspective_rh(0.9, 16.0 / 9.0, 0.1, 1000.0) * view;
        assert!(portal_screen_rect(&model, info, &clip, &Affine3A::IDENTITY).is_none());
    }

    /// The walk keeps each view it carried into a group (`0x793270`'s chain, `0x7932fb`): the
    /// camera's room the full screen, a room through the doorway only the doorway's rect.
    #[test]
    fn the_walk_keeps_the_view_it_carried_into_each_group() {
        let model = doorway_model();
        let eye_local = [-3.0, 0.0, 1.0];
        let view = Mat4::look_at_rh(
            bevy::math::Vec3::new(0.0, 1.0, 3.0),
            bevy::math::Vec3::new(0.0, 1.0, -10.0),
            bevy::math::Vec3::Y,
        );
        let clip = Mat4::perspective_rh(0.9, 16.0 / 9.0, 0.1, 1000.0) * view;
        let pvs = compute_pvs_traced(&model, eye_local, None, &clip, &Affine3A::IDENTITY, &mut ());
        assert!(pvs.views.contains(&(0, FULL_SCREEN)), "the seed room");
        let through: Vec<Rect> = pvs
            .views
            .iter()
            .filter(|(g, _)| *g == 1)
            .map(|(_, r)| *r)
            .collect();
        assert!(!through.is_empty(), "the room through the doorway");
        assert!(
            through
                .iter()
                .all(|r| *r != FULL_SCREEN && r[2] - r[0] < 2.0),
            "clipped to the doorway: {through:?}"
        );
        for (g, seen) in pvs.visible.iter().enumerate() {
            assert_eq!(
                *seen,
                pvs.views.iter().any(|(v, _)| *v as usize == g),
                "group {g}: a view for each visited group, none for another"
            );
        }
    }

    /// A seed room (g0) with two vertical doorways in its x=0 wall: ref 0 onto g1, ref 1 onto g2.
    fn two_door_model() -> WmoModel {
        let nav = |flags: u32, min: [f32; 3], max: [f32; 3], ref_start: u16, ref_count: u16| {
            WmoGroupNav {
                flags,
                bbox_min: min,
                bbox_max: max,
                ref_start,
                ref_count,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }
        };
        let floor = vec![
            [[-10.0, -10.0, 0.0], [0.0, -10.0, 0.0], [0.0, 10.0, 0.0]],
            [[-10.0, -10.0, 0.0], [0.0, 10.0, 0.0], [-10.0, 10.0, 0.0]],
        ];
        let door = |x: f32| vec![[x, -1.0, 0.0], [x, 1.0, 0.0], [x, 1.0, 2.0], [x, -1.0, 2.0]];
        WmoModel {
            portal_vertices: [door(0.0), door(1.0)].concat(),
            portal_infos: vec![
                WmoPortalInfo {
                    start_vertex: 0,
                    count: 4,
                    plane: [1.0, 0.0, 0.0, 0.0],
                },
                WmoPortalInfo {
                    start_vertex: 4,
                    count: 4,
                    plane: [1.0, 0.0, 0.0, -1.0],
                },
            ],
            portal_refs: vec![
                WmoPortalRef {
                    portal: 0,
                    group: 1,
                    side: -1,
                },
                WmoPortalRef {
                    portal: 1,
                    group: 2,
                    side: -1,
                },
            ],
            group_nav: vec![
                nav(0x2000, [-10.0, -10.0, 0.0], [0.0, 10.0, 3.0], 0, 2),
                nav(0x2000, [0.0, -1.0, 0.0], [5.0, 1.0, 2.0], 0, 0),
                nav(0x2000, [1.0, -1.0, 0.0], [6.0, 1.0, 2.0], 0, 0),
            ],
            group_collision_tris: vec![floor, Vec::new(), Vec::new()],
            ..portal_model()
        }
    }

    /// The flood enters a group's refs in table order (`0x7ac0ea`, `0x7ac48d`, `0x7ac4a1`-`0x7ac4ad`), so ref 0's group visits and tail-links first (`0x799310`, `0x799366`).
    #[test]
    fn the_flood_enters_portal_refs_in_table_order() {
        let model = two_door_model();
        let view = Mat4::look_at_rh(
            bevy::math::Vec3::new(0.0, 1.0, 3.0),
            bevy::math::Vec3::new(0.0, 1.0, -10.0),
            bevy::math::Vec3::Y,
        );
        let clip = Mat4::perspective_rh(0.9, 16.0 / 9.0, 0.1, 1000.0) * view;
        let pvs = compute_pvs_traced(
            &model,
            [-3.0, 0.0, 1.0],
            None,
            &clip,
            &Affine3A::IDENTITY,
            &mut (),
        );
        assert_eq!(
            pvs.views.iter().map(|(g, _)| *g).collect::<Vec<_>>(),
            vec![0, 1, 2],
            "seed room, then ref 0's group, then ref 1's"
        );
        assert_eq!(pvs.visible, vec![true, true, true]);
    }

    /// A floor-hole portal at z=10: the eye in the taproom (g1) over the stairwell (g0) seeds g1 and across g0, both full-screen roots.
    fn stairwell_model() -> WmoModel {
        let nav = |flags: u32, min: [f32; 3], max: [f32; 3], ref_start: u16, ref_count: u16| {
            WmoGroupNav {
                flags,
                bbox_min: min,
                bbox_max: max,
                ref_start,
                ref_count,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }
        };
        WmoModel {
            portal_vertices: vec![
                [-5.0, -5.0, 10.0],
                [5.0, -5.0, 10.0],
                [5.0, 5.0, 10.0],
                [-5.0, 5.0, 10.0],
            ],
            portal_infos: vec![WmoPortalInfo {
                start_vertex: 0,
                count: 4,
                plane: [0.0, 0.0, 1.0, -10.0],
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
            group_nav: vec![
                nav(0, [-5.0, -5.0, 0.0], [5.0, 5.0, 11.0], 0, 1),
                nav(0, [-20.0, -20.0, 10.0], [20.0, 20.0, 20.0], 1, 1),
            ],
            group_collision_tris: vec![
                vec![
                    [[-5.0, -5.0, 0.0], [5.0, -5.0, 0.0], [5.0, 5.0, 0.0]],
                    [[-5.0, -5.0, 0.0], [5.0, 5.0, 0.0], [-5.0, 5.0, 0.0]],
                ],
                Vec::new(),
            ],
            ..portal_model()
        }
    }

    /// The inside leg walks the containing-group set in order (`0x795d40`, `0x7ad261`-`0x7ad2b5`), so the seed group is entered before the across group.
    #[test]
    fn the_flood_visits_the_seed_group_before_the_across_group() {
        let model = stairwell_model();
        let seeds = down_ray_seeds(&model, [0.0, 0.0, 12.0], None);
        assert_eq!(seeds.in_group, Some(1));
        assert_eq!(seeds.across, Some(0));
        let view = Mat4::look_at_rh(
            bevy::math::Vec3::new(0.0, 12.0, 0.0),
            bevy::math::Vec3::new(0.0, 12.0, -10.0),
            bevy::math::Vec3::Y,
        );
        let clip = Mat4::perspective_rh(0.9, 16.0 / 9.0, 0.1, 1000.0) * view;
        let pvs = compute_pvs_traced(
            &model,
            [0.0, 0.0, 12.0],
            None,
            &clip,
            &Affine3A::IDENTITY,
            &mut (),
        );
        assert_eq!(
            pvs.views[0],
            (1, FULL_SCREEN),
            "the seed group is entered first"
        );
        assert!(pvs.visible[0] && pvs.visible[1]);
    }

    /// A doorway into exterior `0x8` or callback-pass `0x10000` stops the interior recursion (`0x7ac3c0`-`0x7ac3df`, `0x7ac097`-`0x7ac09d`), taking no Pass-1 view and reaching nothing behind.
    #[test]
    fn the_walk_stops_at_an_exterior_or_callback_doorway() {
        let nav = |flags: u32, min: [f32; 3], max: [f32; 3], ref_start: u16, ref_count: u16| {
            WmoGroupNav {
                flags,
                bbox_min: min,
                bbox_max: max,
                ref_start,
                ref_count,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }
        };
        let door = |x: f32, y: f32| {
            vec![
                [x, y, 0.0],
                [x, y + 2.0, 0.0],
                [x, y + 2.0, 2.0],
                [x, y, 2.0],
            ]
        };
        let floor = vec![
            [[-10.0, -10.0, 0.0], [0.0, -10.0, 0.0], [0.0, 10.0, 0.0]],
            [[-10.0, -10.0, 0.0], [0.0, 10.0, 0.0], [-10.0, 10.0, 0.0]],
        ];
        let portal_infos = vec![
            WmoPortalInfo {
                start_vertex: 0,
                count: 4,
                plane: [1.0, 0.0, 0.0, 0.0],
            },
            WmoPortalInfo {
                start_vertex: 4,
                count: 4,
                plane: [1.0, 0.0, 0.0, 0.0],
            },
            WmoPortalInfo {
                start_vertex: 8,
                count: 4,
                plane: [1.0, 0.0, 0.0, -1.0],
            },
            WmoPortalInfo {
                start_vertex: 12,
                count: 4,
                plane: [1.0, 0.0, 0.0, -1.0],
            },
        ];
        let model = WmoModel {
            portal_vertices: [
                door(0.0, -2.0),
                door(0.0, 0.0),
                door(1.0, -2.0),
                door(1.0, 0.0),
            ]
            .concat(),
            portal_infos,
            // g0's lower doorway opens onto exterior g1, whose own doorway leads to interior g3;
            // its upper doorway opens onto callback-pass g2, whose doorway leads to interior g4.
            portal_refs: vec![
                WmoPortalRef {
                    portal: 0,
                    group: 1,
                    side: -1,
                },
                WmoPortalRef {
                    portal: 1,
                    group: 2,
                    side: -1,
                },
                WmoPortalRef {
                    portal: 2,
                    group: 3,
                    side: -1,
                },
                WmoPortalRef {
                    portal: 3,
                    group: 4,
                    side: -1,
                },
            ],
            group_nav: vec![
                nav(0x2000, [-10.0, -10.0, 0.0], [0.0, 10.0, 3.0], 0, 2),
                nav(EXTERIOR, [0.0, -2.0, 0.0], [5.0, 0.0, 2.0], 2, 1),
                nav(CALLBACK_PASS, [0.0, 0.0, 0.0], [5.0, 2.0, 2.0], 3, 1),
                nav(0x2000, [1.0, -2.0, 0.0], [6.0, 0.0, 2.0], 0, 0),
                nav(0x2000, [1.0, 0.0, 0.0], [6.0, 2.0, 2.0], 0, 0),
            ],
            group_collision_tris: vec![floor, Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            ..portal_model()
        };
        let view = Mat4::look_at_rh(
            bevy::math::Vec3::new(0.0, 1.0, 3.0),
            bevy::math::Vec3::new(0.0, 1.0, -10.0),
            bevy::math::Vec3::Y,
        );
        let clip = Mat4::perspective_rh(0.9, 16.0 / 9.0, 0.1, 1000.0) * view;
        let pvs = compute_pvs_traced(
            &model,
            [-3.0, 0.0, 1.0],
            None,
            &clip,
            &Affine3A::IDENTITY,
            &mut (),
        );
        assert_eq!(
            pvs.views.iter().map(|(g, _)| *g).collect::<Vec<_>>(),
            vec![0, 1, 3, 2],
            "Pass 1 visits only the seed; Pass 2 enters the admitted exterior g1 and walks on to \
             g3; Pass 3 admits callback-pass g2 full-screen"
        );
        assert!(
            !pvs.visible[4],
            "the interior behind a 0x10000 group is never reached through it"
        );
        let g2_views: Vec<Rect> = pvs
            .views
            .iter()
            .filter(|(g, _)| *g == 2)
            .map(|(_, r)| *r)
            .collect();
        assert_eq!(
            g2_views,
            vec![FULL_SCREEN],
            "the callback-pass group is Pass 3's full frustum, not a doorway rect from Pass 1"
        );
        let rect_of = |portal: usize| {
            intersect_rect(
                FULL_SCREEN,
                portal_screen_rect(
                    &model,
                    &model.portal_infos[portal],
                    &clip,
                    &Affine3A::IDENTITY,
                )
                .expect("portal in view keeps a rect"),
            )
            .expect("portal overlaps the screen")
        };
        assert_eq!(
            pvs.windows,
            vec![rect_of(0), rect_of(1)],
            "the exterior doorway and the callback-pass doorway each merge a window before the \
             walk stops"
        );
    }

    /// `0x7a8f20` stamps the portal record (`0x7a8f3b`) for any `0x50148` destination before the merge test (`0x7a9069`-`0x7a9072`): an exterior-lit `0x40` room blocks a later exterior group on that portal index.
    #[test]
    fn a_non_merging_exterior_view_doorway_still_stamps_the_portal() {
        let nav = |flags: u32, min: [f32; 3], max: [f32; 3], ref_start: u16, ref_count: u16| {
            WmoGroupNav {
                flags,
                bbox_min: min,
                bbox_max: max,
                ref_start,
                ref_count,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }
        };
        let door = |x: f32, y: f32| {
            vec![
                [x, y, 0.0],
                [x, y + 2.0, 0.0],
                [x, y + 2.0, 2.0],
                [x, y, 2.0],
            ]
        };
        let floor = vec![
            [[-10.0, -10.0, 0.0], [0.0, -10.0, 0.0], [0.0, 10.0, 0.0]],
            [[-10.0, -10.0, 0.0], [0.0, 10.0, 0.0], [-10.0, 10.0, 0.0]],
        ];
        let model = WmoModel {
            portal_vertices: [door(0.0, -2.0), door(0.0, -1.0)].concat(),
            portal_infos: vec![
                WmoPortalInfo {
                    start_vertex: 0,
                    count: 4,
                    plane: [1.0, 0.0, 0.0, 0.0],
                },
                WmoPortalInfo {
                    start_vertex: 4,
                    count: 4,
                    plane: [1.0, 0.0, 0.0, 0.0],
                },
            ],
            // g0's lower doorway enters interior g1; g1's doorway (portal 1) opens onto
            // exterior-lit g2, which stamps portal 1 without merging a window; g0's upper doorway
            // reuses portal 1 onto exterior g3, which then adds no window.
            portal_refs: vec![
                WmoPortalRef {
                    portal: 0,
                    group: 1,
                    side: -1,
                },
                WmoPortalRef {
                    portal: 1,
                    group: 3,
                    side: -1,
                },
                WmoPortalRef {
                    portal: 1,
                    group: 2,
                    side: -1,
                },
            ],
            group_nav: vec![
                nav(0x2000, [-10.0, -10.0, 0.0], [0.0, 10.0, 3.0], 0, 2),
                nav(0x2000, [0.0, -2.0, 0.0], [5.0, 1.0, 2.0], 2, 1),
                nav(EXTERIOR_LIT, [0.0, 0.0, 0.0], [5.0, 2.0, 2.0], 0, 0),
                nav(EXTERIOR, [0.0, -2.0, 0.0], [5.0, 1.0, 2.0], 0, 0),
            ],
            group_collision_tris: vec![floor, Vec::new(), Vec::new(), Vec::new()],
            ..portal_model()
        };
        let (pvs, _) = pvs_looking_through_door(&model);
        assert_eq!(
            pvs.views.iter().map(|(g, _)| *g).collect::<Vec<_>>(),
            vec![0, 1, 2],
            "g0 seeds, its lower doorway enters g1, whose doorway enters the exterior-lit g2; the \
             exterior g3 is behind a stamped portal and is not entered"
        );
        assert!(
            pvs.windows.is_empty(),
            "portal 1 was stamped by the exterior-lit g2 before the exterior g3 reused it"
        );
    }

    fn two_windows_model(shared_portal: bool) -> WmoModel {
        let nav = |flags: u32, min: [f32; 3], max: [f32; 3], ref_start: u16, ref_count: u16| {
            WmoGroupNav {
                flags,
                bbox_min: min,
                bbox_max: max,
                ref_start,
                ref_count,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }
        };
        let door = |x: f32, y: f32| {
            vec![
                [x, y, 0.0],
                [x, y + 2.0, 0.0],
                [x, y + 2.0, 2.0],
                [x, y, 2.0],
            ]
        };
        let floor = vec![
            [[-10.0, -10.0, 0.0], [0.0, -10.0, 0.0], [0.0, 10.0, 0.0]],
            [[-10.0, -10.0, 0.0], [0.0, 10.0, 0.0], [-10.0, 10.0, 0.0]],
        ];
        if shared_portal {
            // g0's doorway enters interior g1, whose doorway to exterior g2 reuses g0's second
            // doorway portal index; that leaf doorway overlaps only half of the first doorway.
            WmoModel {
                portal_vertices: [door(0.0, -2.0), door(0.0, -1.0)].concat(),
                portal_infos: vec![
                    WmoPortalInfo {
                        start_vertex: 0,
                        count: 4,
                        plane: [1.0, 0.0, 0.0, 0.0],
                    },
                    WmoPortalInfo {
                        start_vertex: 4,
                        count: 4,
                        plane: [1.0, 0.0, 0.0, 0.0],
                    },
                ],
                portal_refs: vec![
                    WmoPortalRef {
                        portal: 0,
                        group: 1,
                        side: -1,
                    },
                    WmoPortalRef {
                        portal: 1,
                        group: 3,
                        side: -1,
                    },
                    WmoPortalRef {
                        portal: 1,
                        group: 2,
                        side: -1,
                    },
                ],
                group_nav: vec![
                    nav(0x2000, [-10.0, -10.0, 0.0], [0.0, 10.0, 3.0], 0, 2),
                    nav(0x2000, [0.0, -2.0, 0.0], [5.0, 1.0, 2.0], 2, 1),
                    nav(EXTERIOR, [0.0, 0.0, 0.0], [5.0, 2.0, 2.0], 0, 0),
                    nav(EXTERIOR, [0.0, -2.0, 0.0], [5.0, 1.0, 2.0], 0, 0),
                ],
                group_collision_tris: vec![floor, Vec::new(), Vec::new(), Vec::new()],
                ..portal_model()
            }
        } else {
            // g0's lower doorway enters interior g1 and g1's doorway opens exterior g2; g0's upper
            // doorway opens exterior g3 directly.
            WmoModel {
                portal_vertices: [door(0.0, -2.0), door(0.0, 0.0), door(0.5, -2.0)].concat(),
                portal_infos: vec![
                    WmoPortalInfo {
                        start_vertex: 0,
                        count: 4,
                        plane: [1.0, 0.0, 0.0, 0.0],
                    },
                    WmoPortalInfo {
                        start_vertex: 4,
                        count: 4,
                        plane: [1.0, 0.0, 0.0, 0.0],
                    },
                    WmoPortalInfo {
                        start_vertex: 8,
                        count: 4,
                        plane: [1.0, 0.0, 0.0, -0.5],
                    },
                ],
                portal_refs: vec![
                    WmoPortalRef {
                        portal: 0,
                        group: 1,
                        side: -1,
                    },
                    WmoPortalRef {
                        portal: 1,
                        group: 3,
                        side: -1,
                    },
                    WmoPortalRef {
                        portal: 2,
                        group: 2,
                        side: -1,
                    },
                ],
                group_nav: vec![
                    nav(0x2000, [-10.0, -10.0, 0.0], [0.0, 10.0, 3.0], 0, 2),
                    nav(0x2000, [0.0, -2.0, 0.0], [5.0, 0.0, 2.0], 2, 1),
                    nav(EXTERIOR, [0.5, -2.0, 0.0], [6.0, 0.0, 2.0], 0, 0),
                    nav(EXTERIOR, [0.0, 0.0, 0.0], [5.0, 2.0, 2.0], 0, 0),
                ],
                group_collision_tris: vec![floor, Vec::new(), Vec::new(), Vec::new()],
                ..portal_model()
            }
        }
    }

    fn pvs_looking_through_door(model: &WmoModel) -> (GroupPvs, Mat4) {
        let view = Mat4::look_at_rh(
            bevy::math::Vec3::new(0.0, 1.0, 3.0),
            bevy::math::Vec3::new(0.0, 1.0, -10.0),
            bevy::math::Vec3::Y,
        );
        let clip = Mat4::perspective_rh(0.9, 16.0 / 9.0, 0.1, 1000.0) * view;
        let pvs = compute_pvs_traced(
            model,
            [-3.0, 0.0, 1.0],
            None,
            &clip,
            &Affine3A::IDENTITY,
            &mut (),
        );
        (pvs, clip)
    }

    /// Each exterior doorway's window is recorded inside its ref's recursion (`0x7ac48d` after `0x7ac3d8`), so a child room's window precedes its parent's later sibling's.
    #[test]
    fn windows_are_recorded_depth_first_in_ref_order() {
        let model = two_windows_model(false);
        let (pvs, clip) = pvs_looking_through_door(&model);
        let rect_of = |portal: usize| {
            intersect_rect(
                FULL_SCREEN,
                portal_screen_rect(
                    &model,
                    &model.portal_infos[portal],
                    &clip,
                    &Affine3A::IDENTITY,
                )
                .expect("portal in view keeps a rect"),
            )
            .expect("portal overlaps the screen")
        };
        let lower = rect_of(0);
        let upper = rect_of(1);
        let far = rect_of(2);
        let from_child = intersect_rect(lower, far).expect("the far doorway is inside the lower");
        assert_ne!(from_child, upper, "the two doorways project apart");
        assert_eq!(
            pvs.windows,
            vec![from_child, upper],
            "the child room's exterior window precedes the seed's second doorway window"
        );
    }

    /// The first path to reuse a portal index wins its window; in recursion order the child room's narrower rect beats the seed's full-screen one (`0x7ac3d8`, `0x7ac48d`).
    #[test]
    fn a_portals_window_takes_the_first_recursion_rect() {
        let model = two_windows_model(true);
        let (pvs, clip) = pvs_looking_through_door(&model);
        let rect_of = |portal: usize| {
            intersect_rect(
                FULL_SCREEN,
                portal_screen_rect(
                    &model,
                    &model.portal_infos[portal],
                    &clip,
                    &Affine3A::IDENTITY,
                )
                .expect("portal in view keeps a rect"),
            )
            .expect("portal overlaps the screen")
        };
        let first = rect_of(0);
        let second = rect_of(1);
        let child = intersect_rect(first, second).expect("the doorways overlap");
        assert_ne!(
            child, second,
            "the child's carried rect clips the reused portal"
        );
        assert_eq!(
            pvs.windows,
            vec![child],
            "one window, recorded from the child's recursion before the seed's second ref"
        );
    }

    /// Pass 2 is a per-window test: of two portal-disconnected shells, the one through the doorway
    /// draws and the one 30 yd aside does not.
    #[test]
    fn pass_two_admits_only_the_exterior_shells_a_doorway_shows() {
        let model = doorway_model();
        // Eye 3 yd back from the doorway, WoW (-3, 0, 1) = Bevy (0, 1, 3), looking along WoW +x
        // (Bevy −z), straight through the opening.
        let eye_local = [-3.0, 0.0, 1.0];
        let view = Mat4::look_at_rh(
            bevy::math::Vec3::new(0.0, 1.0, 3.0),
            bevy::math::Vec3::new(0.0, 1.0, -10.0),
            bevy::math::Vec3::Y,
        );
        let clip = Mat4::perspective_rh(0.9, 16.0 / 9.0, 0.1, 1000.0) * view;
        let pvs = compute_pvs_traced(&model, eye_local, None, &clip, &Affine3A::IDENTITY, &mut ());

        assert_eq!(
            pvs.windows.len(),
            1,
            "the one portal onto an exterior group is the one deferred window"
        );
        assert!(pvs.visible[0], "the camera's own room");
        assert!(pvs.visible[1], "the exterior group the portal opens onto");
        assert!(
            pvs.visible[2],
            "a portal-disconnected shell straight through the doorway is admitted by its window \
             — this is the half the flood alone can never reach"
        );
        assert!(
            !pvs.visible[3],
            "a portal-disconnected shell 30 yd off the doorway's axis is culled: no window shows \
             it, and drawing it would be pure over-draw"
        );
        assert!(
            pvs.visible[4],
            "an admitted shell is FLOODED FROM, not merely marked — g4 is an interior behind \
             g2 with no edge to the seed's half of the graph, so the walk through g2's own back \
             door is its only route into the PVS. A marking Pass 2 \
             leaves it culled, which from a Darnassus shop is most of the city"
        );

        // The control: standing in the doorway takes the full-screen branch, and the side shell
        // comes back, so the cull above is the window's.
        let in_door = compute_pvs_traced(
            &model,
            [0.0, 0.0, 1.0],
            None,
            &clip,
            &Affine3A::IDENTITY,
            &mut (),
        );
        assert!(
            in_door.visible[3],
            "with the doorway full-screen, every shell in front of the camera draws"
        );
    }

    /// Pass 3 draws a `0x10000` group from a sealed room (the `jbe` fall-through): with an empty
    /// worklist every `0x8` group is dark, yet the callback group draws, as Razorfen's enclosing
    /// shells (`0x8` and `0x10000`) and Stormwind's canals do.
    #[test]
    fn pass_three_draws_a_callback_group_from_a_sealed_room() {
        // The doorway model, sealed: no portals, no windows. g1..g3 keep `0x8`; g3 gains `0x10000`.
        let mut model = doorway_model();
        model.portal_refs.clear();
        model.group_nav[0].ref_count = 0;
        model.group_nav[1].ref_count = 0;
        model.group_nav[3].flags |= CALLBACK_PASS;
        // Aim at g3, 30 yd off-axis, so the full frustum holds it: WoW (2..6, 30..34) is Bevy
        // x ∈ [-34,-30], z ∈ [-6,-2].
        let view = Mat4::look_at_rh(
            bevy::math::Vec3::new(0.0, 1.0, 3.0),
            bevy::math::Vec3::new(-32.0, 1.0, -4.0),
            bevy::math::Vec3::Y,
        );
        let clip = Mat4::perspective_rh(0.9, 16.0 / 9.0, 0.1, 1000.0) * view;
        let pvs = compute_pvs_traced(
            &model,
            [-3.0, 0.0, 1.0],
            None,
            &clip,
            &Affine3A::IDENTITY,
            &mut (),
        );

        assert!(
            pvs.windows.is_empty(),
            "a sealed room opens no doorway onto the outdoors"
        );
        assert!(pvs.visible[0], "the camera's own room");
        assert!(
            !pvs.visible[1] && !pvs.visible[2],
            "plain 0x8 shells stay dark with an empty worklist — Pass 2 never runs"
        );
        assert!(
            pvs.visible[3],
            "the 0x10000 group draws anyway: Pass 3 is the jbe fall-through, full frustum, ungated"
        );

        // The control: Pass 3 is still a frustum test, so facing away darkens g3.
        let away = Mat4::perspective_rh(0.9, 16.0 / 9.0, 0.1, 1000.0)
            * Mat4::look_at_rh(
                bevy::math::Vec3::new(0.0, 1.0, 3.0),
                bevy::math::Vec3::new(32.0, 1.0, 10.0),
                bevy::math::Vec3::Y,
            );
        let behind = compute_pvs_traced(
            &model,
            [-3.0, 0.0, 1.0],
            None,
            &away,
            &Affine3A::IDENTITY,
            &mut (),
        );
        assert!(
            !behind.visible[3],
            "a callback group behind the camera is still frustum-culled"
        );

        // The outside leg draws it too: an eye with no floor under it seeds only `0x8` groups, and
        // g3, with no portal refs, is Pass 3's alone.
        let outside = compute_pvs_traced(
            &model,
            [-3.0, 0.0, 500.0],
            None,
            &clip,
            &Affine3A::IDENTITY,
            &mut (),
        );
        assert!(
            outside.visible[3],
            "the callback arm belongs to BOTH legs — gating it on the inside leg left 20 of the 24 \
             real groups undrawable from anywhere"
        );
    }

    /// A portal-less model floods only when a group is outside the `0x10008` seed set; from
    /// outside, its interior group stays dark (`ND_WinterOrc_Wall`: `0x8` shell, `0x2000` core).
    #[test]
    fn a_portal_less_interior_group_is_dark_from_outside() {
        let mut model = doorway_model();
        model.portal_refs.clear();
        model.portal_infos.clear();
        for g in &mut model.group_nav {
            g.ref_count = 0;
        }
        assert!(floods(&model), "g0 and g4 are 0x2000 alone");
        // From high above and off to the side, so no floor is under the eye, looking at the
        // model: WoW (-3, 200, 500) is Bevy (-200, 500, 3), and every box is in the frustum.
        let clip = Mat4::perspective_rh(1.5, 1.0, 0.1, 2000.0)
            * Mat4::look_at_rh(
                bevy::math::Vec3::new(-200.0, 500.0, 3.0),
                bevy::math::Vec3::ZERO,
                bevy::math::Vec3::Y,
            );
        let pvs = compute_pvs_traced(
            &model,
            [-3.0, 200.0, 500.0],
            None,
            &clip,
            &Affine3A::IDENTITY,
            &mut (),
        );
        assert_eq!(
            pvs.visible,
            vec![false, true, true, true, false],
            "the outside leg draws the 0x8 shells and never reaches an interior group"
        );

        // Outside groups alone: nothing for the flood to narrow.
        for g in &mut model.group_nav {
            g.flags |= EXTERIOR;
        }
        assert!(!floods(&model));
        model.group_nav[0].flags = CALLBACK_PASS;
        assert!(
            !floods(&model),
            "a callback group is drawn from outside too"
        );
    }

    /// An interior room `g0` (floor at z=0, the seed) whose doorway `p0` (WoW x=0, y ∈ [-0.5,0.5],
    /// z ∈ [0,2]) opens onto exterior `g1`, two portal-disconnected exterior shells, `g2` ahead
    /// through the opening and `g3` 30 yd aside, and `g4`, reached only through `g2`.
    fn doorway_model() -> WmoModel {
        let nav = |flags: u32, min: [f32; 3], max: [f32; 3], ref_start: u16, ref_count: u16| {
            WmoGroupNav {
                flags,
                bbox_min: min,
                bbox_max: max,
                ref_start,
                ref_count,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }
        };
        let floor = |z: f32| {
            vec![
                [[-10.0, -10.0, z], [0.0, -10.0, z], [0.0, 10.0, z]],
                [[-10.0, -10.0, z], [0.0, 10.0, z], [-10.0, 10.0, z]],
            ]
        };
        WmoModel {
            portal_vertices: vec![
                [0.0, -0.5, 0.0],
                [0.0, 0.5, 0.0],
                [0.0, 0.5, 2.0],
                [0.0, -0.5, 2.0],
                // p1, the back door of g2 and g4's only way in.
                [6.0, -0.5, 0.0],
                [6.0, 0.5, 0.0],
                [6.0, 0.5, 2.0],
                [6.0, -0.5, 2.0],
            ],
            portal_infos: vec![
                WmoPortalInfo {
                    start_vertex: 0,
                    count: 4,
                    plane: [1.0, 0.0, 0.0, 0.0],
                },
                WmoPortalInfo {
                    start_vertex: 4,
                    count: 4,
                    plane: [1.0, 0.0, 0.0, -6.0],
                },
            ],
            // g0 ↔ g1, `side = -1` putting the eye at x < 0 on the entering half-space; then
            // g2 ↔ g4 through p1, reachable only by Pass 2 admitting g2 and walking on.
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
                WmoPortalRef {
                    portal: 1,
                    group: 4,
                    side: -1,
                },
                WmoPortalRef {
                    portal: 1,
                    group: 2,
                    side: 1,
                },
            ],
            group_nav: vec![
                nav(0x2000, [-10.0, -10.0, 0.0], [0.0, 10.0, 3.0], 0, 1),
                nav(EXTERIOR, [1.0, -0.5, 0.0], [5.0, 0.5, 2.0], 1, 1),
                nav(EXTERIOR, [2.0, -0.5, 0.0], [6.0, 0.5, 2.0], 2, 1),
                nav(EXTERIOR, [2.0, 30.0, 0.0], [6.0, 34.0, 2.0], 0, 0),
                nav(0x2000, [7.0, -0.5, 0.0], [11.0, 0.5, 2.0], 3, 1),
            ],
            group_collision_tris: vec![floor(0.0), Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            ..portal_model()
        }
    }

    /// A bare model with one vertical doorway portal in the WoW x=0 plane, y and z in [-1,1].
    fn portal_model() -> WmoModel {
        WmoModel {
            wmo_id: 0,
            hash: 0,
            root_bbox: None,
            convex_volume: Vec::new(),
            submeshes: Vec::new(),
            submesh_group: Vec::new(),
            portal_vertices: vec![
                [0.0, -1.0, -1.0],
                [0.0, 1.0, -1.0],
                [0.0, 1.0, 1.0],
                [0.0, -1.0, 1.0],
            ],
            portal_infos: vec![WmoPortalInfo {
                start_vertex: 0,
                count: 4,
                plane: [1.0, 0.0, 0.0, 0.0],
            }],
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

    /// Runs the frame's portal flood (`compute_wmo_pvs`) over the stairwell placed at the origin, the camera in the taproom (g1) over the stairwell (g0) looking along WoW +X.
    fn flooded_stairwell() -> (World, Entity, Mat4) {
        use bevy::camera::{CameraProjection, PerspectiveProjection};
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        world.init_resource::<Assets<AdtTile>>();
        world.init_resource::<TerrainStreamer>();
        world.init_resource::<WmoCullProbe>();
        world.init_resource::<CameraWmoFog>();
        world.init_resource::<CameraInteriorClaim>();
        world.init_resource::<ExteriorWindows>();
        world.init_resource::<SortPortalView>();
        world.init_resource::<ScenePortalViews>();
        world.init_resource::<OcclusionQueries>();
        world.init_resource::<Messages<AssetEvent<WmoModel>>>();
        let handle = world
            .resource_mut::<Assets<WmoModel>>()
            .add(stairwell_model());
        let camera = Transform::from_translation(wow_to_bevy([0.0, 0.0, 12.0]))
            .looking_to(wow_to_bevy([1.0, 0.0, 0.0]), Vec3::Y);
        let projection = PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        };
        let clip = projection.get_clip_from_view() * camera.to_matrix().inverse();
        world.spawn((
            WorldCamera,
            GlobalTransform::from(camera),
            Projection::Perspective(projection),
        ));
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true, true],
                interior_fog: vec![false, false],
                liquid_visited: vec![false, false],
                views: Vec::new(),
                flooded: vec![None, None],
            })
            .id();
        world
            .run_system_once(compute_wmo_pvs)
            .expect("the flood runs");
        (world, building, clip)
    }

    /// Under a still camera a ship's move walks it and the viewer's building alone, and leaves every
    /// set as a walk of them all does.
    #[test]
    fn a_moved_placement_is_walked_without_the_ones_that_stood() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, building, _) = flooded_stairwell();
        let mut place = |x: f32| {
            let held = world.get::<WmoPortalInstance>(building).unwrap();
            let instance = WmoPortalInstance {
                handle: held.handle.clone(),
                world_from_local: Affine3A::from_translation(wow_to_bevy([x, 0.0, 0.0])),
                name_set: 0,
                visible: vec![true; 2],
                interior_fog: vec![false; 2],
                liquid_visited: vec![false; 2],
                views: Vec::new(),
                flooded: vec![None; 2],
            };
            world.spawn(instance).id()
        };
        let (stands, ship) = (place(200.0), place(400.0));
        world.entity_mut(ship).insert(WmoMovedPlacement);
        let pass = world.register_system(compute_wmo_pvs);
        // Runs the pass over marked views, and says which placements it walked: a walk clears them.
        const MARKED: usize = 1000;
        let walked = |world: &mut World| {
            let viewers = world.get::<WmoPortalInstance>(building).unwrap();
            let mark = *viewers.views.first().expect("the viewer's room");
            let held = [building, stands, ship].map(|e| {
                let mut inst = world.get_mut::<WmoPortalInstance>(e).unwrap();
                let views = &mut inst.bypass_change_detection().views;
                (e, std::mem::replace(views, vec![mark; MARKED]))
            });
            world.run_system(pass).unwrap();
            held.map(|(e, held)| {
                let mut inst = world.get_mut::<WmoPortalInstance>(e).unwrap();
                let views = &mut inst.bypass_change_detection().views;
                let walked = views.len() != MARKED;
                if !walked {
                    *views = held;
                }
                walked
            })
        };
        world.run_system(pass).unwrap();

        let mut moved = world.get_mut::<WmoPortalInstance>(ship).unwrap();
        moved
            .bypass_change_detection()
            .world_from_local
            .translation
            .y += 5.0;
        world
            .get_mut::<WmoMovedPlacement>(ship)
            .unwrap()
            .set_changed();
        assert_eq!(walked(&mut world), [true, false, true]);
        assert_eq!(walked(&mut world), [false; 3], "nothing moved");

        let sets = |world: &World| {
            [building, stands, ship].map(|e| {
                let inst = world.get::<WmoPortalInstance>(e).unwrap();
                (
                    inst.visible.clone(),
                    inst.interior_fog.clone(),
                    inst.views.len(),
                )
            })
        };
        world
            .get_mut::<WmoMovedPlacement>(ship)
            .unwrap()
            .set_changed();
        world.run_system(pass).unwrap();
        let skipped = sets(&world);
        world.run_system_once(compute_wmo_pvs).unwrap();
        assert_eq!(skipped, sets(&world));

        // A moved camera walks them all.
        let mut camera = world.query_filtered::<&mut GlobalTransform, With<WorldCamera>>();
        *camera.single_mut(&mut world).unwrap() = GlobalTransform::from_xyz(0.0, 12.0, -0.5);
        assert_eq!(walked(&mut world), [true; 3]);
    }

    /// An interior doodad host of `group` at a WoW point.
    fn room_doodad(
        building: Entity,
        group: u16,
        at: [f32; 3],
    ) -> crate::doodad_anim::DoodadAnimHost {
        let mut fade = crate::particles::EmitterFade::sphere(0.5, wow_to_bevy(at));
        fade.instance = Some(building);
        fade.room = Some(WmoGroupVis {
            instance: building,
            groups: [group].as_slice().into(),
        });
        crate::doodad_anim::DoodadAnimHost {
            meshes: Vec::new(),
            fade,
            clip: None,
            armed_at: 0.0,
            window_hi: f32::NEG_INFINITY,
            anim_id: None,
            linked: false,
            kept: true,
            active: true,
            drawn: true,
            parked_at: 0.0,
            fade_out: None,
        }
    }

    /// The room walk takes the groups in the order the portal walk reached them (`0x799310`, tail link `0x799366`): the taproom (g1) before the stairwell (g0), so g1's doodad is set first and its key fires last.
    #[test]
    fn the_room_walk_sets_the_first_visited_rooms_doodad_before_a_lower_group_index() {
        use crate::scene_list::{doodad_step, DoodadOrder, SceneRooms, SetStep, SortView};
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, building, clip) = flooded_stairwell();
        let visits: Vec<u16> = world
            .get::<WmoPortalInstance>(building)
            .expect("the placement")
            .views
            .iter()
            .map(|v| v.group)
            .collect();
        assert_eq!(
            visits.first(),
            Some(&1),
            "the flood enters the taproom before the stairwell: {visits:?}"
        );
        assert!(visits.contains(&0), "and reaches the stairwell: {visits:?}");
        let stair = room_doodad(building, 0, [2.0, 0.0, 5.0]);
        let tap = room_doodad(building, 1, [2.0, 0.0, 15.0]);
        let order = DoodadOrder::listed(&[0]);
        let view = SortView::new(wow_to_bevy([0.0, 0.0, 12.0]), wow_to_bevy([1.0, 0.0, 0.0]));
        let camera = GlobalTransform::from(
            Transform::from_translation(wow_to_bevy([0.0, 0.0, 12.0]))
                .looking_to(wow_to_bevy([1.0, 0.0, 0.0]), Vec3::Y),
        );
        let frustum = Frustum::from_clip_from_world(&clip);
        let (stair_step, tap_step): (SetStep, SetStep) = world
            .run_system_once(move |rooms: SceneRooms| {
                let cull = crate::scene_list::SceneCull::new(&camera, &frustum, 1000.0);
                let set = |step: crate::scene_list::ModelStep| {
                    step.set()
                        .unwrap_or_else(|| panic!("expected a set step, got {step:?}"))
                };
                (
                    set(doodad_step(
                        &stair,
                        Some(&order),
                        None,
                        &view,
                        &cull,
                        &rooms.area_order(&view),
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut crate::scene_list::GroupCulls::default(),
                    )),
                    set(doodad_step(
                        &tap,
                        Some(&order),
                        None,
                        &view,
                        &cull,
                        &rooms.area_order(&view),
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut crate::scene_list::GroupCulls::default(),
                    )),
                )
            })
            .expect("the step system runs");
        assert!(
            matches!(stair_step, SetStep::Room(..)) && matches!(tap_step, SetStep::Room(..)),
            "both doodads are the room walk's: {stair_step:?} {tap_step:?}"
        );
        assert!(
            tap_step < stair_step,
            "the taproom is visited first, so its doodad is set first: {tap_step:?} {stair_step:?}"
        );
    }

    /// An object linked into both rooms is set by the first group the walk reaches whose carried views keep its sphere (`0x793270` per group in visit order, guard `0x7932c4`): the taproom (g1), though its claim names the stairwell (g0).
    #[test]
    fn an_object_in_two_rooms_is_set_by_the_room_the_walk_reaches_first() {
        use crate::scene_list::{
            object_step, MapLinkOrder, Placed, SceneCull, SceneRooms, SetStep, SortView,
        };
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, building, clip) = flooded_stairwell();
        let eye = wow_to_bevy([0.0, 0.0, 12.0]);
        let camera = GlobalTransform::from(
            Transform::from_translation(eye).looking_to(wow_to_bevy([1.0, 0.0, 0.0]), Vec3::Y),
        );
        let frustum = Frustum::from_clip_from_world(&clip);
        // On the stairwell's rim, in both rooms' full-screen views.
        let at = Placed {
            world_box: (Vec3::new(3.0, -1.0, 9.0), Vec3::new(5.0, 1.0, 11.0)),
            centre: wow_to_bevy([4.0, 0.0, 10.0]),
            radius: 1.0,
        };
        let claim = UnitWmoRoom::claimed_with(
            WmoRoom {
                instance: building,
                group: 0,
            },
            &[1],
        );
        let step = world
            .run_system_once(move |rooms: SceneRooms| {
                let view = SortView::of_camera(&camera);
                let cull = SceneCull::new(&camera, &frustum, 1000.0);
                object_step(
                    &view,
                    &cull,
                    &at,
                    MapLinkOrder(-1),
                    Some(&claim),
                    false,
                    &rooms,
                    &crate::occlusion::OcclusionQueries::default(),
                    &mut crate::scene_list::GroupCulls::default(),
                )
            })
            .expect("the step system runs");
        let crate::scene_list::ModelStep::Set(SetStep::Room(_, rank, group, ..)) = step else {
            panic!("the room walk sets it: {step:?}");
        };
        assert_eq!(
            (rank, group),
            (0, 1),
            "the first visited room, the taproom, takes it"
        );
    }

    /// Runs the frame's flood (`compute_wmo_pvs`) over `model` at the origin from the camera at
    /// `eye` looking along WoW +X, returning the published sort-portal view (`0xadf58c`).
    fn sort_portal_of(model: WmoModel, eye: [f32; 3]) -> SortPortalView {
        *walked(model, eye, &[]).0.resource::<SortPortalView>()
    }

    /// The world after the frame's flood over `model` at the origin from the camera at `eye` looking
    /// along WoW +X, under the occlusion volumes `table`, and the placement.
    fn walked(
        model: WmoModel,
        eye: [f32; 3],
        table: &'static [crate::occlusion::VolumeDef],
    ) -> (World, Entity) {
        use bevy::camera::PerspectiveProjection;
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        world.init_resource::<Assets<AdtTile>>();
        world.init_resource::<TerrainStreamer>();
        world.init_resource::<WmoCullProbe>();
        world.init_resource::<CameraWmoFog>();
        world.init_resource::<CameraInteriorClaim>();
        world.init_resource::<ExteriorWindows>();
        world.init_resource::<SortPortalView>();
        world.init_resource::<ScenePortalViews>();
        world.init_resource::<OcclusionQueries>();
        world
            .resource_mut::<OcclusionQueries>()
            .set_tables(table, &[]);
        world.init_resource::<Messages<AssetEvent<WmoModel>>>();
        let groups = model.group_nav.len();
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        let camera = Transform::from_translation(wow_to_bevy(eye))
            .looking_to(wow_to_bevy([1.0, 0.0, 0.0]), Vec3::Y);
        let projection = PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        };
        world.spawn((
            WorldCamera,
            GlobalTransform::from(camera),
            Projection::Perspective(projection),
        ));
        let placed = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true; groups],
                interior_fog: vec![false; groups],
                liquid_visited: vec![false; groups],
                views: Vec::new(),
                flooded: vec![None; groups],
            })
            .id();
        world
            .run_system_once(compute_wmo_pvs)
            .expect("the flood runs");
        (world, placed)
    }

    /// An exterior shell (g0) at x 0 to 5 with a doorway in its x = 0 face onto a room (g1), whose
    /// own doorway at x = 4 leads to a second room (g2), and `more` refs of the shell's after it.
    fn shell_model(room_flags: u32, more: &[WmoPortalRef]) -> WmoModel {
        let nav = |flags: u32, lo: f32, hi: f32, ref_start: u16, ref_count: u16| WmoGroupNav {
            flags,
            bbox_min: [lo, -4.0, 0.0],
            bbox_max: [hi, 4.0, 4.0],
            ref_start,
            ref_count,
            area_table_id: 0,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        };
        let door = |x: f32| [[x, -1.0, 0.0], [x, 1.0, 0.0], [x, 1.0, 2.0], [x, -1.0, 2.0]];
        let info = |start_vertex: u16, d: f32| WmoPortalInfo {
            start_vertex,
            count: 4,
            plane: [1.0, 0.0, 0.0, d],
        };
        let onto = |portal: u16, group: u16| WmoPortalRef {
            portal,
            group,
            side: -1,
        };
        let mut portal_refs = vec![onto(0, 1)];
        portal_refs.extend_from_slice(more);
        portal_refs.push(onto(1, 2));
        let shell_refs = 1 + more.len() as u16;
        WmoModel {
            portal_vertices: [door(0.0), door(4.0)].concat(),
            portal_infos: vec![info(0, 0.0), info(4, -4.0)],
            portal_refs,
            group_nav: vec![
                nav(EXTERIOR, 0.0, 5.0, 0, shell_refs),
                nav(room_flags, 0.0, 4.0, shell_refs, 1),
                nav(0x2000, 4.0, 8.0, 0, 0),
            ],
            group_collision_tris: vec![Vec::new(); 3],
            ..portal_model()
        }
    }

    /// A doorway an exterior group looks in through is recorded with its own clipped polygon
    /// (`0x7a9200` at `0x7ac416`, `0x795d20` at `0x7ac650`), the doorway behind it is not, and
    /// outdoors the sky is drawn.
    #[test]
    fn a_doorway_seen_from_outside_records_its_view() {
        let (world, placed) = walked(shell_model(0x2000, &[]), [-3.0, 0.0, 1.0], &[]);
        let doorways = &world.get::<ExteriorDoorways>(placed).unwrap().0;
        assert_eq!(doorways.len(), 1, "the shell's own doorway: {doorways:?}");
        assert_eq!(doorways[0].root, 0);
        // 2 yd wide and tall, 3.01 yd ahead of a square 90 degree view.
        let edge = 1.0 / (3.0 + VIEW_OFFSET);
        assert_eq!(doorways[0].verts.len(), 4);
        for [x, y] in &doorways[0].verts {
            assert!((x.abs() - edge).abs() < 1e-4 && (y.abs() - edge).abs() < 1e-4);
        }
        assert_eq!(
            *world.resource::<ScenePortalViews>(),
            ScenePortalViews::default(),
            "outdoors: the whole screen, and no exterior view"
        );
    }

    /// A ref of the exterior group facing away covers the whole screen (`0x7ac261`-`0x7ac291`), so
    /// none of the walk's doorways is pushed; nor is one onto an outdoor-lit group (`0x140`).
    #[test]
    fn a_covered_or_outdoor_lit_doorway_records_no_view() {
        let away = WmoPortalRef {
            portal: 1,
            group: 2,
            side: 1,
        };
        for model in [shell_model(0x2000, &[away]), shell_model(EXTERIOR_LIT, &[])] {
            let (world, placed) = walked(model, [-3.0, 0.0, 1.0], &[]);
            assert!(
                world.get::<WmoPortalInstance>(placed).unwrap().visible[1],
                "the room is entered all the same"
            );
            assert!(world.get::<ExteriorDoorways>(placed).unwrap().0.is_empty());
        }
    }

    /// The vertices of a wall across the view at x = -1, on either side of the sight line or before
    /// the doorway.
    const BEFORE: &[crate::occlusion::VolumeDef] = &[crate::occlusion::VolumeDef {
        map_id: 0,
        flags: 1,
        verts: &[
            [-1.0, -3.0, -2.0],
            [-1.0, 3.0, -2.0],
            [-1.0, 3.0, 5.0],
            [-1.0, -3.0, 5.0],
        ],
    }];
    const BESIDE: &[crate::occlusion::VolumeDef] = &[crate::occlusion::VolumeDef {
        map_id: 0,
        flags: 1,
        verts: &[
            [-1.0, 0.0, -2.0],
            [-1.0, 3.0, -2.0],
            [-1.0, 3.0, 5.0],
            [-1.0, 0.0, 5.0],
        ],
    }];

    /// From outside, a doorway an occlusion volume hides is not walked through (`0x7ccfa0` at
    /// `0x7a86b2`), and records no view; one the volume only half covers is, as with no volume.
    #[test]
    fn a_doorway_behind_an_occlusion_volume_is_not_entered() {
        for (table, entered) in [(&[][..], true), (BESIDE, true), (BEFORE, false)] {
            let (world, placed) = walked(shell_model(0x2000, &[]), [-3.0, 0.0, 1.0], table);
            let inst = world.get::<WmoPortalInstance>(placed).unwrap();
            assert_eq!(inst.visible, [true, entered, entered]);
            let doorways = &world.get::<ExteriorDoorways>(placed).unwrap().0;
            assert_eq!(doorways.len(), usize::from(entered));
        }
    }

    /// The viewer's own walk runs with the volumes cleared (`0x7cd910`), ahead of their build in the
    /// sort-table cull it narrows: a volume across its room hides none of its doorways.
    #[test]
    fn the_viewers_own_walk_asks_no_occlusion_volume() {
        let eye = [-3.0, 0.0, 1.0];
        let free = walked(two_windows_model(false), eye, &[]);
        let behind = walked(two_windows_model(false), eye, BEFORE);
        let seen = |(world, placed): &(World, Entity)| {
            let views = world.resource::<ScenePortalViews>().clone();
            let visible = &world.get::<WmoPortalInstance>(*placed).unwrap().visible;
            (views, visible[1])
        };
        assert_eq!(seen(&free), seen(&behind));
        assert!(seen(&free).1);
    }

    /// Indoors each doorway onto the open (`0x50148`) opens an exterior view of its whole polygon
    /// (`0x795d00` at `0x7a9058`), the world rect their union (`0x790ab0`); a room with none
    /// has no world rect, so the scene draws no sky (`0x79ac3f`-`0x79ac4c`).
    #[test]
    fn a_room_draws_the_sky_only_with_an_outdoor_doorway_in_view() {
        let eye = [-3.0, 0.0, 1.0];
        let (world, _) = walked(two_windows_model(false), eye, &[]);
        let views = world.resource::<ScenePortalViews>();
        assert!(views.sky());
        assert_eq!(views.exterior.len(), 2, "the two outdoor doorways");
        // The upper doorway at x = 0 spans y 0 to 2, WoW's left half of the screen.
        let edge = 1.0 / (3.0 + VIEW_OFFSET);
        let world_rect = views.world.unwrap();
        assert!((world_rect[1] - (1.0 - edge) * 0.5).abs() < 1e-4);
        assert!((world_rect[3] - (1.0 + edge) * 0.5).abs() < 1e-4);
        for view in &views.exterior {
            assert!(world_rect[0] <= view[0] && world_rect[2] >= view[2]);
        }

        let mut sealed = two_windows_model(false);
        for group in [2, 3] {
            sealed.group_nav[group].flags = 0x2000;
        }
        let (world, _) = walked(sealed, eye, &[]);
        assert!(!world.resource::<ScenePortalViews>().sky());

        // An outdoor-lit group opens the sky but not the sort table's cull (`0x7a9069`).
        let mut lit = two_windows_model(false);
        for group in [2, 3] {
            lit.group_nav[group].flags = EXTERIOR_LIT;
        }
        let (world, _) = walked(lit, eye, &[]);
        assert!(world.resource::<ScenePortalViews>().sky());
        assert!(!world.resource::<SortPortalView>().cull_runs());

        // A room open to the sky itself sees all of it (`0x795d40`).
        let mut open = two_windows_model(false);
        open.group_nav[0].flags = EXTERIOR_LIT;
        let (world, _) = walked(open, eye, &[]);
        assert_eq!(world.resource::<ScenePortalViews>().world, Some(FULL_VIEW));
    }

    /// The viewer's locate over several placements (`0x7d59b0`): the nearest crossing takes the
    /// slot, an exterior group's leaves it empty, a portal wins a tie, and a moved placement fills
    /// a slot of its own, or the viewer's when no map placement holds the eye.
    #[test]
    fn the_viewers_placement_is_the_nearest_crossings() {
        let entity = |i| Entity::from_raw_u32(i).expect("valid entity id");
        let hit = |i: u32, moved: bool, depth: f32| {
            let seeds = DownRaySeeds {
                in_group: Some(i as usize),
                across: None,
            };
            let hit = ViewerHit {
                seeds,
                depth,
                portal: false,
                exterior: false,
            };
            (entity(i), moved, hit)
        };
        let located = |hits: &[(Entity, bool, ViewerHit)]| {
            let at = ViewerPlacements::of(hits);
            (at.viewer.map(|v| v.0), at.moved.map(|m| m.0))
        };
        let (cellar, cave, ship) = (hit(1, false, 2.0), hit(2, false, 9.0), hit(3, true, 4.0));
        assert_eq!(located(&[]), (None, None));
        assert_eq!(located(&[cave, cellar]), (Some(entity(1)), None));
        assert_eq!(
            located(&[cave, ship, cellar]),
            (Some(entity(1)), Some(entity(3)))
        );
        assert_eq!(
            located(&[ship]),
            (Some(entity(3)), None),
            "alone it is the viewer's"
        );
        let mut bridge = hit(4, false, 1.0);
        bridge.2.exterior = true;
        assert_eq!(
            located(&[cave, bridge]),
            (None, None),
            "an exterior floor over the cave's is outdoors"
        );
        assert_eq!(located(&[bridge, ship]), (Some(entity(3)), None));
        let mut doorway = hit(5, false, 2.0 + NEAREST_TIE_EPS * 0.5);
        assert_eq!(located(&[cellar, doorway]), (Some(entity(1)), None));
        doorway.2.portal = true;
        assert_eq!(located(&[cellar, doorway]), (Some(entity(5)), None));
    }

    /// The sort-table cull's portal view (`0xadf58c`): indoors the farthest exterior-destination
    /// doorway's plane distance (`0xadf59c`, `0x7a70d0`) over the first-pushed portal views
    /// (`0x7a8f20`), with their merged screen rect.
    #[test]
    fn the_sort_portal_view_reads_the_exterior_doorways_depth() {
        let view = sort_portal_of(two_windows_model(false), [-3.0, 0.0, 1.0]);
        assert!(view.inside, "the camera is inside the building");
        assert!(
            (view.view_depth - 3.5).abs() < 1e-4,
            "the farthest exterior doorway at x = 0.5 is 3.5 yd ahead: got {}",
            view.view_depth
        );
        assert!(view.rect[2] > view.rect[0] && view.rect[3] > view.rect[1]);
        assert!(view.cull_runs(), "a portal view keeps the sort-table cull");
    }

    /// The sort-portal view's rect is the doorway's clipped window rect, not its own wider screen
    /// projection: `0x7a8f20` bounds one rect from the clipped portal vertices (`0x7a9019`-
    /// `0x7a9049`) and hands it to `0x795d00`, `0x790ab0` and, under `0x10008`, `0x790ad0`.
    #[test]
    fn the_sort_portal_view_rect_is_the_clipped_doorway_window() {
        use bevy::camera::CameraProjection;
        let mut model = two_windows_model(false);
        // Widen g1's exterior doorway (portal 2) past the lower doorway's carried rect, so its
        // own screen projection reaches outside the window the flood clips it to.
        model.portal_vertices[8..12].copy_from_slice(&[
            [0.5, -3.0, 0.0],
            [0.5, 1.0, 0.0],
            [0.5, 1.0, 2.0],
            [0.5, -3.0, 2.0],
        ]);
        let eye = [-3.0, 0.0, 1.0];
        let camera = Transform::from_translation(wow_to_bevy(eye))
            .looking_to(wow_to_bevy([1.0, 0.0, 0.0]), Vec3::Y);
        let projection = bevy::camera::PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        };
        let clip = projection.get_clip_from_view() * camera.to_matrix().inverse();
        let pvs = compute_pvs_traced(&model, eye, None, &clip, &Affine3A::IDENTITY, &mut ());
        let view = sort_portal_of(model.clone(), eye);
        let rect_of = |portal: usize| {
            intersect_rect(
                FULL_SCREEN,
                portal_screen_rect(
                    &model,
                    &model.portal_infos[portal],
                    &clip,
                    &Affine3A::IDENTITY,
                )
                .expect("portal in view keeps a rect"),
            )
            .expect("portal overlaps the screen")
        };
        let lower = rect_of(0);
        let own = rect_of(2);
        let child = intersect_rect(lower, own).expect("the nested doorway overlaps");
        assert!(
            own[2] > child[2] + 0.1,
            "the nested portal's own rect reaches past the carried rect: {own:?} vs {child:?}"
        );
        assert_eq!(
            pvs.windows.len(),
            2,
            "the nested and the upper doorway each open a window"
        );
        let expected = pvs.windows.iter().fold(
            [f32::MAX, f32::MAX, f32::MIN, f32::MIN],
            |mut acc, &[x0, y0, x1, y1]| {
                acc[0] = acc[0].min((x0 + 1.0) * 0.5);
                acc[1] = acc[1].min((y0 + 1.0) * 0.5);
                acc[2] = acc[2].max((x1 + 1.0) * 0.5);
                acc[3] = acc[3].max((y1 + 1.0) * 0.5);
                acc
            },
        );
        for i in 0..4 {
            assert!(
                (view.rect[i] - expected[i]).abs() < 1e-5,
                "rect {i}: got {} expected {expected:?} from windows {:?}",
                view.rect[i],
                pvs.windows
            );
        }
        assert!(
            view.rect[2] < (own[2] + 1.0) * 0.5 - 0.05,
            "the unclipped nested portal rect would have widened the right edge: got {}",
            view.rect[2]
        );
    }

    /// Indoors with no exterior portal view reached, the published depth stays negative and the
    /// sort table is cleared (`0x79aa42`, `0x79aa67`).
    #[test]
    fn a_sealed_room_publishes_no_portal_view_and_clears_the_sort_table() {
        let mut model = two_windows_model(false);
        model.portal_refs.clear();
        let view = sort_portal_of(model, [-3.0, 0.0, 1.0]);
        assert!(view.inside);
        assert_eq!(view.view_depth, -1.0);
        assert!(!view.cull_runs());
    }
}
