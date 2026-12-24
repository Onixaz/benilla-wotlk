//! Footprint decals on snow and sand, through the shared decal projector
//! ([`benilla_world::decal`]). A print is projected once when its foot plants and its triangles
//! replay with the current alpha until it fades, as the reference's per-frame draw does.
//!
//! - Surface: `TerrainType.Flags & 1` (Snow and Sand, `0x79fab8`) on the unit's one resolved
//!   surface (the unit object's `+0xa40`, `0x723b61`), which the decal, the spray and `$FSD` share;
//!   in a building or on a dock it is the floor's. Aboard a transport no step leaves a print.
//! - Trigger: the per-foot tags `$xL*`/`$xR*` of [`AnimSoundEvent`], placed at the event's authored
//!   offset through the live bone; `$FSD` is sound-only.
//! - Ink and size: `CreatureModelData.FootprintTextureID` to `FootprintTextures.dbc`, Length and
//!   Width in inches (1/36 yd) times the unit's true scale (`0x71fb60`), a mount's ink times the
//!   mounted true scale with its display column in; `0xFFFFFFFF` is printless. The texture is a
//!   left foot; right prints mirror.
//! - Caps: ring pools of 64 for the local player and 512 for everyone else.
//! - Suppressed by the handler's own gates ([`crate::footfall`]), then by the `showfootprints` CVar
//!   and the unit's model row (`CreatureModelData.Flags & 0x20`, `0x723b14`), which stop the decal
//!   alone; water does not suppress it.
//!
//! Draw state, as the reference's: src-alpha blend, no depth write, unlit, white vertex RGB with
//! the fade in alpha; the ink's darkness is the texture's.
//! Untraced: the forward-axis sign, the uv1 64x8 edge-fade ramp (not modelled) and the order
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
use benilla_formats::FootstepCatalog;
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
/// Half-height of the projection slab about the foot: reaches the ground under a lifted foot
/// bone without painting a terrace below.
const SLAB_HALF_HEIGHT: f32 = 1.0;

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

/// The box a print projects in, turned with the foot.
fn print_frame(foot: Vec3, yaw: f32, half_wid: f32, half_len: f32) -> DecalFrame {
    DecalFrame {
        center: foot,
        sin: yaw.sin(),
        cos: yaw.cos(),
        min_x: -half_wid,
        max_x: half_wid,
        min_z: -half_len,
        max_z: half_len,
        min_y: -SLAB_HALF_HEIGHT,
        max_y: SLAB_HALF_HEIGHT,
        // The reference gathers a print's faces apart from its other decals (`0x7a5f20`), without a
        // test of the way they point, and copies them all (`0x79fc12`-`0x79fcb1`).
        down_faces: true,
    }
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
        // The facing maps to the frame's -z axis, so v = 0 is the toe; the reference's sign is
        // untraced, and a backwards print flips one sign here.
        let (world_scale, rotation, _) = transform.to_scale_rotation_translation();
        let yaw = rotation.to_euler(EulerRot::YXZ).0;
        // The event model's world scale is the true scale: the unit's, or a mount's with its column.
        let scale = world_scale.x.max(0.0);
        let (half_len, half_wid) = (params.length * scale * 0.5, params.width * scale * 0.5);
        if half_len <= 0.0 || half_wid <= 0.0 {
            continue;
        }
        let frame = print_frame(foot, yaw, half_wid, half_len);
        let mirror = side == b'R';
        let mut verts = Vec::new();
        let projected = decals.project(
            &mut verts,
            &frame,
            |_| 1.0,
            |x, z| {
                let [u, v] = frame.rect_uv(x, z);
                [if mirror { 1.0 - u } else { u }, v]
            },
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

    /// A display that prints, and one whose row says it leaves none.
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

    /// The print of one step of `unit` at the origin, through the system; `None` when it leaves none.
    fn step(world: &mut World, unit: Entity) -> Option<Vec<EffectVertex>> {
        use bevy::ecs::message::Messages;
        use bevy::ecs::system::RunSystemOnce;
        world.insert_resource(Footprints::default());
        world.resource_mut::<Messages<AnimSoundEvent>>().clear();
        world.write_message(AnimSoundEvent {
            entity: unit,
            ident: *b"$FL0",
            data: 0,
            anim_id: 0,
            pos: Some(Vec3::ZERO),
        });
        world.run_system_once(spawn_footprints).unwrap();
        let print = world.resource_mut::<Footprints>().shared.pop_front();
        print.map(|p| p.verts)
    }

    /// A step on snow prints; one the handler's gates stop, `showfootprints` 0 and the unit's model
    /// row each leave none.
    #[test]
    fn each_gate_of_a_print_stops_it() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footstep catalog");
        let (mut world, unit) = printer(steps, 3);
        world.spawn((
            square(9.0, 0.0),
            benilla_world::collision::GroundDecalSurface,
        ));
        let printed = |world: &mut World| step(world, unit).is_some();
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
            let frame = print_frame(Vec3::ZERO, 0.0, 0.2, 0.4);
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
            let print = step(&mut world, unit);
            assert_eq!(print.is_some(), takes, "terrain {terrain}");
            let on_floor = |v: &EffectVertex| v.pos[1].abs() < 1e-4;
            assert!(print.iter().flatten().all(on_floor), "terrain {terrain}");
            // The model alone: the floor's material still says that it takes prints.
            world.entity_mut(object).insert(Visibility::Hidden);
            assert!(step(&mut world, unit).is_none(), "hidden, {terrain}");
        }
    }
}
