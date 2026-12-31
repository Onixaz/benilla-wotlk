//! The world's rays: the camera's arm, the mouse pick, a missile's or a particle's ground and the
//! weather, each asked of the map's own data ([`FacetMap`]) through the reference's one trace
//! (`0x77f310`) by the kinds of thing its caller stops at.

use bevy::math::{Dir3, Vec3};

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_movement::camera::{near_plane_trace, NearPlane, SOLID, WATER};
use benilla_movement::map::MapData;
use benilla_movement::ray;

use crate::terrain_stream::FacetMap;

/// The kinds a unit, a missile or a particle has its ground traced by (`0x714b60`, `0x6fcd60`,
/// `0x77f540`): the collision hulls, every face of a building but its details, the terrain and the
/// game objects.
pub const GROUND: u32 = 0x10_0111;

/// How far short of what stopped it the camera's arm ends (yd, `0x606173`-`0x606181`), which leaves
/// the eye on the side it came from.
const ARM_BACKOFF: f32 = 1.0 / 9.0;

/// The least height (yd) between the camera's eye and a liquid's surface (`0xa1ea24`).
const EYE_OFF_WATER: f32 = 2.0 / 9.0;

/// The camera's arm as asked for, before anything stops it.
#[derive(Clone, Copy, Debug)]
pub struct CameraArm {
    /// The pivot it starts at.
    pub from: Vec3,
    /// Straight back from where the camera looks, a unit vector: the ray's way.
    pub back: Vec3,
    /// To the eye, a unit vector: `back`, turned under a vehicle's yaw offset (`0x601d60`).
    pub to_eye: Vec3,
    pub length: f32,
    /// What the head bob moves the eye by.
    pub sway: Vec3,
}

/// What the camera's near plane is traced through (`0x6059e0`): the map's facets and the plane.
#[derive(Clone, Copy)]
pub struct CameraLens<'a> {
    /// The map's own data; `None` with no map held, where the arm's ray is all there is.
    map: Option<&'a dyn MapData>,
    plane: NearPlane,
}

impl<'a> CameraLens<'a> {
    /// The lens of a view `aspect` times as wide as high, its near plane `near` out. The trace takes
    /// the camera's fov as the view's diagonal (`0x605c5b`, `0x6bfe00`), 44° high at 16:9, where the
    /// picture's is 54° (`0x607cb0`).
    pub fn new(map: Option<&'a dyn MapData>, aspect: f32, near: f32) -> Self {
        let fov = crate::view::REFERENCE_CAMERA_FOV / (1.0 + aspect * aspect).sqrt();
        let half_height = near * (fov * 0.5).tan();
        Self {
            map,
            plane: NearPlane {
                distance: near,
                half_height,
                half_width: half_height * aspect,
            },
        }
    }

    /// The near plane's distance from the eye (yd).
    pub fn near(&self) -> f32 {
        self.plane.distance
    }

    /// The arm from `pivot` to `eye`, `arm` long, as far as its near plane goes; `None` where that
    /// meets nothing.
    fn trace(&self, eye: Vec3, pivot: Vec3, arm: f32, water: bool) -> Option<f32> {
        near_plane_trace(
            self.map?,
            to_wow(eye),
            to_wow(pivot),
            arm,
            &self.plane,
            water,
        )
    }
}

/// What a ray met.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    /// Along the ray (yd).
    pub distance: f32,
    pub point: Vec3,
    /// The guid of the transport whose building or hull it is, 0 for anything else.
    pub id: u64,
}

fn to_wow(p: Vec3) -> benilla_movement::math::Vec3 {
    let [x, y, z] = bevy_to_wow(p);
    benilla_movement::math::Vec3::new(x, y, z)
}

/// The world's trace over the map's own data (`0x77f310`), for a task to hold a copy of. With no map
/// it meets nothing.
#[derive(Clone, Copy, Default)]
pub struct WorldTrace<'a>(Option<&'a FacetMap>);

impl<'a> WorldTrace<'a> {
    pub fn new(map: &'a FacetMap) -> Self {
        Self(Some(map))
    }

    /// The first thing of the `kinds` within `reach` along `dir`, from either of its sides.
    pub fn ray(self, from: Vec3, dir: Dir3, reach: f32, kinds: u32) -> Option<RayHit> {
        let to = from + dir * reach;
        let met = ray::cast(self.0?, to_wow(from), to_wow(to), kinds)?;
        Some(hit(met, reach))
    }

    /// What the weather falls on within `reach` under `from` (`0x7ade10`).
    pub(crate) fn weather(self, from: Vec3, reach: f32) -> Option<RayHit> {
        let to = from + Vec3::NEG_Y * reach;
        let met = ray::cast_weather(self.0?, to_wow(from), to_wow(to))?;
        Some(hit(met, reach))
    }
}

fn hit(met: ray::Met, reach: f32) -> RayHit {
    RayHit {
        distance: met.share * reach,
        point: wow_to_bevy([met.point.x, met.point.y, met.point.z]),
        id: met.id,
    }
}

/// The rays the world is asked by, each with the kinds of thing its caller stops at.
#[derive(bevy::ecs::system::SystemParam)]
pub struct WorldCollision<'w> {
    map: Option<bevy::ecs::system::Res<'w, FacetMap>>,
}

impl WorldCollision<'_> {
    /// The trace itself.
    pub fn trace(&self) -> WorldTrace<'_> {
        WorldTrace(self.map.as_deref())
    }

    /// [`WorldTrace::ray`].
    pub fn ray(&self, from: Vec3, dir: Dir3, reach: f32, kinds: u32) -> Option<RayHit> {
        self.trace().ray(from, dir, reach, kinds)
    }

    /// How far along `movement` the first thing of the `kinds` is.
    fn along(&self, from: Vec3, movement: Vec3, kinds: u32) -> Option<f32> {
        let (dir, reach) = Dir3::new_and_length(movement).ok()?;
        self.ray(from, dir, reach, kinds).map(|h| h.distance)
    }

    /// The nearest thing the camera's trace meets along `movement` (`0x605d60`): the solid world, and
    /// with `water` (`cameraWaterCollision`) a liquid's surface.
    pub fn camera_ray(&self, from: Vec3, movement: Vec3, water: bool) -> Option<f32> {
        self.along(from, movement, SOLID | if water { WATER } else { 0 })
    }

    /// How long the camera's `arm` may be, `None` where nothing is in its way (`0x606036`-`0x606198`):
    /// cut at what a ray meets, then to where the near plane there, carried to the pivot, meets
    /// nothing, and [`ARM_BACKOFF`] off a cut arm. An arm inside the near plane is not traced.
    pub fn camera_arm(&self, arm: &CameraArm, lens: &CameraLens, water: bool) -> Option<f32> {
        /// The least length and difference of lengths that count (`0x9f1224`).
        const EPSILON: f32 = 9.536_743e-7;
        if arm.length - lens.near() <= EPSILON {
            return None;
        }
        let ray = self.camera_ray(arm.from, arm.back * arm.length, water);
        let open = ray.unwrap_or(arm.length);
        let eye = arm.from + arm.to_eye * open + arm.sway;
        let traced = (open > EPSILON)
            .then(|| lens.trace(eye, arm.from, open, water))
            .flatten();
        let cut = traced.or(ray)?;
        Some(if (arm.length - cut).abs() > EPSILON {
            (cut - ARM_BACKOFF).max(0.0)
        } else {
            cut
        })
    }

    /// How much of the `rise` over `from` is open to the camera's pivot, `None` for all of it: the
    /// reference's head-room ray (`0x605f00`), which takes the arm's trace mask, the waterline with
    /// `liquid` (`cameraWaterCollision`) included.
    pub fn head_room(&self, from: Vec3, rise: f32, liquid: bool) -> Option<f32> {
        let open = self.camera_ray(from, Vec3::Y * rise, liquid)?;
        Some((open / rise).clamp(0.0, 1.0))
    }

    /// The camera's eye held off every liquid (`0x6061d0`), whatever `cameraWaterCollision` says: an
    /// `eye` seated on the arm from `from` and within [`EYE_OFF_WATER`] of a surface goes that far
    /// off it, on its own side. Where the near plane there meets something solid on its way to `from`,
    /// the eye stays on its arm, cut to what is open (`0x6062a8`). The flag tells an eye moved off
    /// its arm from one left on it.
    pub fn hold_off_water(&self, from: Vec3, eye: Vec3, lens: &CameraLens) -> (Vec3, bool) {
        let over = eye + Vec3::Y * EYE_OFF_WATER;
        let Some(down) = self.along(over, Vec3::NEG_Y * (2.0 * EYE_OFF_WATER), WATER) else {
            return (eye, false);
        };
        let surface = over.y - down;
        let held = if surface < eye.y {
            surface + EYE_OFF_WATER
        } else {
            surface - EYE_OFF_WATER
        };
        let held = Vec3::new(eye.x, held, eye.z);
        let arm = eye - from;
        match lens.trace(held, from, arm.length(), false) {
            Some(open) => (from + arm.normalize_or_zero() * open, false),
            None => (held, true),
        }
    }
}

/// `cameraWaterCollision` is a trace mask: the waterline stops the camera boom only with it set.
#[cfg(test)]
mod liquid_trace_mask {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;

    /// A world holding one level sheet of water at y 0, 12.5 yd wide.
    fn world_with_waterline() -> App {
        flooded(3)
    }

    /// A world under `tiles` liquid tiles each way, at y 0.
    fn flooded(tiles: i32) -> App {
        let mut app = App::new();
        let mut map = FacetMap::default();
        map.add_water(Vec3::ZERO, tiles);
        app.insert_resource(map);
        app
    }

    /// The near plane of a 16:9 view, with no map to trace it through.
    fn lens() -> CameraLens<'static> {
        CameraLens::new(None, 16.0 / 9.0, 0.1)
    }

    /// How far a camera arm along `arm` from `from` may reach.
    fn arm(c: &WorldCollision, from: Vec3, arm: Vec3, water: bool) -> Option<f32> {
        let arm = CameraArm {
            from,
            back: arm.normalize(),
            to_eye: arm.normalize(),
            length: arm.length(),
            sway: Vec3::ZERO,
        };
        c.camera_arm(&arm, &lens(), water)
    }

    /// Drop the camera's arm from above the surface straight onto it.
    fn descend_camera(app: &mut App, liquid: bool) -> Option<f32> {
        app.world_mut()
            .run_system_once(move |c: WorldCollision| {
                arm(&c, Vec3::Y * 3.0, Vec3::Y * -6.0, liquid)
            })
            .expect("system runs")
    }

    /// A waterline at `y = 0` far past the zoom.
    fn flooded_world() -> App {
        flooded(32)
    }

    /// A surface-swimming human male: feet `0.75·h` under the plane, boom rooted at the capsule's
    /// top hemisphere centre, 15 yd of zoom.
    const SURFACE_DEPTH: f32 = 0.75 * 2.031;
    const HEAD_OVER_FEET: f32 = 2.027_777_7 - 1.0 / 3.0;
    const ZOOM: f32 = 15.0;
    /// The settled arm length for a swimmer with feet at `feet_y`, framing `geo`, at `pitch` (+up).
    fn open_arm(app: &mut App, feet_y: f32, geo: (f32, f32), pitch: f32) -> f32 {
        let (head, boom, len) = boom_from(feet_y, geo, pitch);
        app.world_mut()
            .run_system_once(move |c: WorldCollision| arm(&c, head, boom, true).unwrap_or(len))
            .expect("system runs")
    }

    /// `(sweep origin, boom vector, its length)` for a swimmer at `feet_y` framing at `geo`.
    fn boom_from(feet_y: f32, geo: (f32, f32), pitch: f32) -> (Vec3, Vec3, f32) {
        let feet = Vec3::new(0.0, feet_y, 0.0);
        let head = feet + Vec3::Y * geo.1;
        let pivot = feet + Vec3::Y * geo.0;
        let fwd = Quat::from_euler(EulerRot::YXZ, 0.0, pitch, 0.0) * Vec3::NEG_Z;
        let boom = (pivot - fwd * ZOOM) - head;
        (head, boom, boom.length())
    }

    /// The corridor's geometry: pivot and sweep origin both at `surface + 2/9`, on the water plane.
    fn corrected(feet_y: f32) -> (f32, f32) {
        let floor = (0.0 - feet_y) + 2.0 / 9.0;
        (floor, HEAD_OVER_FEET.max(floor))
    }

    /// A surface swimmer's depth settles by fractions of a millimetre with the mouse still. The
    /// corridor takes the pivot from the surface, so across a swimmer's whole pitch range the arm
    /// stays where it is.
    #[test]
    fn a_swimmers_settle_cannot_move_the_camera_once_the_corridor_holds_it() {
        let mut app = flooded_world();
        for pitch_deg in [-25.0f32, -10.0, -2.0, -0.5, 0.0, 0.5, 2.0, 10.0, 25.0] {
            let mut last: Option<f32> = None;
            for i in 0..=600 {
                let feet_y = -SURFACE_DEPTH - 0.15 + 0.30 * i as f32 / 600.0;
                let open = open_arm(&mut app, feet_y, corrected(feet_y), pitch_deg.to_radians());
                let step = last.map_or(0.0, |l| (open - l).abs());
                assert!(
                    step < 0.1,
                    "at {pitch_deg} deg the settle moved the arm {step} yd"
                );
                last = Some(open);
            }
        }
    }

    /// A level boom behind a surface swimmer runs parallel to the water, 2/9 yd above it, and stays
    /// open.
    #[test]
    fn a_level_boom_behind_a_surface_swimmer_is_not_pinned_to_the_water() {
        let mut app = flooded_world();
        let feet_y = -SURFACE_DEPTH;
        let geo = corrected(feet_y);

        // Across a surface swimmer's pitch band.
        for deg in [-25.0f32, -10.0, -2.0, -0.5, 0.0, 0.25, 0.5] {
            let open = open_arm(&mut app, feet_y, geo, deg.to_radians());
            assert!(
                open > ZOOM - 0.01,
                "at {deg} deg the arm came back clipped at {open} — the water is 2/9 yd below a \
                 boom that never descends to it"
            );
        }

        // A boom descending at 20 deg sheds the 2/9 yd clearance 0.65 yd along it (sin 20 deg).
        let aimed = open_arm(&mut app, feet_y, geo, 20.0f32.to_radians());
        assert!(
            (aimed - (0.65 - ARM_BACKOFF)).abs() < 0.05,
            "aimed 20 deg up the boom must still stop at the surface, got {aimed}"
        );
    }

    #[test]
    fn the_waterline_stops_the_camera_only_when_the_cvar_asks_for_it() {
        let mut app = world_with_waterline();
        let on = descend_camera(&mut app, true);
        assert!(
            on.is_some_and(|d| (d - (3.0 - ARM_BACKOFF)).abs() < 0.01),
            "with cameraWaterCollision the boom stops 1/9 yd short of the surface, got {on:?}"
        );
        assert_eq!(
            descend_camera(&mut app, false),
            None,
            "with the CVar off the camera passes through, exactly as it did before this existed"
        );
    }

    /// A level ceiling, 4 yd wide round `at`.
    fn add_ceiling(app: &mut App, at: Vec3) {
        app.world_mut()
            .resource_mut::<FacetMap>()
            .add_floor(at, 2.0);
    }

    fn held(app: &mut App, from: Vec3, eye: Vec3, map: Option<&'static Level>) -> (Vec3, bool) {
        app.world_mut()
            .run_system_once(move |c: WorldCollision| {
                let lens = CameraLens::new(map.map(|m| m as _), 16.0 / 9.0, 0.1);
                c.hold_off_water(from, eye, &lens)
            })
            .expect("system runs")
    }

    /// A map whose every chunk is one, level at its base height.
    struct Level(benilla_movement::terrain::Chunk);

    impl benilla_movement::map::TileData for Level {
        fn chunk(&self, _: u32, _: u32) -> Option<&benilla_movement::terrain::Chunk> {
            Some(&self.0)
        }
    }

    impl MapData for Level {
        fn wmo_only(&self) -> bool {
            false
        }
        fn tile(&self, _: u32, _: u32) -> benilla_movement::map::Tile<'_> {
            benilla_movement::map::Tile::Loaded(self)
        }
        fn map_objects(&self) -> &[std::sync::Arc<benilla_movement::wmo::PlacedWmo>] {
            &[]
        }
    }

    /// An eye near the surface is held 2/9 yd off it on its own side, straight up or down; one
    /// further off stays where it is.
    #[test]
    fn the_eye_is_held_off_the_water_on_its_own_side() {
        let mut app = world_with_waterline();
        for (from, y, want) in [
            (2.0, 0.1, EYE_OFF_WATER),
            (2.0, 0.01, EYE_OFF_WATER),
            (-2.0, -0.1, -EYE_OFF_WATER),
            (2.0, -0.1, -EYE_OFF_WATER),
            (2.0, 0.3, 0.3),
            (-2.0, -0.3, -0.3),
        ] {
            let eye = Vec3::new(3.0, y, 1.0);
            let (got, moved) = held(&mut app, Vec3::new(0.0, from, 0.0), eye, None);
            assert_eq!(moved, want != y, "{y}");
            assert!(
                (got - Vec3::new(3.0, want, 1.0)).length() < 1e-4,
                "{y}: {got}"
            );
        }
        // Off the water's edge there is nothing to hold off.
        let shore = Vec3::new(7.0, 0.1, 0.0);
        assert_eq!(held(&mut app, Vec3::Y, shore, None), (shore, false));
    }

    /// The head-room is the open part of the rise, to a ceiling or, with the CVar on, to a surface.
    #[test]
    fn the_head_room_ends_at_a_ceiling_or_the_water() {
        let mut app = world_with_waterline();
        add_ceiling(&mut app, Vec3::new(3.0, 1.5, 0.0));
        let mut room = |x: f32, y: f32, liquid: bool| {
            app.world_mut()
                .run_system_once(move |c: WorldCollision| {
                    c.head_room(Vec3::new(x, y, 0.0), 1.0, liquid)
                })
                .expect("system runs")
        };
        let near = |got: Option<f32>, want: f32| got.is_some_and(|g| (g - want).abs() < 1e-4);
        assert!(near(room(3.0, 0.75, true), 0.75), "a ceiling");
        assert_eq!(room(3.0, 0.25, true), None, "one out of reach");
        assert_eq!(room(0.0, 0.75, true), None, "none");
        assert!(near(room(0.0, -0.5, true), 0.5), "the water");
        assert_eq!(room(0.0, -0.5, false), None, "with the CVar off");
    }

    /// An arm that starts close under a ceiling runs along it, and ends 1/9 yd before it meets it.
    #[test]
    fn an_arm_starts_close_under_a_ceiling() {
        let mut app = world_with_waterline();
        add_ceiling(&mut app, Vec3::new(3.0, 2.0, 0.0));
        let mut reach = |under: f32, rise: f32| {
            app.world_mut()
                .run_system_once(move |c: WorldCollision| {
                    let from = Vec3::new(3.0, 2.0 - under, 0.0);
                    arm(&c, from, Vec3::new(0.0, rise, 1.5), false)
                })
                .expect("system runs")
        };
        for under in [0.5, 1.0 / 6.0, 1.0 / 9.0] {
            assert_eq!(reach(under, 0.0), None, "{under} under it, level");
        }
        let open = reach(1.0 / 6.0, 0.5).expect("a rising arm meets it");
        let met = Vec2::new(0.5, 1.5).length() / 3.0;
        assert!((open - (met - ARM_BACKOFF)).abs() < 1e-4, "{open}");
    }

    /// Solid ground in the way of the moved eye's near plane keeps the eye on its arm, cut to where
    /// that near plane came clear (`0x6062a8`).
    #[test]
    fn ground_over_the_moved_eye_cuts_the_arm() {
        let mut app = world_with_waterline();
        let map: &Level = Box::leak(Box::new(Level(benilla_movement::terrain::Chunk {
            row: 512,
            col: 512,
            z: 0.25,
            heights: [0.0; 145],
            holes: 0,
            impassable: false,
            doodads: Vec::new(),
            objects: Vec::new(),
            liquids: Vec::new(),
        })));
        let (from, eye) = (Vec3::new(0.5, 0.1, 1.0), Vec3::new(3.5, 0.1, 1.0));
        let (got, moved) = held(&mut app, from, eye, Some(map));
        assert!(!moved, "back on its arm");
        // The moved arm rises 2/9 less 0.1 yd over 3, the near plane 0.0709 yd over it.
        let reach = (0.15 - 0.0709) / ((EYE_OFF_WATER - 0.1) / 3.0);
        let cut = got - from;
        assert!(
            cut.y.abs() < 1e-4 && cut.z.abs() < 1e-4,
            "on its arm: {got}"
        );
        assert!((cut.x - (reach + 0.1)).abs() < 0.02, "and shorter: {got}");
    }
}
