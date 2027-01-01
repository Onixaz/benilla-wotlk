//! WMO room data, interior tracking and portal-cull state: the components and resources read by
//! lighting, weather, liquid, terrain streaming and `benilla-scene`'s portal walk.
//!
//! The portal flood itself (`compute_wmo_pvs`) lives in `benilla-scene::portal_walk`, ordered in
//! [`WmoPvsSet`] after [`WmoInteriorTrack`].

use std::sync::Arc;

mod fog;
mod interior;
mod objects;
mod seed;

pub use crate::schedule::WmoInteriorTrack;
pub use fog::{select_wmo_fog, CameraWmoFog, WmoFogTarget};
#[cfg(test)]
pub(crate) use interior::SyncedLinks;
pub use interior::POSITION_PROBE_LIFT;
#[cfg(test)]
pub(crate) use interior::{clear_link_cast_memo, link_casts_run, LinkCastMemo};
pub(crate) use interior::{column_in_collision_bounds, WmoAreas};
#[cfg(any(test, feature = "test-support"))]
pub use interior::{footprint_sample, matrix_of};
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
#[cfg(any(test, feature = "test-support"))]
pub use seed::area_down_ray;
pub use seed::{down_ray_claim, down_ray_seeds, floor_z_at, viewer_hit, DownRaySeeds, ViewerHit};

use crate::view::WorldCamera;
use benilla_assets::{WmoModel, WmoPortalInfo};
use bevy::camera::primitives::Frustum;
use bevy::camera::Projection;
use bevy::math::Affine3A;
use bevy::prelude::*;

/// MOGP EXTERIOR, an outdoor group: it seeds the outside leg, and a portal onto one opens a window.
pub const EXTERIOR: u32 = 0x8;

/// MOGP EXTERIOR_LIT, an interior-graph group lit as outdoors: the unit light classify takes the
/// exterior leg on `MOGI & 0x48`, the zone-text bit on `0x8` alone. Stormwind's streets (115 of 306
/// groups) and Orgrimmar's valleys are `0x40` without `0x8`.
pub const EXTERIOR_LIT: u32 = 0x40;

/// MOGP bits the object link cast skips (`0x7c2664`): a group flagged `0x410080` takes no link.
const LINK_GROUP_SKIP: u32 = 0x0041_0080;

/// Max drop (yd) for the current-group down-ray, the client's ray length: a floor further below
/// is not the room you are in.
pub const MAX_FLOOR_DROP: f32 = 1760.0;

/// Nearest-crossing accept eps for the portal leg, in yards: a portal crossing this close below
/// the nearest face hit still wins, so a floor-hole portal flips the room. The room search
/// (`0x7d59b0`) compares hit fractions of the 1760 yd ray (`portal - face < 0.0001`), so the
/// window is `1e-4` of [`MAX_FLOOR_DROP`], 0.176 yd.
pub const NEAREST_TIE_EPS: f32 = 1.0e-4 * MAX_FLOOR_DROP;

/// MOGI/MOGP `0x10000`, the callback-pass group: drawn in a third pass against the full camera
/// frustum, gated on nothing, and skipped by Pass 2. Both passes read MOGI;
/// [`benilla_assets::WmoGroupNav::flags`] is MOGP, which differs only by
/// `0x1|0x4|0x200|0x800|0x1000` in all 5219 shipped groups, so the two agree here and on
/// [`EXTERIOR`]. 24 groups carry it: 14 in `stormwind.wmo`, 6 in Dire Maul and the 4 Razorfen
/// enclosing shells.
pub const CALLBACK_PASS: u32 = 0x10000;

/// An NDC rectangle `[min_x, min_y, max_x, max_y]`, the screen frustum the flood carries.
pub type Rect = [f32; 4];

/// Full screen in the render's `[0, 1]` coordinates.
pub const FULL_VIEW: Rect = [0.0, 0.0, 1.0, 1.0];

/// Tag for exterior scene content, gated by the window worklist: ADT doodad placements, the WDL far
/// band, world WMO placements and open-world liquid, each on the drawn object, as a container's box
/// admits everything in it. Never on anything parented to a WMO group, which the portal PVS already
/// culls (a second gate would blank its interior), nor on a net body, which is elected once at its
/// root off `WorldUnit::bound`, nor on terrain, which the render-chunk list draws.
#[derive(Component)]
pub struct ExteriorScene;

/// The sub-frustum for one NDC window rect: a scale and offset on clip space with depth
/// untouched, so the extracted planes bound the window at the camera's own near and far. The
/// exterior walk and the building's own pass build theirs alike.
pub fn window_frustum(rect: Rect, clip_from_world: &Mat4) -> Frustum {
    let [x0, y0, x1, y1] = rect;
    let (w, h) = (x1 - x0, y1 - y0);
    // Column-major: `Mat4::from_cols` takes columns, so the `w`-column carries the offsets.
    let rect_to_ndc = Mat4::from_cols(
        Vec4::new(2.0 / w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 / h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, 1.0, 0.0),
        Vec4::new(-(x0 + x1) / w, -(y0 + y1) / h, 0.0, 1.0),
    );
    Frustum::from_clip_from_world(&(rect_to_ndc * *clip_from_world))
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

impl ExteriorWindows {
    /// The union of the outdoor windows as one clip frustum: `None` when outdoors (unrestricted)
    /// or without a camera, `Some(None)` for a sealed room (no window or zero area), and
    /// `Some(Some(frustum))` when indoors with at least one open window.
    pub fn merged_frustum(
        &self,
        cam: Option<(&GlobalTransform, &Projection)>,
    ) -> Option<Option<Frustum>> {
        let Self::Windows(rects) = self else {
            return None;
        };
        let (cam_t, proj) = cam?;
        let clip_from_world = proj.get_clip_from_view() * cam_t.to_matrix().inverse();
        Some(merged_window(rects).map(|r| window_frustum(r, &clip_from_world)))
    }
}

/// The exterior rect from inside a building: the union of the outdoor windows, as the reference's
/// portal-view merge folds each into the frustum's portal view. `None` with no window, or one that
/// collapsed to no area, which would extract a frustum of NaN planes.
fn merged_window(rects: &[Rect]) -> Option<Rect> {
    let merged = rects
        .iter()
        .copied()
        .reduce(|[a0, b0, a1, b1], [c0, d0, c1, d1]| {
            [a0.min(c0), b0.min(d0), a1.max(c1), b1.max(d1)]
        })?;
    let [x0, y0, x1, y1] = merged;
    (x1 > x0 && y1 > y0).then_some(merged)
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
    pub fn narrowed(&self) -> Option<Rect> {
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
    pub fn inside(views: impl IntoIterator<Item = Rect>) -> Self {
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
    pub instance: Entity,
    pub groups: Arc<[u16]>,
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
    /// Per-group interior-fog gate this frame: `true` draws the group and its doodads with the
    /// building's MFOG triple, `false` with the scene fog. Seeded all-false, which a portal-less
    /// prop keeps.
    pub interior_fog: Vec<bool>,
    /// Per-group ever-visited latch: once the flood visits a group, its MLIQ surface draws for the
    /// rest of the placement's residency, whatever this frame's PVS. Latched by the portal walk;
    /// starts all-false.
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

/// A WMO placement's place in the map object defs' prepare order (`0x7bf120` tail-links defs at
/// `0x7bf1a5`, `0x7b6110` walks them at `0x7b6135`; `0x792ad0` at `0x7b6412` tail-links exterior
/// groups into buckets).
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
/// alone). Written by `benilla-scene`'s portal walk from the flood's own seed; the reference's
/// environment probe picks the WMO group's MLIQ over the ADT liquid on it.
#[derive(Resource, Default, Clone, Copy, PartialEq)]
pub struct CameraInteriorClaim(pub Option<InteriorClaim>);

/// See [`CameraInteriorClaim`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct InteriorClaim {
    /// The room the camera eye is in: the placement and its current group.
    pub room: WmoRoom,
    /// A group with any of `0x148` is in the placement's PVS: the weather flag, so rain shows
    /// through a doorway the camera can see.
    pub exterior_visible: bool,
    /// The moved placement ([`WmoMovedPlacement`]) the eye is in as well (`0xcd87a0`), whose rooms
    /// the render walks ahead of this one's (`0x79a99e`).
    pub moved: Option<Entity>,
}

/// The portal-cull probe: dumped at a broken spot, the seed's evidence and every portal verdict
/// land in a file the audit harness can replay as a fixture.
#[derive(Resource, Default)]
pub struct WmoCullProbe {
    /// Set by the panel's dump button: the file the next compute writes the trace to, then
    /// clears. Always a path handed in, never one this crate builds: a cwd-relative one is the
    /// read-only install folder when the binary runs from there. The panel resolves it under
    /// `benilla-config/Diagnostics/`; `WOW_CULLDUMP=<path>` is the headless spelling.
    pub dump_to: Option<std::path::PathBuf>,
    /// The eye the PVS, the interior claim and the exterior windows were computed from, for
    /// comparison with the pose the frame draws from; a snap is where the two differ.
    pub eye: Vec3,
}

/// Ordering handle so the `Visibility` authority runs after this frame's PVS.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WmoPvsSet;

/// Registers the room/interior tracking half of WMO state; `benilla-scene::portal_walk` adds the
/// per-frame portal flood (`compute_wmo_pvs`) in [`WmoPvsSet`] after [`WmoInteriorTrack`].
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
        .init_resource::<WmoCullProbe>()
        // In `First`: a building spawned mid-frame casts through its untransformed bounds until
        // the next frame stamps it.
        .add_systems(First, interior::stamp_wmo_footprints)
        .add_systems(First, interior::clear_link_cast_memo)
        .add_systems(
            Update,
            // The viewer's locate (`0x795d40` at `0x783381`) claims the groups in the world's
            // update; the portal flood runs from them in the scene render (`0x79a260` at
            // `0x79ab2a`).
            (track_current_interior, track_area_wmo, track_unit_interiors)
                .in_set(WmoInteriorTrack)
                .in_set(WmoPvsSet)
                // On this frame's camera pose: the flood, the claim and the windows key on the eye
                // and decide what the frame may draw.
                .after(crate::view::CameraPoseSet),
        );
    }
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

/// The portal's polygon (WoW model space), or `None` if the span is out of range or under 3.
pub fn portal_poly<'a>(
    portal_vertices: &'a [[f32; 3]],
    info: &WmoPortalInfo,
) -> Option<&'a [[f32; 3]]> {
    let start = info.start_vertex as usize;
    let verts = portal_vertices.get(start..start + info.count as usize)?;
    (verts.len() >= 3).then_some(verts)
}

#[cfg(test)]
mod window_tests {
    use super::*;

    /// The portal-view merge folds the windows into one rect; a window collapsed to no area, or
    /// none at all, admits nothing rather than building a frustum of NaN planes.
    #[test]
    fn the_windows_merge_into_one_rect() {
        assert_eq!(
            merged_window(&[[0.1, -0.5, 0.3, 0.2], [-0.8, -0.2, -0.6, 0.9]]),
            Some([-0.8, -0.5, 0.3, 0.9])
        );
        assert_eq!(merged_window(&[]), None);
        assert_eq!(merged_window(&[[0.5, -1.0, 0.5, 1.0]]), None);
        // No size gate: a sliver still bounds a real volume.
        assert!(merged_window(&[[0.0, -1.0, 0.01, 1.0]]).is_some());
    }
}

#[cfg(test)]
mod plugin_tests {
    use super::*;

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
}
