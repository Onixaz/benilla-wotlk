//! Footprint decals on snow and sand, through the shared decal projector
//! ([`benilla_world::decal`]). A print is projected once when its foot plants and its triangles
//! replay with the current alpha until it fades, as the reference's per-frame draw does.
//!
//! - Surface: `TerrainType.Flags & 1` (Snow and Sand, `0x79fab8`) on the unit's one resolved
//!   surface (the unit object's `+0xa40`, `0x723b61`), which the decal, the spray and `$FSD` share;
//!   in a building or on a dock it is the floor's. Aboard a transport no step leaves a print.
//! - Trigger: the per-foot tags `$xL*`/`$xR*` of [`AnimSoundEvent`], placed at the event's authored
//!   offset through the live bone; `$FSD` is sound-only.
//! - Ink and size: `CreatureModelData.FootprintTextureID` to `FootprintTextures.dbc`, the row's
//!   size ([`benilla_formats::CreatureCatalog::footprint`]) times the unit's true scale
//!   (`0x71fb60`, `0x71c0e0`), a mount's ink times the mounted true scale with its display column
//!   in; `0xFFFFFFFF` is printless.
//! - Lie: the toe, v = 0, points along the facing (`0x7e2eb0` turns the texture by -90 degrees and
//!   `0x79f7af` by minus the facing). Its u grows to the unit's left, and `0x79f768` turns it round
//!   for a right foot: `$xR` passes 0 (`0x732a02`), `$xL` 1 (`0x7326f2`).
//! - Reach: as far up and down from the foot as the larger side reaches out. The reference takes
//!   whole triangles of the ground (`0x79fc30`) and lets two textures end the print: the ink, clear
//!   at its edge, and a ramp over the box's height, clear at both ends (`0x7e3820`).
//! - Caps: ring pools of 64 for the local player and 512 for everyone else.
//! - Suppressed by the handler's own gates ([`crate::footfall`]), then by the `showfootprints` CVar
//!   and the unit's model row (`CreatureModelData.Flags & 0x20`, `0x723b14`), which stop the decal
//!   alone; water does not suppress it.
//!
//! Draw state, as the reference's: src-alpha blend, no depth write, unlit, white vertex RGB with
//! the fade in alpha; the ink's darkness is the texture's.
//! That ramp's colour goes from white to black, which black ink does not show. Untraced: the order
//! against the blob shadow (our rung sits below it).

use std::collections::VecDeque;

use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use crate::creature_anim::{footfall_side, AnimSoundEvent};
use crate::entities::Creatures;
use crate::footfall::{FootfallSwitches, Footfalls};
use crate::net::NetEntity;
use crate::sound::footsteps::Footsteps;
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_formats::{FootprintParams, FootstepCatalog};
use benilla_world::decal::{DecalFrame, WorldDecal};
use benilla_world::particles::buffer::EffectVertex;
use benilla_world::schedule::WorldStage;
use benilla_world::view::WorldCamera;
use benilla_world::world_point::{Subject, WorldPoint};

/// 6000 ms.
const LIFETIME: f32 = 6.0;
/// The local player's ring: the head of the reference's 576-slot table.
const OWN_CAP: usize = 64;
/// Everyone else's ring, the table's tail.
const SHARED_CAP: usize = 512;
/// One live print; `verts` carry alpha 1.0 and the fade multiplies in at push time.
struct Print {
    verts: Vec<EffectVertex>,
    spawned: f32,
    texture: AssetId<Image>,
    /// The draw's sort anchor.
    anchor: Vec3,
}

/// The two ring pools, oldest first; with one lifetime, spawn order is expiry order.
#[derive(Resource, Default)]
struct Footprints {
    own: VecDeque<Print>,
    shared: VecDeque<Print>,
}

/// The entity every print draw names as its owner, since prints have no entity.
#[derive(Resource)]
struct FootprintLane(Entity);

/// `FootprintTextures.dbc` id to its ink texture.
#[derive(Resource, Default)]
struct FootprintInk(HashMap<u32, Handle<Image>>);

pub(crate) struct FootprintsPlugin;

impl Plugin for FootprintsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Footprints>()
            .init_resource::<FootfallSwitches>()
            .add_systems(Startup, load_ink.after(AssetSet::Open))
            // Present: after animation and transforms settle the foot bones.
            .add_systems(
                PostUpdate,
                spawn_footprints
                    .in_set(WorldStage::Present)
                    // Off the keys' bones, ahead of the emitters' pump that moves its own sounds.
                    .before(crate::sound::EmitterPump),
            )
            // The render's effect stream (`0x4f8ea0`).
            .add_systems(
                PostUpdate,
                push_footprints
                    .in_set(benilla_world::schedule::WorldWork::Render)
                    .after(spawn_footprints),
            );
    }
}

fn load_ink(
    mut commands: Commands,
    assets: Option<Res<WorldAssets>>,
    asset_server: Res<AssetServer>,
) {
    let lane = commands.spawn(Name::new("footprint-lane")).id();
    commands.insert_resource(FootprintLane(lane));
    let Some(assets) = assets else { return };
    let table = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_footprint_textures(&mut chain)
    };
    match table {
        Ok(table) => {
            let ink = table
                .into_iter()
                .map(|(id, path)| {
                    // DBC paths are extensionless, with backslashes.
                    let url = format!("mpq://{}.blp", path.replace('\\', "/"));
                    (id, asset_server.load::<Image>(url))
                })
                .collect();
            commands.insert_resource(FootprintInk(ink));
        }
        Err(e) => warn!("footprints: FootprintTextures.dbc failed to load: {e:#}"),
    }
}

/// Whether a unit placed by `at` leaves prints, by the surface under the unit, not a per-foot sample
/// (module doc).
fn leaves_prints(
    world: &WorldPoint,
    steps: &FootstepCatalog,
    who: Subject,
    at: &GlobalTransform,
) -> bool {
    world
        .terrain_type(steps, who, at)
        .is_some_and(|t| steps.terrain_leaves_footprints(t))
}

/// The box of a print of `ink` at `foot`, for a unit of this true scale facing `yaw`; `None` for
/// one with no size. The frame's -z axis is the facing.
fn print_frame(ink: &FootprintParams, scale: f32, foot: Vec3, yaw: f32) -> Option<DecalFrame> {
    let (across, along) = (ink.across * scale * 0.5, ink.along * scale * 0.5);
    let reach = across.max(along);
    (across > 0.0 && along > 0.0).then(|| DecalFrame {
        center: foot,
        sin: yaw.sin(),
        cos: yaw.cos(),
        min_x: -across,
        max_x: across,
        min_z: -along,
        max_z: along,
        min_y: -reach,
        max_y: reach,
        // The reference gathers a print's faces apart from its other decals (`0x7a5f20`), without a
        // test of the way they point, and copies them all (`0x79fc12`-`0x79fcb1`).
        down_faces: true,
        // No projector draws a print, so no lift takes one.
        lifts: false,
    })
}

/// The ink's texture coordinates at a point of the frame, for a `left` foot or a right one, whose
/// `u` the reference turns round (`0x79f768`).
fn print_uv(frame: &DecalFrame, left: bool, x: f32, z: f32) -> [f32; 2] {
    // The frame's u grows to the unit's left.
    let [u, v] = frame.rect_uv(x, z);
    [if left { u } else { 1.0 - u }, v]
}

/// Spawns and caches a print for each gated per-foot plant.
fn spawn_footprints(
    mut events: MessageReader<AnimSoundEvent>,
    time: Res<Time>,
    // Global: a mount's tags come from a child whose local Transform is seat-relative.
    units: Query<(&NetEntity, &GlobalTransform)>,
    steps: Footfalls,
    switches: Res<FootfallSwitches>,
    footsteps: Option<Res<Footsteps>>,
    creatures: Option<Res<Creatures>>,
    ink: Option<Res<FootprintInk>>,
    world: WorldPoint,
    decals: WorldDecal,
    mut prints: ResMut<Footprints>,
) {
    if events.is_empty() {
        return;
    }
    let (Some(footsteps), Some(creatures), Some(ink)) = (footsteps, creatures, ink) else {
        return;
    };
    let now = time.elapsed_secs();
    for ev in events.read() {
        let Some(side) = footfall_side(&ev.ident) else {
            continue;
        };
        let Ok((net, transform)) = units.get(ev.entity) else {
            continue;
        };
        // Ink, size and scale from the event's model, gates from the root unit.
        let Some(params) = net.display_id.and_then(|d| creatures.footprint(d)) else {
            continue;
        };
        let Some(texture) = ink.0.get(&params.texture_id) else {
            continue;
        };
        let root = steps.unit_of(ev.entity);
        // The fired key's own point, not a first-match marker lookup, which a model authoring a
        // side tag twice would resolve to the wrong foot.
        let foot = ev.pos.unwrap_or_else(|| transform.translation());
        if !steps.passes(root, foot) || !switches.prints {
            continue;
        }
        // The unit's own row, a rider's too, where the ink is the stepping model's.
        let own_display = units.get(root).ok().and_then(|(net, _)| net.display_id);
        if own_display.is_some_and(|d| !creatures.may_leave_footprints(d)) {
            continue;
        }
        if !leaves_prints(&world, &footsteps.0, Subject::Unit(ev.entity), transform) {
            continue;
        }
        let (world_scale, rotation, _) = transform.to_scale_rotation_translation();
        let yaw = rotation.to_euler(EulerRot::YXZ).0;
        // The event model's world scale is the true scale: the unit's, or a mount's with its column.
        let Some(frame) = print_frame(&params, world_scale.x, foot, yaw) else {
            continue;
        };
        let left = side == b'L';
        let mut verts = Vec::new();
        let projected = decals.project(
            &mut verts,
            &frame,
            |_| 1.0,
            |x, z| print_uv(&frame, left, x, z),
        );
        if !projected {
            continue; // no ground under the foot
        }
        let n_verts = verts.len();
        let (pool, cap) = if steps.is_self(root) {
            (&mut prints.own, OWN_CAP)
        } else {
            (&mut prints.shared, SHARED_CAP)
        };
        if pool.len() >= cap {
            pool.pop_front(); // unconditional ring rotation
        }
        pool.push_back(Print {
            verts,
            spawned: now,
            texture: texture.id(),
            anchor: foot,
        });
        debug!(
            "footprint: {} ink {} at ({:.2}, {:.2}, {:.2}), {} verts ({} own + {} shared live)",
            ev.ident.map(char::from).iter().collect::<String>(),
            params.texture_id,
            foot.x,
            foot.y,
            foot.z,
            n_verts,
            prints.own.len(),
            prints.shared.len(),
        );
    }
}

/// The reference's fade: `t = 1 - age/6 s`, alpha byte `min(127, floor(255 t))`, so a 3 s hold at
/// half opacity, then linear to 0, with no fade-in.
fn fade(age: f32) -> f32 {
    let t = 1.0 - age / LIFETIME;
    if t <= 0.0 {
        return 0.0;
    }
    (255.0 * t).floor().min(127.0) / 255.0
}

/// Retires expired prints and replays the live ones with the fade in vertex alpha.
fn push_footprints(
    time: Res<Time>,
    cam: Query<Entity, With<WorldCamera>>,
    lane: Option<Res<FootprintLane>>,
    mut draw: benilla_world::particles::buffer::WorldEffectDraw,
    mut prints: ResMut<Footprints>,
) {
    let now = time.elapsed_secs();
    let prints = &mut *prints;
    for pool in [&mut prints.own, &mut prints.shared] {
        while pool.front().is_some_and(|p| now - p.spawned >= LIFETIME) {
            pool.pop_front();
        }
    }
    if prints.own.is_empty() && prints.shared.is_empty() {
        return;
    }
    let Ok(cam) = cam.single() else { return };
    let Some(lane) = lane else { return };
    for print in prints.own.iter().chain(prints.shared.iter()) {
        let alpha = fade(now - print.spawned);
        let mut batch = draw
            .batch(cam, print.texture)
            .anchored(print.anchor)
            .rung(
                benilla_world::sky_order::Rung::FOOTPRINT,
                benilla_world::sky_order::Rung::DECAL_RASTER,
            )
            .owner(lane.0);
        batch.extend(print.verts.iter().map(|v| EffectVertex {
            color: [v.color[0], v.color[1], v.color[2], v.color[3] * alpha],
            ..*v
        }));
        batch.tris();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unit on a destructible building leaves prints by the floor of the state shown.
    #[test]
    fn a_buildings_shown_state_takes_the_prints() {
        use crate::sound::footsteps::tests::{building_floors, on_parts};
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footstep catalog");
        let steps = std::sync::Arc::new(steps);
        // Snow under wood.
        for (parts, answers) in building_floors(3, 4) {
            let (mut world, unit) = on_parts(&parts);
            let steps = steps.clone();
            let leaves = move |point: WorldPoint| {
                let who = Subject::Unit(unit);
                leaves_prints(&point, &steps, who, &GlobalTransform::default())
            };
            let got = world.run_system_once(leaves).unwrap();
            assert_eq!(got, answers, "{parts:?}");
        }
    }

    /// A unit on the floor of a GameObject that is no transport leaves prints by the floor's
    /// material: on snow, not on wood, and none where the object is hidden.
    #[test]
    fn an_objects_floor_takes_prints_by_its_material() {
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footstep catalog");
        let steps = std::sync::Arc::new(steps);
        for (terrain, takes) in [(3, true), (4, false)] {
            let (mut world, unit, show) = crate::sound::footsteps::tests::on_deck(terrain, 0);
            for (shown, takes) in [(true, takes), (false, false)] {
                show(&mut world, shown);
                let steps = steps.clone();
                let leaves = move |point: WorldPoint| {
                    leaves_prints(
                        &point,
                        &steps,
                        Subject::Unit(unit),
                        &GlobalTransform::default(),
                    )
                };
                assert_eq!(
                    world.run_system_once(leaves).unwrap(),
                    takes,
                    "{terrain} {shown}"
                );
            }
        }
    }

    /// A display that prints, 1.32 yd across the walk and 0.66 along it, and one whose row says it
    /// leaves none.
    const PRINTS: u32 = 1;
    const PRINTLESS: u32 = 2;

    fn wear(display: u32) -> NetEntity {
        NetEntity {
            kind: benilla_protocol::EntityKind::Unit,
            display_id: Some(display),
            scale: 1.0,
        }
    }

    /// A level square around the origin, `half` a side each way, at `y`.
    fn square(half: f32, y: f32) -> avian3d::prelude::Collider {
        let corner = |x: f32, z: f32| Vec3::new(x * half, y, z * half);
        avian3d::prelude::Collider::trimesh(
            vec![
                corner(-1.0, -1.0),
                corner(1.0, -1.0),
                corner(1.0, 1.0),
                corner(-1.0, 1.0),
            ],
            vec![[0, 2, 1], [0, 3, 2]],
        )
    }

    /// A unit that prints, on a GameObject's floor of `terrain` type, with nothing yet for a print to
    /// land on.
    fn printer(steps: FootstepCatalog, terrain: u32) -> (World, Entity) {
        use bevy::ecs::message::Messages;
        let (mut world, unit, _) = crate::sound::footsteps::tests::on_deck(terrain, 0);
        world.init_resource::<Messages<AnimSoundEvent>>();
        world.init_resource::<Footprints>();
        world.init_resource::<FootfallSwitches>();
        world.init_resource::<Time>();
        world.insert_resource(Footsteps(steps));
        world.insert_resource(FootprintInk([(1, Handle::default())].into_iter().collect()));
        world.insert_resource(Creatures::from_catalog(
            benilla_formats::CreatureCatalog::from_footfalls([
                (PRINTS, 0, 1, 0),
                (PRINTLESS, 0x20, 1, 0),
            ]),
        ));
        world.spawn((GlobalTransform::default(), WorldCamera));
        world.entity_mut(unit).insert(wear(PRINTS));
        (world, unit)
    }

    /// A unit that prints, on flat snow; `None` without the game's data.
    fn on_snow() -> Option<(World, Entity)> {
        let data = benilla_formats::wow_data_or_skip!(None);
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footstep catalog");
        let (mut world, unit) = printer(steps, 3);
        world.spawn((
            square(9.0, 0.0),
            benilla_world::collision::GroundDecalSurface,
        ));
        Some((world, unit))
    }

    /// The print that one step of `model` leaves, as its corners' places and texture coordinates.
    fn step(
        world: &mut World,
        model: Entity,
        ident: [u8; 4],
        foot: Vec3,
    ) -> Vec<([f32; 3], [f32; 2])> {
        use bevy::ecs::message::Messages;
        use bevy::ecs::system::RunSystemOnce;

        world.insert_resource(Footprints::default());
        world.resource_mut::<Messages<AnimSoundEvent>>().clear();
        world.write_message(AnimSoundEvent {
            entity: model,
            ident,
            data: 0,
            anim_id: 0,
            pos: Some(foot),
            effect: None,
        });
        world.run_system_once(spawn_footprints).unwrap();
        let prints = world.resource::<Footprints>();
        let verts = prints.shared.iter().flat_map(|p| &p.verts);
        verts.map(|v| (v.pos, v.uv)).collect()
    }

    /// The texture coordinates that a print has nearest to a place on the ground.
    fn uv_at(print: &[([f32; 3], [f32; 2])], x: f32, z: f32) -> [f32; 2] {
        let far = |p: &[f32; 3]| (p[0] - x).hypot(p[2] - z);
        let (at, uv) = print
            .iter()
            .min_by(|a, b| far(&a.0).total_cmp(&far(&b.0)))
            .expect("a print");
        assert!(far(at) < 1e-3, "no corner at {x} {z}: {at:?}");
        uv.map(|c| c.round())
    }

    /// A step on snow prints; one the handler's gates stop, `showfootprints` 0 and the unit's model
    /// row each leave none.
    #[test]
    fn each_gate_of_a_print_stops_it() {
        let Some((mut world, unit)) = on_snow() else {
            return;
        };
        let printed = |world: &mut World| !step(world, unit, *b"$FL0", Vec3::ZERO).is_empty();
        assert!(printed(&mut world), "a plain step");

        let ghost =
            crate::footfall::tests::fields(&[(benilla_protocol::field::FIELD_PLAYER_FLAGS, 0x10)]);
        world.entity_mut(unit).insert(ghost);
        assert!(!printed(&mut world), "a gate of the handler");
        world.entity_mut(unit).remove::<crate::net::ObjectStore>();

        world.resource_mut::<FootfallSwitches>().prints = false;
        assert!(!printed(&mut world), "showfootprints 0");
        world.resource_mut::<FootfallSwitches>().prints = true;

        world.entity_mut(unit).insert(wear(PRINTLESS));
        assert!(!printed(&mut world), "the model row");
    }

    /// The row's length lies across the walk and its width along it, the toe points along the
    /// facing, and the ink's u grows to the left for a left foot and to the right for a right one.
    #[test]
    fn a_print_lies_as_its_foot_does() {
        let Some((mut world, unit)) = on_snow() else {
            return;
        };
        // Facing -z, the left is -x.
        for (ident, left_u) in [(*b"$FL0", 1.0), (*b"$FR0", 0.0)] {
            let print = step(&mut world, unit, ident, Vec3::ZERO);
            assert_eq!(uv_at(&print, -0.66, -0.33), [left_u, 0.0], "left, toe");
            assert_eq!(
                uv_at(&print, 0.66, -0.33),
                [1.0 - left_u, 0.0],
                "right, toe"
            );
            assert_eq!(uv_at(&print, -0.66, 0.33), [left_u, 1.0], "left, heel");
        }
        // A quarter turn to the left faces -x, and the left is +z.
        let turned = Transform::from_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
        world.entity_mut(unit).insert(GlobalTransform::from(turned));
        let print = step(&mut world, unit, *b"$FL0", Vec3::ZERO);
        assert_eq!(uv_at(&print, -0.33, 0.66), [1.0, 0.0], "left, toe, turned");
    }

    /// A print grows with its unit, and a mount's with the mount's own column too.
    #[test]
    fn a_print_has_the_true_scale_of_what_steps() {
        let Some((mut world, unit)) = on_snow() else {
            return;
        };
        let sized = |scale: f32| GlobalTransform::from_scale(Vec3::splat(scale));
        world.entity_mut(unit).insert(sized(2.0));
        let print = step(&mut world, unit, *b"$FR0", Vec3::ZERO);
        assert_eq!(
            uv_at(&print, 1.32, -0.66),
            [1.0, 0.0],
            "a unit twice the size"
        );

        // The rider's own row has no say in the ink's size.
        let mount = world.spawn((wear(PRINTS), sized(3.0), ChildOf(unit))).id();
        let print = step(&mut world, mount, *b"$FR0", Vec3::ZERO);
        assert_eq!(
            uv_at(&print, 1.98, -0.99),
            [1.0, 0.0],
            "a mount of 1.5 under it"
        );
    }

    /// A print reaches as far down as its larger side reaches out, 0.66 yd here.
    #[test]
    fn a_print_reaches_down_as_far_as_out() {
        let Some((mut world, unit)) = on_snow() else {
            return;
        };
        for (over, prints) in [(0.6, true), (0.7, false)] {
            let print = step(&mut world, unit, *b"$FL0", Vec3::Y * over);
            assert_eq!(!print.is_empty(), prints, "{over} yd over the ground");
        }
    }

    #[test]
    fn fade_matches_the_reference_ramp() {
        assert_eq!(fade(0.0), 127.0 / 255.0);
        assert_eq!(fade(1.0), 127.0 / 255.0);
        assert_eq!(fade(3.0), 127.0 / 255.0);
        // t = 0.25, floor(63.75) = 63.
        assert_eq!(fade(4.5), 63.0 / 255.0);
        // t = 0.002 reaches 0 before death.
        assert_eq!(fade(5.988), 0.0);
        assert_eq!(fade(6.0), 0.0);
        assert_eq!(fade(7.0), 0.0);
    }

    /// A print also lands on a face that points down, which the reference's gather keeps.
    #[test]
    fn a_print_lands_on_a_face_that_points_down() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.spawn((
            benilla_world::collision::GroundDecalSurface,
            avian3d::prelude::Collider::trimesh(
                vec![
                    Vec3::new(-9.0, -0.5, -9.0),
                    Vec3::new(9.0, -0.5, -9.0),
                    Vec3::new(0.0, -0.5, 9.0),
                ],
                vec![[0, 1, 2]],
            ),
        ));
        let landed = world.run_system_once(|decals: WorldDecal| {
            let ink = FootprintParams {
                texture_id: 0,
                across: 0.8,
                along: 1.6,
            };
            let frame = print_frame(&ink, 1.0, Vec3::ZERO, 0.0).unwrap();
            decals.project(&mut Vec::new(), &frame, |_| 1.0, |x, z| frame.rect_uv(x, z))
        });
        assert!(landed.unwrap());
    }

    /// A step on the floor of a GameObject whose model is a WMO, a storey over the ground, prints on
    /// that floor where its material takes prints, and not on the ground; where the model is hidden,
    /// it prints on neither.
    #[test]
    fn a_print_lands_on_a_world_objects_floor() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        // Snow, then wood.
        for (terrain, takes) in [(3, true), (4, false)] {
            let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footsteps");
            let (mut world, unit) = printer(steps, terrain);
            world.spawn((
                square(20.0, -8.0),
                benilla_world::collision::GroundDecalSurface,
            ));
            let object = world
                .spawn((
                    benilla_world::decal::PosedDecalSurface(square(5.0, -2.0)),
                    Transform::from_xyz(3.0, 2.0, 0.0),
                ))
                .id();
            let print = step(&mut world, unit, *b"$FL0", Vec3::ZERO);
            assert_eq!(!print.is_empty(), takes, "terrain {terrain}");
            let on_floor = |(pos, _): &([f32; 3], [f32; 2])| pos[1].abs() < 1e-4;
            assert!(print.iter().all(on_floor), "terrain {terrain}");
            // The model alone: the floor's material still says that it takes prints.
            world.entity_mut(object).insert(Visibility::Hidden);
            let hidden = step(&mut world, unit, *b"$FL0", Vec3::ZERO);
            assert!(hidden.is_empty(), "hidden, {terrain}");
        }
    }

    /// On the floor of a turned GameObject whose model is a WMO, a print has the size, the side and
    /// the reach that it has on the ground, and lies along the unit's facing.
    #[test]
    fn a_print_on_a_world_objects_floor_lies_as_on_the_ground() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footstep catalog");
        let (mut world, unit) = printer(steps, 3);
        world.spawn((
            benilla_world::decal::PosedDecalSurface(square(5.0, -2.0)),
            Transform::from_xyz(1.0, 2.0, 0.0).with_rotation(Quat::from_rotation_y(0.5)),
        ));
        for (ident, left_u) in [(*b"$FL0", 1.0), (*b"$FR0", 0.0)] {
            let print = step(&mut world, unit, ident, Vec3::ZERO);
            assert_eq!(uv_at(&print, -0.66, -0.33), [left_u, 0.0], "left, toe");
            assert_eq!(
                uv_at(&print, 0.66, 0.33),
                [1.0 - left_u, 1.0],
                "right, heel"
            );
        }
        for (over, prints) in [(0.6, true), (0.7, false)] {
            let print = step(&mut world, unit, *b"$FL0", Vec3::Y * over);
            assert_eq!(!print.is_empty(), prints, "{over} yd over the floor");
        }
    }
}
