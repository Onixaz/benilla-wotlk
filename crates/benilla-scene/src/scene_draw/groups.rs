//! A building batch's verdict: its group's in the exterior-group cull (`0x79a160`).

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_world::view::{ViewDistance, WorldCamera};
use benilla_world::wmo_portal::{CameraInteriorClaim, SortPortalView};

use crate::occlusion::OcclusionQueries;
use crate::scene_list::{CullFrame, GroupCull, GroupCulls, SceneCull, SceneRooms, SortView};

/// The scene cull's inputs a building group no doodad asked about is judged from.
#[derive(SystemParam)]
pub(crate) struct GroupJudge<'w, 's> {
    camera: Query<'w, 's, (&'static GlobalTransform, &'static Projection), With<WorldCamera>>,
    rooms: SceneRooms<'w, 's>,
    pub occlusion: Res<'w, OcclusionQueries>,
    distance: Res<'w, ViewDistance>,
    pub portal: Res<'w, SortPortalView>,
    claim: Res<'w, CameraInteriorClaim>,
}

impl GroupJudge<'_, '_> {
    /// The frame's cull view; `None` without a world camera.
    pub fn frame(&self) -> Option<(SortView, SceneCull)> {
        let (camera, projection) = self.camera.iter().next()?;
        let cull =
            SceneCull::of_camera_with_sort(camera, projection, self.distance.farclip, &self.portal);
        Some((SortView::of_camera(camera), cull))
    }

    /// Whether the cull kept an exterior group, and so walks the portals from it (`0x7b3a10`).
    pub fn keeps(
        &self,
        groups: &mut GroupCulls,
        frame: &(SortView, SceneCull),
        instance: Entity,
        group: u16,
    ) -> bool {
        let frame = CullFrame {
            view: &frame.0,
            cull: &frame.1,
            occlusion: &self.occlusion,
        };
        matches!(
            self.rooms.verdict(instance, group, frame, groups),
            GroupCull::Kept(_) | GroupCull::Late
        )
    }

    /// Whether the scene draws a building batch of `of`'s groups, 12340 drawing the listed groups
    /// alone (`0x7964a0` over `0xcdb080`): `None` leaves it to its box, for an interior group a
    /// walk lists (`0x799366`), one from the viewer's groups or from an exterior group the cull
    /// kept, for the viewer's own building, whose groups it walks from the inside, and for a batch
    /// that names no group.
    pub fn verdict(
        &self,
        groups: &mut GroupCulls,
        frame: &(SortView, SceneCull),
        instance: Entity,
        of: &[u16],
    ) -> Option<bool> {
        if of.is_empty() || self.claim.0.is_some_and(|c| c.room.instance == instance) {
            return None;
        }
        let mut any = Some(false);
        let frame = CullFrame {
            view: &frame.0,
            cull: &frame.1,
            occlusion: &self.occlusion,
        };
        for &g in of {
            match self.rooms.verdict(instance, g, frame, groups) {
                GroupCull::Kept(_) | GroupCull::Late => return Some(true),
                GroupCull::Interior => {
                    if self
                        .rooms
                        .room_visit(instance, g, None, frame, groups)
                        .is_some()
                    {
                        any = None;
                    }
                }
                GroupCull::Unread => any = None,
                GroupCull::Cut => {}
            }
        }
        any
    }
}
