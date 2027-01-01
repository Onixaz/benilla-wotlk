//! The portal lists the scene render draws ahead of the sky (`0x796c10` at `0x79ac78`), so no sky
//! or horizon shows through a building.
//!
//! From a room, what lies outside every exterior portal view takes the room's fog colour; from
//! outside, each doorway an exterior group looks in through takes the scene's. Both are drawn at
//! the depth of the far wall, over the horizon and under the detailed world, and write it, so the
//! sky's own far depth fails behind them.

use bevy::camera::Projection;
use bevy::prelude::*;

use benilla_world::lighting::WowLighting;
use benilla_world::particles::buffer::{
    EffectBlend, EffectDrawSpec, EffectFog, EffectLighting, EffectQuads, EffectVertex,
};
use benilla_world::view::{ViewDistance, WorldCamera};
use benilla_world::wmo_portal::{ExteriorDoorways, Rect, ScenePortalViews, FULL_VIEW};

use crate::scene_draw::groups::GroupJudge;
use crate::scene_list::GroupCulls;

/// The paint's distance as a share of the far wall: inside it, where the world shaders stop, and
/// nearer than the horizon, whose depth `wdl.wgsl` holds a thousandth past it.
const PAINT_REACH: f32 = 0.9995;

/// The screen outside every view (`0x7968d0`), as rects in the views' own coordinates.
fn outside(views: &[Rect]) -> Vec<Rect> {
    let mut rest = vec![FULL_VIEW];
    let mut next = Vec::new();
    for &[x0, y0, x1, y1] in views {
        for &piece in &rest {
            let [l, b, r, t] = piece;
            let (x0, y0, x1, y1) = (x0.max(l), y0.max(b), x1.min(r), y1.min(t));
            if x1 <= x0 || y1 <= y0 {
                next.push(piece);
                continue;
            }
            next.extend(
                [
                    [l, b, r, y0],
                    [l, y1, r, t],
                    [l, y0, x0, y1],
                    [x1, y0, r, y1],
                ]
                .into_iter()
                .filter(|[l, b, r, t]| r > l && t > b),
            );
        }
        std::mem::swap(&mut rest, &mut next);
        next.clear();
    }
    rest
}

/// Places NDC points on the plane `reach` ahead of a camera, relative to it in world axes.
struct Screen {
    turn: Quat,
    clip: Mat4,
    reach: f32,
}

impl Screen {
    fn at(&self, [x, y]: [f32; 2]) -> [f32; 3] {
        let view = Vec3::new(
            self.reach * (x + self.clip.z_axis.x) / self.clip.x_axis.x,
            self.reach * (y + self.clip.z_axis.y) / self.clip.y_axis.y,
            -self.reach,
        );
        (self.turn * view).to_array()
    }

    /// Pushes a convex polygon as a fan.
    fn fan(&self, verts: &[[f32; 2]], [r, g, b]: [f32; 3], out: &mut Vec<EffectVertex>) {
        let vertex = |at: [f32; 2]| EffectVertex {
            pos: self.at(at),
            uv: [0.5; 2],
            color: [r, g, b, 1.0],
        };
        for pair in verts.get(1..).unwrap_or(&[]).windows(2) {
            out.extend([vertex(verts[0]), vertex(pair[0]), vertex(pair[1])]);
        }
    }
}

/// Draws the frame's portal lists; a room with no world rect draws neither (`0x79ac3f`-`0x79ac4c`).
pub(crate) fn paint_portal_views(
    views: Res<ScenePortalViews>,
    light: Res<WowLighting>,
    distance: Res<ViewDistance>,
    camera: Query<(Entity, &GlobalTransform, &Projection), With<WorldCamera>>,
    buildings: Query<(Entity, &ExteriorDoorways)>,
    judge: GroupJudge,
    mut groups: ResMut<GroupCulls>,
    mut quads: ResMut<EffectQuads>,
) {
    if !views.sky() {
        return;
    }
    let Ok((cam, at, projection)) = camera.single() else {
        return;
    };
    let screen = Screen {
        turn: at.rotation(),
        clip: projection.get_clip_from_view(),
        reach: distance.farclip * PAINT_REACH,
    };
    let start = quads.begin();
    if !views.exterior.is_empty() {
        for rect in outside(&views.exterior) {
            let [x0, y0, x1, y1] = rect.map(|v| v * 2.0 - 1.0);
            let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
            screen.fan(&corners, light.wmo_fog_color, &mut quads.verts);
        }
    }
    if let Some(frame) = judge.frame() {
        for (building, doorways) in &buildings {
            for doorway in &doorways.0 {
                // The walk that saw it runs from a group the culls kept (`0x7b3a10`).
                if judge.keeps(&mut groups, &frame, building, doorway.root) {
                    screen.fan(&doorway.verts, light.fog_color, &mut quads.verts);
                }
            }
        }
    }
    quads.commit_tris(
        start,
        EffectDrawSpec {
            cam,
            // The engine's own white texel.
            texture: AssetId::default(),
            blend: EffectBlend::Opaque,
            fog: EffectFog::Off,
            lighting: EffectLighting::None,
            anchor: at.translation(),
            bias: benilla_world::sky_order::PORTAL_PAINT_BIAS,
            sort: None,
            raster_bias: 0,
            raster_slope: 0.0,
            cam_relative: true,
            no_depth_test: false,
            main_entity: cam,
            light: None,
            clip: None,
        },
    );
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<ScenePortalViews>().add_systems(
        PostUpdate,
        paint_portal_views
            .in_set(benilla_world::schedule::SceneStep::Sky)
            .before(benilla_world::schedule::SkyDraw::Stars)
            .after(benilla_world::schedule::SceneQueries)
            .after(benilla_world::particles::buffer::begin_effect_frame),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_world::wmo_portal::Doorway;
    use bevy::ecs::system::RunSystemOnce;

    fn area(rects: &[Rect]) -> f32 {
        rects.iter().map(|[l, b, r, t]| (r - l) * (t - b)).sum()
    }

    /// The pieces cover the screen outside the views once: no gap, no overlap, none inside a view.
    #[test]
    fn the_paint_covers_the_screen_outside_every_view_once() {
        let views = [[0.1, 0.2, 0.4, 0.6], [0.3, 0.5, 0.8, 0.9]];
        let rest = outside(&views);
        // The views' union: 0.12 and 0.2, less their 0.01 overlap.
        assert!((area(&rest) - (1.0 - 0.31)).abs() < 1e-5, "{rest:?}");
        let overlap =
            |a: &Rect, b: &Rect| a[0].max(b[0]) < a[2].min(b[2]) && a[1].max(b[1]) < a[3].min(b[3]);
        for (i, piece) in rest.iter().enumerate() {
            assert!(!views.iter().any(|view| overlap(piece, view)));
            assert!(!rest[i + 1..].iter().any(|other| overlap(piece, other)));
        }
        assert!(outside(&[FULL_VIEW]).is_empty());
        assert_eq!(outside(&[]), [FULL_VIEW]);
    }

    /// The frame's paint, as clip-space points and colours.
    fn painted(views: ScenePortalViews, doorways: Vec<Doorway>) -> Vec<(Vec3, [f32; 4])> {
        let mut world = World::new();
        world.init_resource::<Assets<benilla_assets::WmoModel>>();
        world.init_resource::<crate::occlusion::OcclusionQueries>();
        world.init_resource::<benilla_world::wmo_portal::SortPortalView>();
        world.init_resource::<benilla_world::wmo_portal::CameraInteriorClaim>();
        world.init_resource::<GroupCulls>();
        world.init_resource::<EffectQuads>();
        world.insert_resource(views);
        world.insert_resource(ViewDistance {
            farclip: 500.0,
            ..default()
        });
        let mut lighting = WowLighting::default();
        lighting.fog_color = [0.0, 0.0, 1.0];
        lighting.wmo_fog_color = [1.0, 0.0, 0.0];
        world.insert_resource(lighting);
        let at = Transform::from_xyz(40.0, 7.0, -3.0).looking_to(Vec3::new(1.0, 0.3, 0.2), Vec3::Y);
        let projection = Projection::Perspective(PerspectiveProjection {
            fov: 1.0,
            aspect_ratio: 1.6,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
        let clip = projection.get_clip_from_view() * at.to_matrix().inverse();
        world.spawn((WorldCamera, GlobalTransform::from(at), projection));
        // One exterior group about the eye, and one behind it.
        let ahead = at.translation + at.forward() * 20.0;
        let behind = at.translation - at.forward() * 60.0;
        let group_nav = [ahead, behind]
            .map(|centre| {
                let c = benilla_assets::coords::bevy_to_wow(centre);
                benilla_assets::WmoGroupNav {
                    flags: 0x8,
                    bbox_min: c.map(|v| v - 5.0),
                    bbox_max: c.map(|v| v + 5.0),
                    ref_start: 0,
                    ref_count: 0,
                    area_table_id: 0,
                    fog_indices: [0; 4],
                    group_liquid: benilla_formats::NO_GROUP_LIQUID,
                }
            })
            .to_vec();
        let handle = world
            .resource_mut::<Assets<benilla_assets::WmoModel>>()
            .add(benilla_assets::WmoModel {
                group_nav,
                ..Default::default()
            });
        world.spawn((
            benilla_world::wmo_portal::WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true; 2],
                interior_fog: vec![false; 2],
                liquid_visited: vec![false; 2],
                views: Vec::new(),
                flooded: vec![None; 2],
            },
            ExteriorDoorways(doorways),
        ));
        world.run_system_once(paint_portal_views).unwrap();
        world
            .resource::<EffectQuads>()
            .verts
            .iter()
            .map(|v| {
                (
                    clip.project_point3(at.translation + Vec3::from(v.pos)),
                    v.color,
                )
            })
            .collect()
    }

    fn doorway(root: u16) -> Doorway {
        Doorway {
            root,
            verts: vec![[-0.5, -0.25], [0.5, -0.25], [0.25, 0.75]],
        }
    }

    /// A room's exterior views leave the rest of the screen to its own fog, just inside the far wall
    /// (reversed depth: past the horizon's), and a doorway seen from outside takes the scene's fog
    /// over its polygon, if the cull kept the group it is seen from.
    #[test]
    fn each_list_paints_its_own_fog_at_the_far_wall() {
        let left = ScenePortalViews {
            world: Some([0.0, 0.0, 0.5, 1.0]),
            exterior: vec![[0.0, 0.0, 0.5, 1.0]],
        };
        let half = painted(left, Vec::new());
        assert_eq!(half.len(), 6, "one rect, the right half");
        let wall = 0.1 / 500.0;
        for (at, color) in &half {
            assert_eq!(*color, [1.0, 0.0, 0.0, 1.0]);
            assert!((-1e-3..=1.001).contains(&at.x) && (at.y.abs() - 1.0).abs() < 1e-3);
            assert!(at.z > wall && at.z < wall * 1.001, "{at}");
        }

        let seen = painted(ScenePortalViews::default(), vec![doorway(0), doorway(1)]);
        assert_eq!(
            seen.len(),
            3,
            "the doorway of the group behind the eye is not drawn"
        );
        for ((at, color), want) in seen.iter().zip(&doorway(0).verts) {
            assert_eq!(*color, [0.0, 0.0, 1.0, 1.0]);
            assert!((at.truncate() - Vec2::from(*want)).length() < 1e-3);
        }

        let sealed = ScenePortalViews {
            world: None,
            exterior: Vec::new(),
        };
        assert!(painted(sealed, vec![doorway(0)]).is_empty());
    }
}
