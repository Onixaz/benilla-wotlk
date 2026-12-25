//! World collision: the layers and traces the body and the camera query. The reference's walking
//! box query drops MOPY DETAIL faces (`0x04`) and its camera/LOS segment query drops NOCAMCOLLIDE
//! faces (`0x02`), so the camera hits a low beam the body walks under; the mouse pick's trace drops
//! MOPY `0x88` and blended faces, and the ground-decal gather MOPY `0x88` alone. avian cannot filter
//! one trimesh per face, so each WMO bakes one collider per audience (the decal set as the pick's
//! faces plus a blended rest); terrain, doodads and GameObjects sit on the default layer, which the
//! body and the camera see.

use avian3d::character_controller::move_and_slide::{
    MoveAndSlide, MoveAndSlideConfig, MoveAndSlideHitData, MoveAndSlideHitResponse,
    MoveAndSlideOutput, MoveHitData,
};
use avian3d::prelude::*;
use bevy::ecs::component::Component;
use bevy::ecs::lifecycle::RemovedComponents;
use bevy::ecs::resource::Resource;
use bevy::ecs::system::ResMut;
use bevy::math::{Dir3, Quat, Vec3};

mod one_sided;

/// The collision audiences. avian puts every collider without explicit `CollisionLayers` on bit 0,
/// [`CollisionLayer::Default`]; only WMO faces and liquid carry a layer.
#[derive(PhysicsLayer, Default, Clone, Copy)]
pub(crate) enum CollisionLayer {
    /// Terrain, doodads and GameObjects, which both audiences collide with.
    #[default]
    Default,
    /// A WMO's walking collider, every face but DETAIL (`0x04`); only the body sees it.
    Walk,
    /// A WMO's camera/LOS collider, every face but NOCAMCOLLIDE (`0x02`); only the camera sees it.
    Camera,
    /// A WMO's mouse-pick occluder, every face but MOPY `0x88` and blended materials; only the
    /// pick's world trace sees it ([`PickOccluder`]).
    Pick,
    /// Liquid surfaces, every MCLQ layer's and WMO pool's wet cells, hit only by a query that asks.
    /// `cameraWaterCollision` ORs `0xf0000` into the trace mask the camera solver hands its three
    /// collision queries, and the chunk query reads that nibble to gate the chunk's four MCLQ slots
    /// (`0x10000` river/lake, `0x20000` ocean, `0x40000` magma, `0x80000` slime).
    Liquid,
}

/// The camera probe's radius (yd) against the solid world. Deviation: the reference's camera trace
/// is a bare ray; the sphere keeps the near plane out of a wall. Nothing may hardcode it: a fixture
/// sweeping another radius tests another client.
pub const CAMERA_PROBE_RADIUS: f32 = 0.3;

/// How far short of the waterline the boom ends (yd): the reference takes `1/9` off an arm a hit
/// shortened (`0x606173`-`0x606181`), which leaves the eye on the side it came from. The solid
/// world's sphere keeps its own distance.
const WATERLINE_BACKOFF: f32 = 1.0 / 9.0;

/// The gap (yd) a probe that shrank to fit under a ceiling keeps to it.
const PROBE_CLEARANCE: f32 = 0.01;

/// The least height (yd) between the camera's eye and a liquid's surface (`0xa1ea24`).
const EYE_OFF_WATER: f32 = 2.0 / 9.0;

/// `CollisionLayers` for a WMO's walking collider, which the camera query never hits.
pub(crate) fn walk_layers() -> CollisionLayers {
    CollisionLayers::new(CollisionLayer::Walk, LayerMask::ALL)
}

/// `CollisionLayers` for a WMO's camera/LOS collider, which the body query never hits.
pub(crate) fn camera_layers() -> CollisionLayers {
    CollisionLayers::new(CollisionLayer::Camera, LayerMask::ALL)
}

/// `CollisionLayers` for a WMO's mouse-pick occluder, which neither the body nor the camera hits.
pub(crate) fn pick_layers() -> CollisionLayers {
    CollisionLayers::new(CollisionLayer::Pick, LayerMask::ALL)
}

/// `CollisionLayers` for a liquid surface, inert to every query that does not ask for it: a
/// swimmer is never stopped by the water they are in.
pub(crate) fn liquid_layers() -> CollisionLayers {
    CollisionLayers::new(CollisionLayer::Liquid, LayerMask::ALL)
}

/// How many times the world's collider set has changed: bumped when [`crate::terrain_stream`]
/// attaches a batch of colliders and when any collider is removed. A cached collision answer (the
/// creature ground clamp's) holds only at the stamp it was computed at.
#[derive(Resource, Default)]
pub struct ColliderEpoch(u64);

impl ColliderEpoch {
    /// The current stamp, recorded beside a cached collision answer.
    pub fn get(&self) -> u64 {
        self.0
    }

    /// Records a change. Any lane that inserts a collider outside the streamer's attach queue (the
    /// GameObject hull lane) must call it.
    pub fn bump(&mut self) {
        self.0 = self.0.wrapping_add(1);
    }
}

/// Bumps [`ColliderEpoch`] on any collider removal, despawns included; the streamer's attach loop
/// bumps for its own attaches.
pub(crate) fn track_collider_removals(
    mut removed: RemovedComponents<Collider>,
    mut epoch: ResMut<ColliderEpoch>,
) {
    if removed.read().count() > 0 {
        epoch.bump();
    }
}

/// Marks a static trimesh that receives ground decals (the selection ring, the spell reticle). The
/// reference collects only terrain and WMO group faces (draw flags `0x200122`, liquid off), so the
/// ring draws under a barrel, not onto it, and its box and frustum face tests (`0x7c9b10`,
/// `0x7c7660`) read the MOPY flag byte alone under the mask `0x88`: DETAIL and blended faces
/// receive, the collision-only blockers do not. The mark rides the WMO pick collider, whose faces
/// the reticle's point lands on, and the blended rest beside it.
#[derive(Component)]
pub struct GroundDecalSurface;

/// Marks a static collider that occludes the mouse pick: the world frame's hit test traces the
/// world with flags `0x1000124` and drops the object hit when the world hit is strictly nearer, so
/// a unit behind a wall is not hoverable. Occluders are terrain and WMO group faces. Doodads
/// occlude by their drawn batches ([`crate::interact::DoodadOccluders`]), never by a hull. The WMO
/// term is its own face set on [`CollisionLayer::Pick`]: the WMO ignore-mask builder (`0x7ae140`)
/// gives the trace the ignore mask `0x188`, so the segment query's face test (`0x7c6c30`) passes
/// MOPY `0x88` faces (the collision-only blockers, such as Dalaran's bank counters) and blended
/// materials, and stops on DETAIL faces, which the walk collider drops.
#[derive(Component)]
pub struct PickOccluder;

/// Marks the body's ground: terrain and the WMO walk collider (every face but DETAIL), never a
/// doodad, GameObject or impassable fence. The conform tilt's down-ray asks it of its hit, the
/// reference's walkable contact faces.
#[derive(Component)]
pub struct WalkGround;

/// Colliders the local mover's trace skips this frame (the game's half of the reference's
/// per-trace mask), applied by [`WorldCollision::cast_mover`]; empty on an ordinary frame.
#[derive(Resource, Default)]
pub struct MoverTraceExclusions(pub bevy::ecs::entity::EntityHashSet);

/// A liquid's level surface at the origin, 10 yd wide, for the tests here and in the crates above.
#[cfg(any(test, feature = "test-support"))]
pub fn waterline_for_tests() -> impl bevy::prelude::Bundle {
    let corner = |x: f32, z: f32| Vec3::new(x, 0.0, z);
    let corners = vec![
        corner(-5.0, -5.0),
        corner(5.0, -5.0),
        corner(5.0, 5.0),
        corner(-5.0, 5.0),
    ];
    (
        RigidBody::Static,
        Collider::trimesh(corners, vec![[0u32, 2, 1], [0, 3, 2]]),
        liquid_layers(),
        bevy::prelude::Transform::default(),
    )
}

/// Traces a body through the world one-sided: the reference drops a face approached from its back
/// before any distance test, so the gate runs where candidates are enumerated ([`one_sided`]).
#[derive(bevy::ecs::system::SystemParam)]
pub struct WorldCollision<'w, 's> {
    ms: MoveAndSlide<'w, 's>,
    exclusions: bevy::ecs::system::Res<'w, MoverTraceExclusions>,
}

impl WorldCollision<'_, '_> {
    /// What a walking body collides with: the default layer and the WMO walking colliders. Public
    /// for the lanes that hand a filter elsewhere (the mouse pick's GameObject ground leg, the
    /// mount-tilt probe); the casts below apply it themselves.
    pub fn body_filter() -> SpatialQueryFilter {
        SpatialQueryFilter::from_mask(LayerMask(
            CollisionLayer::Default.to_bits() | CollisionLayer::Walk.to_bits(),
        ))
    }

    /// What the mouse pick's world trace reaches: the default layer (terrain) and the WMO pick
    /// colliders; [`PickOccluder`] picks the occluders within.
    pub fn pick_filter() -> SpatialQueryFilter {
        SpatialQueryFilter::from_mask(LayerMask(
            CollisionLayer::Default.to_bits() | CollisionLayer::Pick.to_bits(),
        ))
    }

    /// What the camera collides with: the default layer and the WMO camera/LOS colliders, so it
    /// hits DETAIL faces the body passes and passes NOCAMCOLLIDE faces the body stands on. The
    /// solid world only: the waterline rides [`waterline_ray`](Self::waterline_ray).
    pub(crate) fn camera_filter() -> SpatialQueryFilter {
        SpatialQueryFilter::from_mask(LayerMask(
            CollisionLayer::Default.to_bits() | CollisionLayer::Camera.to_bits(),
        ))
    }

    /// The waterline leg of the camera trace, a ray: `cameraWaterCollision` ORs `0xf0000` into the
    /// solver's trace mask, and that trace is a segment with no radius (Möller–Trumbore). The swim
    /// corridor's `surface + 2/9` yd clearance is sized for that ray: a [`CAMERA_PROBE_RADIUS`]
    /// sphere on the corridor floor starts 78 mm through the plane. Two-sided, like the solid
    /// sweep.
    fn waterline_ray(&self, from: Vec3, movement: Vec3) -> Option<f32> {
        let Ok(dir) = Dir3::new(movement) else {
            return None;
        };
        self.ms
            .spatial_query
            .cast_ray(
                from,
                dir,
                movement.length(),
                true,
                &SpatialQueryFilter::from_mask(LayerMask(CollisionLayer::Liquid.to_bits())),
            )
            .map(|h| h.distance)
    }

    /// Sweep `shape` along `movement` against the body's world.
    pub fn cast_body(
        &self,
        shape: &Collider,
        from: Vec3,
        movement: Vec3,
        skin_width: f32,
    ) -> Option<MoveHitData> {
        self.cast_body_with(shape, from, movement, skin_width, &Self::body_filter())
    }

    /// [`cast_body`](Self::cast_body) against a caller-supplied filter: the mover's own trace mask,
    /// which the shared [`body_filter`](Self::body_filter) must not carry.
    fn cast_body_with(
        &self,
        shape: &Collider,
        from: Vec3,
        movement: Vec3,
        skin_width: f32,
        filter: &SpatialQueryFilter,
    ) -> Option<MoveHitData> {
        one_sided::cast_move(&self.ms, shape, from, movement, skin_width, filter)
    }

    /// Sweeps the camera boom: how far along `movement` the arm may reach, `None` when clear.
    /// Two-sided, since a camera has no facing contract. The solid world takes a
    /// [`CAMERA_PROBE_RADIUS`] sphere, less under a low ceiling; with `liquid` (`cameraWaterCollision`) set, the waterline
    /// takes a ray ([`waterline_ray`](Self::waterline_ray)) and ends [`WATERLINE_BACKOFF`] short of
    /// it. The nearer hit wins.
    pub fn cast_camera(&self, from: Vec3, movement: Vec3, liquid: bool) -> Option<f32> {
        let solid = self
            .ms
            .cast_move(
                &Collider::sphere(self.probe_radius(from)),
                from,
                Quat::IDENTITY,
                movement,
                0.0,
                &Self::camera_filter(),
            )
            .map(|h| h.distance);
        let water = liquid
            .then(|| self.waterline_ray(from, movement))
            .flatten()
            .map(|d| (d - WATERLINE_BACKOFF).max(0.0));
        match (solid, water) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// How much of the `rise` over `from` is open to the camera's pivot, `None` for all of it: the
    /// reference's head-room ray (`0x605f00`), which takes the arm's trace mask, the waterline with
    /// `liquid` (`cameraWaterCollision`) included.
    pub fn head_room(&self, from: Vec3, rise: f32, liquid: bool) -> Option<f32> {
        let solid = self
            .ms
            .spatial_query
            .cast_ray(from, Dir3::Y, rise, true, &Self::camera_filter())
            .map(|h| h.distance);
        let water = liquid
            .then(|| self.waterline_ray(from, Vec3::Y * rise))
            .flatten();
        let open = match (solid, water) {
            (Some(a), Some(b)) => a.min(b),
            (a, b) => a.or(b)?,
        };
        Some((open / rise).clamp(0.0, 1.0))
    }

    /// The probe's radius for an arm from `from`: [`CAMERA_PROBE_RADIUS`], or what fits under a nearer
    /// ceiling. The reference traces a ray and leaves its pivot as little as 1/6 yd under a ceiling
    /// the body fits under (`0x718080`), so the whole sphere would begin inside it.
    fn probe_radius(&self, from: Vec3) -> f32 {
        self.ms
            .spatial_query
            .cast_ray(
                from,
                Dir3::Y,
                CAMERA_PROBE_RADIUS + PROBE_CLEARANCE,
                true,
                &Self::camera_filter(),
            )
            .map_or(CAMERA_PROBE_RADIUS, |h| {
                (h.distance - PROBE_CLEARANCE).max(PROBE_CLEARANCE)
            })
    }

    /// The camera's eye held off every liquid (`0x6061d0`), whatever `cameraWaterCollision` says: an
    /// `eye` seated on the arm from `from` and within [`EYE_OFF_WATER`] of a surface goes that far
    /// off it, on its own side. Where the solid world is in the way of the moved eye, the arm is cut
    /// to what is open of it. The flag tells an eye moved off its arm from one left on it.
    pub fn hold_off_water(&self, from: Vec3, eye: Vec3) -> (Vec3, bool) {
        let over = eye + Vec3::Y * EYE_OFF_WATER;
        let Some(down) = self.waterline_ray(over, Vec3::NEG_Y * (2.0 * EYE_OFF_WATER)) else {
            return (eye, false);
        };
        let surface = over.y - down;
        let held = if surface < eye.y {
            surface + EYE_OFF_WATER
        } else {
            surface - EYE_OFF_WATER
        };
        let held = Vec3::new(eye.x, held, eye.z);
        match self.cast_camera(from, held - from, false) {
            Some(open) => (from + (eye - from).normalize_or_zero() * open, false),
            None => (held, true),
        }
    }

    /// A one-sided ray against the body's world.
    pub fn ray_body(&self, origin: Vec3, dir: Dir3, max_distance: f32) -> Option<RayHitData> {
        one_sided::cast_ray(&self.ms, origin, dir, max_distance, &Self::body_filter())
    }

    /// Move `shape` by `velocity` for `delta_time`, sliding along what it hits.
    pub fn slide_body(
        &self,
        shape: &Collider,
        shape_position: Vec3,
        velocity: Vec3,
        delta_time: std::time::Duration,
        config: &MoveAndSlideConfig,
        on_hit: impl FnMut(MoveAndSlideHitData) -> MoveAndSlideHitResponse,
    ) -> MoveAndSlideOutput {
        self.slide_body_with(
            shape,
            shape_position,
            velocity,
            delta_time,
            config,
            &Self::body_filter(),
            on_hit,
        )
    }

    /// [`slide_body`](Self::slide_body) against a caller-supplied filter.
    fn slide_body_with(
        &self,
        shape: &Collider,
        shape_position: Vec3,
        velocity: Vec3,
        delta_time: std::time::Duration,
        config: &MoveAndSlideConfig,
        filter: &SpatialQueryFilter,
        on_hit: impl FnMut(MoveAndSlideHitData) -> MoveAndSlideHitResponse,
    ) -> MoveAndSlideOutput {
        one_sided::move_and_slide(
            &self.ms,
            shape,
            shape_position,
            velocity,
            delta_time,
            config,
            filter,
            on_hit,
        )
    }

    /// [`cast_body`](Self::cast_body) with this frame's [`MoverTraceExclusions`]. In the reference
    /// the mover's trace mask gains `0x8000` when it drives a player in ghost form, and the
    /// GameObject candidacy virtual then drops every DOOR (type 0) from the gather: a ghost walks
    /// through closed doors. Only the mover's own sweeps take it; the shared
    /// [`body_filter`](Self::body_filter) keeps its doors.
    pub fn cast_mover(
        &self,
        shape: &Collider,
        from: Vec3,
        movement: Vec3,
        skin_width: f32,
    ) -> Option<MoveHitData> {
        self.cast_body_with(shape, from, movement, skin_width, &self.mover_filter())
    }

    /// [`slide_body`](Self::slide_body) with this frame's [`MoverTraceExclusions`].
    pub fn slide_mover(
        &self,
        shape: &Collider,
        shape_position: Vec3,
        velocity: Vec3,
        delta_time: std::time::Duration,
        config: &MoveAndSlideConfig,
        on_hit: impl FnMut(MoveAndSlideHitData) -> MoveAndSlideHitResponse,
    ) -> MoveAndSlideOutput {
        self.slide_body_with(
            shape,
            shape_position,
            velocity,
            delta_time,
            config,
            &self.mover_filter(),
            on_hit,
        )
    }

    /// [`body_filter`](Self::body_filter) minus this frame's exclusions; no allocation when empty.
    fn mover_filter(&self) -> SpatialQueryFilter {
        Self::body_filter().with_excluded_entities(self.exclusions.0.iter().copied())
    }

    /// Every front-facing triangle in a box around `at`: the step probe's face gather.
    pub fn faces_near_body(&self, at: Vec3, half: Vec3, limit: usize) -> Vec<one_sided::FaceProbe> {
        one_sided::faces_near(&self.ms, at, half, &Self::body_filter(), limit)
    }
}

/// avian's `transform_to_position`, over only the bodies whose pose can have left their
/// `Position`/`Rotation`: a moved `GlobalTransform`, or a `Position`/`Rotation` just inserted.
/// avian's own walks every collider each step and decomposes every matrix; with no change since
/// the last sync, the two already agree.
#[allow(clippy::type_complexity)]
pub(crate) fn sync_moved_positions(
    mut query: bevy::ecs::system::Query<
        (
            &bevy::transform::components::GlobalTransform,
            &mut Position,
            &mut Rotation,
        ),
        bevy::ecs::query::Or<(
            bevy::ecs::query::Changed<bevy::transform::components::GlobalTransform>,
            bevy::ecs::query::Added<Position>,
            bevy::ecs::query::Added<Rotation>,
        )>,
    >,
    length_unit: bevy::ecs::system::Res<PhysicsLengthUnit>,
    last_physics_tick: bevy::ecs::system::Res<avian3d::schedule::LastPhysicsTick>,
    system_tick: bevy::ecs::system::SystemChangeTick,
) {
    use bevy::ecs::change_detection::DetectChanges;
    // avian's tolerances and first-tick floor, so both syncs take the same writes.
    let this_run = if last_physics_tick.0.get() == 0 {
        bevy::ecs::change_detection::Tick::new(1)
    } else {
        system_tick.this_run()
    };
    let distance_tolerance = length_unit.0 * 1e-5;
    let rotation_tolerance = 0.1f32.to_radians();
    let after_step = |changed: bool, at: bevy::ecs::change_detection::Tick| {
        changed && at.is_newer_than(last_physics_tick.0, this_run)
    };
    for (global, mut position, mut rotation) in &mut query {
        let pose = global.compute_transform();
        let position_written =
            !position.is_added() && after_step(position.is_changed(), position.last_changed());
        if !position_written && !position.0.abs_diff_eq(pose.translation, distance_tolerance) {
            position.0 = pose.translation;
        }
        let target = Rotation::from(pose.rotation);
        let rotation_written =
            !rotation.is_added() && after_step(rotation.is_changed(), rotation.last_changed());
        if !rotation_written && rotation.angle_between(target).abs() > rotation_tolerance {
            *rotation = target;
        }
    }
}

/// Puts [`sync_moved_positions`] in avian's transform-to-position slot of `schedule`; avian's own
/// must be off (`PhysicsTransformConfig::transform_to_position`).
pub(crate) fn add_moved_position_sync(
    app: &mut bevy::app::App,
    schedule: impl bevy::ecs::schedule::ScheduleLabel,
) {
    use bevy::ecs::schedule::IntoScheduleConfigs;
    app.add_systems(
        schedule,
        sync_moved_positions
            .in_set(avian3d::physics_transform::PhysicsTransformSystems::TransformToPosition),
    );
}

/// avian's `update_child_collider_position`, visiting only child colliders whose parent body moved
/// or whose own attachment/local transform changed: avian's rewrites every body-attached collider
/// each step (~500 static hulls in Dalaran, every tick).
#[allow(clippy::type_complexity)]
fn sync_child_collider_poses(
    mut colliders: bevy::ecs::system::ParamSet<(
        bevy::ecs::system::Query<
            (
                &ColliderTransform,
                &mut Position,
                &mut Rotation,
                &ColliderOf,
            ),
            (
                bevy::ecs::query::Without<RigidBody>,
                bevy::ecs::query::Or<(
                    bevy::ecs::query::Added<ColliderOf>,
                    bevy::ecs::query::Changed<ColliderTransform>,
                )>,
            ),
        >,
        bevy::ecs::system::Query<
            (&ColliderTransform, &mut Position, &mut Rotation),
            bevy::ecs::query::Without<RigidBody>,
        >,
    )>,
    all_bodies: bevy::ecs::system::Query<(&Position, &Rotation), bevy::ecs::query::With<RigidBody>>,
    moved_bodies: bevy::ecs::system::Query<
        (&Position, &Rotation, &avian3d::prelude::RigidBodyColliders),
        (
            bevy::ecs::query::With<RigidBody>,
            bevy::ecs::query::Or<(
                bevy::ecs::query::Changed<Position>,
                bevy::ecs::query::Changed<Rotation>,
            )>,
        ),
    >,
) {
    use bevy::ecs::change_detection::DetectChangesMut;
    for (local, mut position, mut rotation, of) in &mut colliders.p0() {
        let Ok((body_pos, body_rot)) = all_bodies.get(of.body) else {
            continue;
        };
        position.set_if_neq(Position(body_pos.0 + body_rot * local.translation));
        rotation.set_if_neq((body_rot.0 * local.rotation.0).normalize().into());
    }
    if moved_bodies.is_empty() {
        return;
    }
    let mut child_query = colliders.p1();
    for (body_pos, body_rot, attached) in &moved_bodies {
        for &child in attached.iter() {
            if let Ok((local, mut position, mut rotation)) = child_query.get_mut(child) {
                position.set_if_neq(Position(body_pos.0 + body_rot * local.translation));
                rotation.set_if_neq((body_rot.0 * local.rotation.0).normalize().into());
            }
        }
    }
}

/// Swap avian's child-collider sync for [`sync_child_collider_poses`]: the step's `First` set
/// holds nothing else with no diagnostics, joints or interpolation. Call after `PhysicsPlugins`.
pub(crate) fn use_change_aware_child_sync(app: &mut bevy::app::App) {
    use bevy::ecs::schedule::IntoScheduleConfigs;
    let _ = app.remove_systems_in_set(
        PhysicsSchedule,
        PhysicsStepSystems::First,
        bevy::ecs::schedule::ScheduleCleanupPolicy::RemoveSystemsOnly,
    );
    app.add_systems(
        PhysicsSchedule,
        sync_child_collider_poses.in_set(PhysicsStepSystems::First),
    );
}

/// avian's `update_moved_collider_aabbs`, visiting only colliders whose pose or shape changed:
/// avian's walks every collider twice a step to read three change ticks, so each resident static
/// hull costs every frame. `F` narrows it to the colliders a caller moved itself.
#[allow(clippy::type_complexity)]
pub fn refit_changed_collider_aabbs<F: bevy::ecs::query::QueryFilter + 'static>(
    mut colliders: bevy::ecs::system::Query<
        (
            bevy::ecs::entity::Entity,
            &Position,
            &Rotation,
            &mut ColliderAabb,
            &mut avian3d::collision::collider::EnlargedAabb,
            &Collider,
            Option<&CollisionMargin>,
            &avian3d::collider_tree::ColliderTreeProxyKey,
        ),
        (
            bevy::ecs::query::Without<ColliderDisabled>,
            bevy::ecs::query::Or<(
                bevy::ecs::query::Changed<Position>,
                bevy::ecs::query::Changed<Rotation>,
                bevy::ecs::query::Changed<Collider>,
            )>,
            F,
        ),
    >,
    narrow_phase: bevy::ecs::system::Res<NarrowPhaseConfig>,
    length_unit: bevy::ecs::system::Res<PhysicsLengthUnit>,
    mut trees: ResMut<avian3d::collider_tree::ColliderTrees>,
    mut moved_proxies: ResMut<avian3d::collider_tree::MovedProxies>,
    context: bevy::ecs::system::StaticSystemParam<<Collider as AnyCollider>::Context>,
    mut moved: bevy::ecs::system::Local<
        Vec<(
            avian3d::collider_tree::ColliderTreeProxyKey,
            obvhs::aabb::Aabb,
        )>,
    >,
) {
    use avian3d::collider_tree::ColliderTreeType;
    // avian's `AABB_MARGIN`, scaled the same way.
    let margin = length_unit.0 * 0.05;
    let tolerance = length_unit.0 * narrow_phase.contact_tolerance;
    moved.clear();
    for (entity, pos, rot, mut aabb, mut enlarged, collider, collision_margin, key) in
        &mut colliders
    {
        let growth = Vec3::splat(tolerance + collision_margin.map_or(0.0, |m| m.0));
        *aabb = collider
            .aabb_with_context(pos.0, *rot, AabbContext::new(entity, &*context))
            .grow(growth);
        if enlarged.update(&aabb, margin) {
            moved.push((*key, obvhs::aabb::Aabb::from(enlarged.get())));
        }
    }
    if moved.is_empty() {
        return;
    }
    for tree_type in ColliderTreeType::ALL {
        let tree = trees.tree_for_type_mut(tree_type);
        tree.bvh.init_primitives_to_nodes_if_uninit();
        let count = moved
            .iter()
            .filter(|(k, _)| k.tree_type() == tree_type)
            .count();
        if count == 0 {
            continue;
        }
        // avian's split: refit up from a few moved leaves, or once over the tree past 10%.
        let whole = count as f32 >= 0.1 * tree.proxies.len() as f32;
        for (key, enlarged) in moved.iter().filter(|(k, _)| k.tree_type() == tree_type) {
            if whole {
                tree.set_proxy_aabb(key.id(), *enlarged);
            } else {
                tree.resize_proxy_aabb(key.id(), *enlarged);
            }
            if moved_proxies.insert(*key) {
                tree.moved_proxies.push(key.id());
            }
        }
        if whole {
            tree.refit_all();
        }
    }
}

/// Swap avian's every-collider AABB update for [`refit_changed_collider_aabbs`]. Call after
/// `PhysicsPlugins`.
pub(crate) fn use_change_aware_aabb_refit(app: &mut bevy::app::App) {
    use bevy::ecs::schedule::IntoScheduleConfigs;
    let _ = app.remove_systems_in_set(
        PhysicsSchedule,
        avian3d::collider_tree::update_moved_collider_aabbs::<Collider>,
        bevy::ecs::schedule::ScheduleCleanupPolicy::RemoveSystemsOnly,
    );
    app.add_systems(
        PhysicsSchedule,
        refit_changed_collider_aabbs::<()>
            .in_set(avian3d::collider_tree::ColliderTreeSystems::UpdateAabbs)
            .ambiguous_with_all(),
    );
}

/// Drop avian's collider mass update from `schedule`: nothing reads a mass with
/// `MassPropertyPlugin` off, and the system the collider backend still adds walks every triangle
/// of each trimesh attached that step, which avian's insert hook has just done. Call after
/// `PhysicsPlugins`.
pub(crate) fn drop_collider_mass_update(
    app: &mut bevy::app::App,
    schedule: impl bevy::ecs::schedule::ScheduleLabel,
) {
    let _ = app.remove_systems_in_set(
        schedule,
        avian3d::dynamics::rigid_body::mass_properties::MassPropertySystems::UpdateColliderMassProperties,
        bevy::ecs::schedule::ScheduleCleanupPolicy::RemoveSystemsOnly,
    );
}

/// With the update dropped a collider keeps the mass its insert computed: a density written later,
/// which only the update answers, moves nothing.
#[cfg(test)]
mod collider_mass_update {
    use super::*;
    use bevy::prelude::*;

    fn mass_after_a_density_write(drop: bool) -> (f32, f32) {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PhysicsPlugins::new(bevy::app::PostUpdate),
        ));
        if drop {
            drop_collider_mass_update(&mut app, bevy::app::PostUpdate);
        }
        app.init_asset::<Mesh>();
        app.finish();
        app.cleanup();
        let e = app
            .world_mut()
            .spawn((RigidBody::Static, Collider::sphere(0.5)))
            .id();
        app.update();
        let before = app.world().get::<ColliderMassProperties>(e).unwrap().mass;
        app.world_mut().get_mut::<ColliderDensity>(e).unwrap().0 = 2.0;
        app.update();
        let after = app.world().get::<ColliderMassProperties>(e).unwrap().mass;
        (before, after)
    }

    #[test]
    fn a_dropped_update_leaves_the_insert_hooks_mass() {
        let (before, after) = mass_after_a_density_write(true);
        assert!(before > 0.0, "the insert hook computed a mass");
        assert_eq!(before, after, "no system answered the density");
        // The control: avian's own update doubles it, so the write is one it answers.
        let (before, after) = mass_after_a_density_write(false);
        assert!((after - 2.0 * before).abs() < 1e-4, "{before} -> {after}");
    }
}

/// The filtered sync places a spawned collider, follows a moved one, and seats a collider attached
/// later to an entity that never moves, as avian's unfiltered one does.
#[cfg(test)]
mod moved_position_sync {
    use super::*;
    use bevy::prelude::*;

    fn world() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PhysicsPlugins::new(bevy::app::PostUpdate),
        ));
        app.insert_resource(avian3d::physics_transform::PhysicsTransformConfig {
            transform_to_position: false,
            ..Default::default()
        });
        add_moved_position_sync(&mut app, bevy::app::PostUpdate);
        use_change_aware_child_sync(&mut app);
        use_change_aware_aabb_refit(&mut app);
        app.init_asset::<Mesh>();
        app.finish();
        app.cleanup();
        app
    }

    fn settle(app: &mut App) {
        for _ in 0..3 {
            app.update();
        }
    }

    fn pose(app: &App, e: Entity) -> (Vec3, Quat) {
        let w = app.world();
        (
            w.get::<Position>(e).unwrap().0,
            w.get::<Rotation>(e).unwrap().0,
        )
    }

    #[test]
    fn the_filtered_sync_follows_spawn_move_and_late_attach() {
        let mut app = world();
        let turn = Quat::from_rotation_y(0.8);
        let spawned = app
            .world_mut()
            .spawn((
                RigidBody::Static,
                Collider::sphere(0.5),
                Transform::from_xyz(3.0, 0.0, 0.0).with_rotation(turn),
            ))
            .id();
        let late = app
            .world_mut()
            .spawn(Transform::from_xyz(7.0, 1.0, -2.0))
            .id();
        settle(&mut app);
        let (p, r) = pose(&app, spawned);
        assert!(
            p.abs_diff_eq(Vec3::new(3.0, 0.0, 0.0), 1e-5),
            "spawned: {p}"
        );
        assert!(r.abs_diff_eq(turn, 1e-5), "spawned rotation: {r} vs {turn}");

        app.world_mut()
            .get_mut::<Transform>(spawned)
            .unwrap()
            .translation = Vec3::new(5.0, 2.0, 0.0);
        settle(&mut app);
        let (p, _) = pose(&app, spawned);
        assert!(p.abs_diff_eq(Vec3::new(5.0, 2.0, 0.0), 1e-5), "moved: {p}");

        app.world_mut()
            .entity_mut(late)
            .insert((RigidBody::Static, Collider::sphere(0.5)));
        settle(&mut app);
        let (p, _) = pose(&app, late);
        assert!(
            p.abs_diff_eq(Vec3::new(7.0, 1.0, -2.0), 1e-5),
            "late attach: {p}"
        );
    }

    /// The world's own wiring, with no engine propagation: the physics step ahead of the frame, the
    /// places by the insert observer, the movers' step and the scene's animate.
    #[test]
    fn colliders_stand_where_the_scene_placed_them() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PhysicsPlugins::new(bevy::app::PreUpdate),
        ));
        app.insert_resource(avian3d::physics_transform::PhysicsTransformConfig {
            propagate_before_physics: false,
            transform_to_position: false,
            position_to_transform: false,
            ..Default::default()
        });
        add_moved_position_sync(&mut app, bevy::app::PreUpdate);
        use_change_aware_child_sync(&mut app);
        use_change_aware_aabb_refit(&mut app);
        app.init_asset::<Mesh>();
        crate::rig_anim::scene_plugin(&mut app);
        app.finish();
        app.cleanup();

        let hull = || (RigidBody::Static, Collider::sphere(0.5));
        // A terrain chunk, a building with its hull below a node, and a prop whose hull comes late.
        let terrain = app
            .world_mut()
            .spawn((hull(), Transform::from_xyz(3.0, 0.0, 0.0)))
            .id();
        let turn = Quat::from_rotation_y(0.8);
        let building = app
            .world_mut()
            .spawn((
                crate::rig_anim::SceneMover,
                Transform::from_xyz(20.0, 0.0, 0.0).with_rotation(turn),
            ))
            .id();
        let node = app
            .world_mut()
            .spawn((Transform::from_xyz(0.0, 2.0, 0.0), ChildOf(building)))
            .id();
        let wall = app
            .world_mut()
            .spawn((hull(), Transform::from_xyz(4.0, 0.0, 0.0), ChildOf(node)))
            .id();
        let prop = app
            .world_mut()
            .spawn((Transform::from_xyz(0.0, 0.0, 5.0), ChildOf(node)))
            .id();
        let stands = |app: &App, e: Entity, want: Vec3, what: &str| {
            let (p, _) = pose(app, e);
            let drawn = app.world().get::<GlobalTransform>(e).unwrap().translation();
            assert!(p.abs_diff_eq(want, 1e-4), "{what}: {p}, not {want}");
            assert!(drawn.abs_diff_eq(want, 1e-4), "{what} is drawn at {drawn}");
        };
        app.update();
        stands(&app, terrain, Vec3::new(3.0, 0.0, 0.0), "the first step");
        let at = |base: Vec3, local: Vec3| base + turn * (Vec3::Y * 2.0 + local);
        let base = Vec3::new(20.0, 0.0, 0.0);
        stands(&app, wall, at(base, Vec3::X * 4.0), "the wall");

        // A transport under way: the frame moves it, the next one's step takes its hulls along.
        let base = Vec3::new(26.0, 1.0, 0.0);
        app.world_mut()
            .get_mut::<Transform>(building)
            .unwrap()
            .translation = base;
        app.world_mut().entity_mut(prop).insert(hull());
        app.update();
        app.update();
        stands(&app, wall, at(base, Vec3::X * 4.0), "the moved wall");
        stands(&app, prop, at(base, Vec3::Z * 5.0), "the late hull");
        stands(&app, terrain, Vec3::new(3.0, 0.0, 0.0), "still ground");
    }

    /// The collider tree's box for a collider: the one the mover's shape casts query.
    fn tree_box(app: &App, e: Entity) -> (Vec3, Vec3) {
        let key = *app
            .world()
            .get::<avian3d::collider_tree::ColliderTreeProxyKey>(e)
            .unwrap();
        let trees = app
            .world()
            .resource::<avian3d::collider_tree::ColliderTrees>();
        let b = trees
            .tree_for_type(key.tree_type())
            .get_proxy_aabb(key.id())
            .unwrap();
        let v = |p: &[f32; 3]| Vec3::from_array(*p);
        (v(&b.min.to_array()), v(&b.max.to_array()))
    }

    #[test]
    fn the_filtered_refit_moves_a_moved_colliders_tree_box() {
        let mut app = world();
        let door = app
            .world_mut()
            .spawn((
                RigidBody::Static,
                Collider::sphere(0.5),
                Transform::from_xyz(3.0, 0.0, 0.0),
            ))
            .id();
        let wall = app
            .world_mut()
            .spawn((
                RigidBody::Static,
                Collider::cuboid(1.0, 1.0, 1.0),
                Transform::from_xyz(-4.0, 0.0, 0.0),
            ))
            .id();
        settle(&mut app);
        let (lo, hi) = tree_box(&app, door);
        assert!(lo.x < 3.0 && hi.x > 3.0, "spawned box: {lo} {hi}");
        let wall_box = tree_box(&app, wall);

        app.world_mut()
            .get_mut::<Transform>(door)
            .unwrap()
            .translation = Vec3::new(9.0, 0.0, 0.0);
        settle(&mut app);
        let (lo, hi) = tree_box(&app, door);
        assert!(
            lo.x < 9.0 && hi.x > 9.0 && lo.x > 3.0,
            "moved box: {lo} {hi}"
        );
        assert_eq!(tree_box(&app, wall), wall_box, "the still wall's box moved");
    }

    #[test]
    fn a_still_bodys_hulls_stay_unmarked_and_follow_a_move() {
        let mut app = world();
        let body = app
            .world_mut()
            .spawn((RigidBody::Static, Transform::default()))
            .with_child((Collider::sphere(1.0), Transform::from_xyz(2.0, 0.0, 0.0)))
            .id();
        settle(&mut app);
        let hull = app.world().entity(body).get::<Children>().unwrap()[0];
        let marked = |app: &App| {
            app.world()
                .entity(hull)
                .get_ref::<Position>()
                .unwrap()
                .last_changed()
        };
        let before = marked(&app);
        settle(&mut app);
        assert_eq!(marked(&app), before, "a still body's hull is not rewritten");

        app.world_mut()
            .get_mut::<Transform>(body)
            .unwrap()
            .translation
            .z = 5.0;
        settle(&mut app);
        let (p, _) = pose(&app, hull);
        assert!(
            p.abs_diff_eq(Vec3::new(2.0, 0.0, 5.0), 1e-5),
            "hull follows: {p}"
        );
    }
}

/// `cameraWaterCollision` is a trace mask: the waterline stops the camera boom only with it set,
/// and never the walking body.
#[cfg(test)]
mod liquid_trace_mask {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;

    /// A headless world holding [`waterline_for_tests`].
    fn world_with_waterline() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PhysicsPlugins::new(bevy::app::PostUpdate),
        ));
        app.init_asset::<Mesh>();
        app.init_resource::<MoverTraceExclusions>();
        app.world_mut().spawn(waterline_for_tests());
        app.finish();
        app.cleanup();
        app.update();
        app
    }

    /// Drop the camera boom from above the surface straight onto it.
    fn descend_camera(app: &mut App, liquid: bool) -> Option<f32> {
        app.world_mut()
            .run_system_once(move |c: WorldCollision| {
                c.cast_camera(Vec3::new(0.0, 3.0, 0.0), Vec3::new(0.0, -6.0, 0.0), liquid)
            })
            .expect("system runs")
    }

    /// The walking body on the same drop.
    fn descend_body(app: &mut App) -> Option<f32> {
        app.world_mut()
            .run_system_once(move |c: WorldCollision| {
                c.cast_body(
                    &Collider::sphere(CAMERA_PROBE_RADIUS),
                    Vec3::new(0.0, 3.0, 0.0),
                    Vec3::new(0.0, -6.0, 0.0),
                    0.0,
                )
                .map(|h| h.distance)
            })
            .expect("system runs")
    }

    /// A waterline at `y = 0` in real MCLQ cells (a chunk's 33.333 yd over 8, 4.167 yd): a sphere
    /// grazing one huge triangle is numerically unstable where one grazing a 4 yd cell is not.
    fn flooded_world() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
            PhysicsPlugins::new(bevy::app::PostUpdate),
        ));
        app.init_asset::<Mesh>();
        app.init_resource::<MoverTraceExclusions>();
        const CELL: f32 = 33.333_332 / 8.0;
        const N: usize = 32;
        let half = CELL * N as f32 * 0.5;
        let mut verts = Vec::with_capacity((N + 1) * (N + 1));
        for r in 0..=N {
            for c in 0..=N {
                verts.push(Vec3::new(
                    c as f32 * CELL - half,
                    0.0,
                    r as f32 * CELL - half,
                ));
            }
        }
        let mut tris = Vec::with_capacity(N * N * 2);
        for r in 0..N {
            for c in 0..N {
                let i = (r * (N + 1) + c) as u32;
                let stride = (N + 1) as u32;
                tris.push([i, i + stride, i + 1]);
                tris.push([i + 1, i + stride, i + stride + 1]);
            }
        }
        app.world_mut().spawn((
            RigidBody::Static,
            Collider::trimesh(verts, tris),
            liquid_layers(),
            Transform::default(),
        ));
        app.finish();
        app.cleanup();
        app.update();
        app
    }

    /// A surface-swimming human male: feet `0.75·h` under the plane, boom rooted at the capsule's
    /// top hemisphere centre, 15 yd of zoom.
    const SURFACE_DEPTH: f32 = 0.75 * 2.031;
    const HEAD_OVER_FEET: f32 = 2.027_777_7 - 1.0 / 3.0;
    const ZOOM: f32 = 15.0;
    /// The bare swim preset `cam+0x124` as framing pivot: an orbit centre 11 mm under the plane.
    const UNCORRECTED_PIVOT: f32 = 1.512_012;

    /// The settled arm length for a swimmer with feet at `feet_y`, framing `geo`, at `pitch` (+up).
    fn open_arm(app: &mut App, feet_y: f32, geo: (f32, f32), pitch: f32) -> f32 {
        let (head, boom, len) = boom_from(feet_y, geo, pitch);
        app.world_mut()
            .run_system_once(move |c: WorldCollision| {
                c.cast_camera(head, boom, true).unwrap_or(len)
            })
            .expect("system runs")
    }

    /// The positive control: the same arm as one sphere sweep with the liquid layer on its mask.
    fn open_arm_swept(app: &mut App, feet_y: f32, geo: (f32, f32), pitch: f32) -> f32 {
        let (head, boom, len) = boom_from(feet_y, geo, pitch);
        app.world_mut()
            .run_system_once(move |ms: MoveAndSlide| {
                ms.cast_move(
                    &Collider::sphere(CAMERA_PROBE_RADIUS),
                    head,
                    Quat::IDENTITY,
                    boom,
                    0.0,
                    &SpatialQueryFilter::from_mask(LayerMask(
                        CollisionLayer::Default.to_bits()
                            | CollisionLayer::Camera.to_bits()
                            | CollisionLayer::Liquid.to_bits(),
                    )),
                )
                .map_or(len, |h| h.distance)
            })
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

    /// The uncorrected geometry: pivot at the bare swim preset, boom at the head, both on the body.
    fn uncorrected(_feet_y: f32) -> (f32, f32) {
        (UNCORRECTED_PIVOT, HEAD_OVER_FEET)
    }

    /// The corridor's geometry: pivot and sweep origin both at `surface + 2/9`, on the water plane.
    fn corrected(feet_y: f32) -> (f32, f32) {
        let floor = (0.0 - feet_y) + 2.0 / 9.0;
        (floor, HEAD_OVER_FEET.max(floor))
    }

    /// The worst one-step change in arm length as the swimmer's depth walks over `span`.
    fn worst_over_depth(
        app: &mut App,
        arm: impl Fn(&mut App, f32, (f32, f32), f32) -> f32,
        geo: impl Fn(f32) -> (f32, f32),
        pitch: f32,
        span: f32,
        n: usize,
    ) -> f32 {
        let mut worst: f32 = 0.0;
        let mut prev: Option<f32> = None;
        for i in 0..=n {
            let feet_y = -SURFACE_DEPTH - span * 0.5 + span * i as f32 / n as f32;
            let d = arm(app, feet_y, geo(feet_y), pitch);
            if let Some(q) = prev {
                worst = worst.max((d - q).abs());
            }
            prev = Some(d);
        }
        worst
    }

    /// A surface swimmer's depth settles by fractions of a millimetre with the mouse still. With
    /// the pivot 11 mm under the plane the boom's far end straddles it and the arm swings by yards;
    /// the corridor defines pivot and origin from the surface, so depth is no input at all.
    #[test]
    fn a_swimmers_settle_cannot_move_the_camera_once_the_corridor_holds_it() {
        let mut app = flooded_world();
        // The control at its worst pitch: slightly down, which swings the seat up across the plane.
        let control = worst_over_depth(
            &mut app,
            open_arm_swept,
            uncorrected,
            (-2.0f32).to_radians(),
            0.30,
            600,
        );
        assert!(
            control > 5.0,
            "the positive control must reproduce the regression — half a millimetre of settle \
             should swing the uncorrected camera by yards, got {control}"
        );
        // The corridor, across a swimmer's whole pitch range.
        for pitch_deg in [-25.0f32, -10.0, -2.0, -0.5, 0.0, 0.5, 2.0, 10.0, 25.0] {
            let step = worst_over_depth(
                &mut app,
                open_arm,
                corrected,
                pitch_deg.to_radians(),
                0.30,
                600,
            );
            assert!(
                step < 0.1,
                "at {pitch_deg} deg the settle moved the arm {step} yd — the corridor's whole \
                 claim is that depth is no longer an input (the control, for scale, was {control})"
            );
        }
    }

    /// A level boom behind a surface swimmer runs parallel to the water, 2/9 yd above it: a
    /// `0.3` yd sphere there starts 78 mm through the plane and pins at zero, a ray stays open.
    #[test]
    fn a_level_boom_behind_a_surface_swimmer_is_not_pinned_to_the_water() {
        let mut app = flooded_world();
        let feet_y = -SURFACE_DEPTH;
        let geo = corrected(feet_y);

        // The control, level: the sphere sweep must reproduce the pin.
        let control = open_arm_swept(&mut app, feet_y, geo, 0.0);
        assert!(
            control < 0.01,
            "the positive control must reproduce the regression — a level boom swept as a sphere \
             starts inside the plane and comes back pinned at zero, got {control}"
        );

        // The shipping query, across a surface swimmer's pitch band.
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
            (aimed - (0.65 - WATERLINE_BACKOFF)).abs() < 0.05,
            "aimed 20 deg up the boom must still stop at the surface, got {aimed}"
        );
    }

    #[test]
    fn the_waterline_stops_the_camera_only_when_the_cvar_asks_for_it() {
        let mut app = world_with_waterline();
        let on = descend_camera(&mut app, true);
        assert!(
            on.is_some_and(|d| (d - (3.0 - WATERLINE_BACKOFF)).abs() < 0.01),
            "with cameraWaterCollision the boom stops 1/9 yd short of the surface, not a probe \
             radius: the water leg is a ray, which is what makes the corridor's 2/9 yd of \
             clearance a clearance; got {on:?}"
        );
        assert_eq!(
            descend_camera(&mut app, false),
            None,
            "with the CVar off the camera passes through, exactly as it did before this existed"
        );
        assert_eq!(
            descend_body(&mut app),
            None,
            "and the BODY passes through either way — a swimmer is not stopped by their own water"
        );
    }

    /// A level ceiling, 4 yd wide round `at`.
    fn add_ceiling(app: &mut App, at: Vec3) {
        let corner = |x: f32, z: f32| Vec3::new(x, 0.0, z);
        let corners = vec![
            corner(-2.0, -2.0),
            corner(2.0, -2.0),
            corner(2.0, 2.0),
            corner(-2.0, 2.0),
        ];
        app.world_mut().spawn((
            RigidBody::Static,
            Collider::trimesh(corners, vec![[0u32, 1, 2], [0, 2, 3]]),
            Transform::from_translation(at),
        ));
        app.update();
    }

    fn held(app: &mut App, from: Vec3, eye: Vec3) -> (Vec3, bool) {
        app.world_mut()
            .run_system_once(move |c: WorldCollision| c.hold_off_water(from, eye))
            .expect("system runs")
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
            let (got, moved) = held(&mut app, Vec3::new(0.0, from, 0.0), eye);
            assert_eq!(moved, want != y, "{y}");
            assert!(
                (got - Vec3::new(3.0, want, 1.0)).length() < 1e-4,
                "{y}: {got}"
            );
        }
        // Off the water's edge there is nothing to hold off.
        let shore = Vec3::new(7.0, 0.1, 0.0);
        assert_eq!(held(&mut app, Vec3::Y, shore), (shore, false));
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

    /// An arm that starts close under a ceiling runs along it, and is stopped where it meets it.
    #[test]
    fn an_arm_starts_close_under_a_ceiling() {
        let mut app = world_with_waterline();
        add_ceiling(&mut app, Vec3::new(3.0, 2.0, 0.0));
        let mut arm = |under: f32, rise: f32| {
            app.world_mut()
                .run_system_once(move |c: WorldCollision| {
                    let from = Vec3::new(3.0, 2.0 - under, 0.0);
                    c.cast_camera(from, Vec3::new(0.0, rise, 1.5), false)
                })
                .expect("system runs")
        };
        for under in [0.5, 1.0 / 6.0, 1.0 / 9.0] {
            assert_eq!(arm(under, 0.0), None, "{under} under it, level");
        }
        let open = arm(1.0 / 6.0, 0.5).expect("a rising arm meets it");
        assert!(open > 0.01 && open < 0.6, "{open}");
    }

    /// Solid ground in the way of the moved eye cuts the arm it was seated on.
    #[test]
    fn a_ceiling_over_the_moved_eye_cuts_the_arm() {
        let mut app = world_with_waterline();
        add_ceiling(&mut app, Vec3::new(3.0, 0.45, 0.0));
        let (from, eye) = (Vec3::new(0.0, 0.1, 0.0), Vec3::new(3.0, 0.1, 0.0));
        let (got, moved) = held(&mut app, from, eye);
        assert!(!moved, "back on its arm");
        assert!((got.y - 0.1).abs() < 1e-4, "on its arm: {got}");
        assert!(got.x > 0.1 && got.x < 2.9, "and shorter: {got}");
    }
}

/// The contact pipeline `world_plugins` disables: the stock broad phase pairs a resting kinematic
/// trimesh with the static world for a manifold every tick, and dropping it keeps the shape casts.
#[cfg(test)]
mod contact_pipeline {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    use bevy::prelude::*;

    /// A static 10×10 floor and a kinematic 4×4 slab on it: a transport resting on terrain.
    fn overlapping_world(broad_phase: bool) -> App {
        let mut app = App::new();
        let physics = PhysicsPlugins::new(bevy::app::PostUpdate);
        app.add_plugins((
            MinimalPlugins,
            bevy::transform::TransformPlugin,
            bevy::asset::AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ));
        if broad_phase {
            app.add_plugins(physics);
        } else {
            app.add_plugins(physics.build().disable::<BvhBroadPhasePlugin>());
        }
        app.init_asset::<Mesh>();
        // `update()` never runs plugin `finish()`, where avian seats its diagnostics resources.
        app.finish();
        app.cleanup();

        let quad = |half: f32, y: f32| {
            (
                vec![
                    Vec3::new(-half, y, -half),
                    Vec3::new(half, y, -half),
                    Vec3::new(half, y, half),
                    Vec3::new(-half, y, half),
                ],
                vec![[0u32, 2, 1], [0, 3, 2]],
            )
        };
        let (fv, ft) = quad(5.0, 0.0);
        app.world_mut().spawn((
            RigidBody::Static,
            Collider::trimesh(fv, ft),
            Transform::default(),
        ));
        // Coplanar and overlapping, so the AABBs intersect.
        let (sv, st) = quad(2.0, 0.0);
        app.world_mut().spawn((
            RigidBody::Kinematic,
            Collider::trimesh(sv, st),
            Transform::default(),
        ));
        // Two updates: the first seats `Position`/`Rotation` and the collider trees, and physics
        // first steps on the second.
        app.update();
        app.update();
        app
    }

    fn active_pairs(app: &App) -> usize {
        app.world().resource::<ContactGraph>().active_pairs().len()
    }

    #[test]
    fn the_stock_plugin_set_generates_contact_pairs_we_never_read() {
        // If this reads 0, avian changed and the broad-phase disable may no longer save anything.
        assert!(
            active_pairs(&overlapping_world(true)) > 0,
            "expected the stock broad phase to pair the kinematic slab with the static floor"
        );
    }

    #[test]
    fn dropping_the_broad_phase_removes_the_pairs_but_not_the_shape_casts() {
        let mut app = overlapping_world(false);
        assert_eq!(
            active_pairs(&app),
            0,
            "no broad phase means no contact pairs, so nothing to build manifolds for"
        );
        // The collider BVH is `ColliderTreePlugin`'s, not the broad phase's, so casts still work.
        let hit = app
            .world_mut()
            .run_system_once(|spatial: SpatialQuery| {
                spatial.cast_ray(
                    Vec3::new(0.0, 5.0, 0.0),
                    Dir3::NEG_Y,
                    10.0,
                    true,
                    &SpatialQueryFilter::default(),
                )
            })
            .expect("run_system_once");
        assert!(
            hit.is_some(),
            "the shape-cast lane must survive the broad phase being gone"
        );
    }
}
