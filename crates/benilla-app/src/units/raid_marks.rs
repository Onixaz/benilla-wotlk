//! Raid-target marker overhead billboards, the name render's marker leg: each unit holding a mark
//! on the 8-slot board (`GroupState::raid_targets`), without a live V-nameplate (`[unit+0xc38] ==
//! 0`; the plate shows its own raid icon) and not dead gets a world billboard, the unit quad
//! LUT `(-.5,1,0),(.5,1,0),(.5,0,0),(-.5,0,0)` over the 4-column `UI-RaidTargetingIcons` atlas
//! (`col = idx&3`, `row = idx>>2`, cell 0.25), indices `{0,1,3,3,1,2}`.
//!
//! Seat: with the unit's name shown, the bottom sits at `anchor + (lineCount + 1) * scale`, one
//! line pitch above the name block; else at the anchor. `scale` is the names' height law
//! ([`crate::units::nameplates::height_scale`]).
//!
//! Size: a fixed one-unit world quad; `scale` never enters its geometry, and the billboard chain
//! renormalizes the basis to unit length.
//!
//! The gate (`0x7e5340`, shared by the name pass's draw at `0x7e5846` and its clear at `0x7e640d`):
//! for a unit (type mask 8, `0x7e5359`; any other object skips both tests), no plate and not dead
//! (vtable `+0x128`: signed `UNIT_FIELD_HEALTH <= 0`, `0x716490`, or for a player that or the ghost
//! flag, `0x6dac10`); then the UI shown and an icon below 8.
//!
//! Drawn in the names' world pass, unlit and blended. Deviation: no depth write, as for the names,
//! because blended sorting looks the same.

use bevy::prelude::*;

use crate::units::entities::{overhead_anchor, BoneAttach, OverheadFallback};
use crate::units::nameplates::{height_scale, Nameplates};
use crate::units::vplates::VPlates;
use crate::windows::party::GroupState;
use benilla_session::net::GuidIndex;
use benilla_world::view::WorldCamera;

/// The mark atlas: 4x2 icons in a 4-column grid, cell 0.25.
const MARK_TEXTURE: &str = "mpq://interface/targetingframe/ui-raidtargetingicons.blp";

/// The marker's world size: one unit, independent of the name `scale`.
const MARK_WORLD_SIZE: f32 = 1.0;

/// One live marker: the billboard entity and the unit it rides.
#[derive(Clone, Copy)]
struct LiveMark {
    marker: Entity,
    unit: Entity,
}

/// The shared material, one lazy quad mesh per icon, and the live marker per board slot.
#[derive(Resource, Default)]
pub(crate) struct RaidMarks {
    material: Option<Handle<StandardMaterial>>,
    meshes: [Option<Handle<Mesh>>; 8],
    live: [Option<LiveMark>; 8],
}

/// A root-level mark billboard, following its unit. Like the names it casts no shadow-map shadow.
#[derive(Component)]
#[require(bevy::light::NotShadowCaster)]
struct RaidMarkBillboard;

/// The marker quad for one wire icon: the LUT, the atlas cell, the index list.
fn mark_mesh(icon: u32) -> Mesh {
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::{Indices, PrimitiveTopology};

    let (u0, v0) = ((icon & 3) as f32 * 0.25, (icon >> 2) as f32 * 0.25);
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_POSITION,
        vec![
            [-0.5, 1.0, 0.0],
            [0.5, 1.0, 0.0],
            [0.5, 0.0, 0.0],
            [-0.5, 0.0, 0.0],
        ],
    );
    mesh.insert_attribute(
        Mesh::ATTRIBUTE_UV_0,
        vec![
            [u0, v0],
            [u0 + 0.25, v0],
            [u0 + 0.25, v0 + 0.25],
            [u0, v0 + 0.25],
        ],
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 0.0, 1.0]; 4]);
    mesh.insert_indices(Indices::U32(vec![0, 1, 3, 3, 1, 2]));
    mesh
}

/// The marker's transform for `unit` this frame, seated per. Generic over the joint-globals filter,
/// like [`overhead_anchor`].
fn mark_place<F: bevy::ecs::query::QueryFilter>(
    unit: Entity,
    tf: &Transform,
    plates: &Nameplates,
    facing: Quat,
    attach: &Query<&BoneAttach>,
    poses: &Query<&benilla_world::rig_anim::RigPose>,
    fallback: &Query<&OverheadFallback>,
    globals: &Query<&GlobalTransform, F>,
    mounts: &Query<(), With<crate::units::entities::mount::MountChild>>,
) -> Transform {
    let anchor = overhead_anchor(unit, tf, attach, poses, fallback, globals, mounts);
    // `scale` drives only the seat, never the quad size.
    let scale = height_scale(anchor.y - tf.translation.y);
    let lift = match plates.line_count(unit) {
        Some(lines) => (lines as f32 + 1.0) * scale,
        None => 0.0,
    };
    Transform {
        translation: anchor + Vec3::Y * lift,
        rotation: facing,
        scale: Vec3::splat(MARK_WORLD_SIZE),
    }
}

/// Walks the 8-slot board, resolves each marked guid to its streamed entity (an unstreamed unit
/// draws nothing), applies the plate exclusion and (re)builds the billboards. Runs after the name
/// driver, whose line counts seat it; [`place_raid_marks`] re-seats every frame.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn drive_raid_marks(
    mut commands: Commands,
    group: Res<GroupState>,
    index: Res<GuidIndex>,
    vplates: Res<VPlates>,
    world_ui: Res<crate::ui_host::script::WorldUiShown>,
    plates: Res<Nameplates>,
    units: Query<&Transform, crate::ui_host::portrait::NotBooth>,
    stores: Query<&benilla_session::net::ObjectStore>,
    camera: Query<&Transform, (With<WorldCamera>, crate::ui_host::portrait::NotBooth)>,
    anchor_q: (
        Query<&BoneAttach>,
        Query<&benilla_world::rig_anim::RigPose>,
        Query<&OverheadFallback>,
        Query<&GlobalTransform>,
        Query<(), With<crate::units::entities::mount::MountChild>>,
    ),
    mut marks: ResMut<RaidMarks>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    asset_server: Res<AssetServer>,
) {
    let Ok(cam_tf) = camera.single() else {
        return;
    };
    let facing = cam_tf.rotation;
    let material = marks
        .material
        .get_or_insert_with(|| {
            materials.add(StandardMaterial {
                base_color: Color::WHITE,
                base_color_texture: Some(asset_server.load::<Image>(MARK_TEXTURE)),
                // The names' world-pass state: unlit, depth-tested, blended, no depth write.
                unlit: true,
                alpha_mode: AlphaMode::Blend,
                cull_mode: None,
                ..default()
            })
        })
        .clone();

    for slot in 0..8usize {
        // No mark while the UI is hidden (`0x7e537d`).
        let guid = if world_ui.0 {
            group.raid_targets[slot]
        } else {
            0
        };
        let unit = (guid != 0)
            .then(|| index.0.get(&guid).copied())
            .flatten()
            // The plate exclusion, a dead unit or ghost (`0x7e536c`) and a despawning unit all drop
            // the marker. Only a unit is asked if it is dead (`0x7e5359`): another object passes.
            .filter(|e| {
                !vplates.0.contains(e)
                    && !stores
                        .get(*e)
                        .is_ok_and(|s| s.0.is_unit() && reads_dead_or_ghost(&s.0))
                    && units.contains(*e)
            });
        let stale = match (marks.live[slot], unit) {
            (Some(live), Some(unit)) if live.unit == unit => continue, // placed per frame below
            (live, _) => live,
        };
        if let Some(live) = stale {
            if let Ok(mut e) = commands.get_entity(live.marker) {
                e.despawn();
            }
            marks.live[slot] = None;
        }
        let Some(unit) = unit else {
            continue;
        };
        let mesh = marks.meshes[slot]
            .get_or_insert_with(|| meshes.add(mark_mesh(slot as u32)))
            .clone();
        let place = units.get(unit).map(|tf| {
            mark_place(
                unit,
                tf,
                &plates,
                facing,
                &anchor_q.0,
                &anchor_q.1,
                &anchor_q.2,
                &anchor_q.3,
                &anchor_q.4,
            )
        });
        let marker = commands
            .spawn((
                Mesh3d(mesh),
                MeshMaterial3d(material.clone()),
                place.unwrap_or_default(),
                RaidMarkBillboard,
            ))
            .id();
        marks.live[slot] = Some(LiveMark { marker, unit });
    }
}

/// The gate's dead test, the unit's vtable `+0x128`: signed `UNIT_FIELD_HEALTH <= 0` (`0x716490`),
/// or a player's ghost flag, `PLAYER_FLAGS` `0x10` (`0x6dac10`). No max-health leg and no feign
/// death; a creature has no `PLAYER_FLAGS`, so its ghost leg reads clear.
fn reads_dead_or_ghost(fields: &benilla_protocol::ObjectFields) -> bool {
    (fields.unit_health().unwrap_or(0) as i32) <= 0 || fields.player_is_ghost()
}

/// Seats every live marker from this frame's pose, in the nameplate placer's window,
/// so a moving unit's mark never trails its name.
#[allow(clippy::type_complexity)]
fn place_raid_marks(
    marks: Res<RaidMarks>,
    plates: Res<Nameplates>,
    camera: Query<&Transform, (With<WorldCamera>, Without<RaidMarkBillboard>)>,
    units: Query<&Transform, (Without<RaidMarkBillboard>, Without<WorldCamera>)>,
    mut mark_tfs: Query<
        (&mut Transform, &mut GlobalTransform),
        (
            With<RaidMarkBillboard>,
            crate::units::nameplates::NotViewOrLight,
        ),
    >,
    anchor_q: (
        Query<&BoneAttach>,
        Query<&benilla_world::rig_anim::RigPose>,
        Query<&OverheadFallback>,
        Query<&GlobalTransform, Without<RaidMarkBillboard>>,
        Query<(), With<crate::units::entities::mount::MountChild>>,
    ),
) {
    let Ok(cam_tf) = camera.single() else {
        return;
    };
    let facing = cam_tf.rotation;
    for live in marks.live.iter().flatten() {
        let (Ok(tf), Ok((mut mtf, mut mglobal))) =
            (units.get(live.unit), mark_tfs.get_mut(live.marker))
        else {
            continue; // spawned this frame and not flushed, or the unit is despawning
        };
        let place = mark_place(
            live.unit,
            tf,
            &plates,
            facing,
            &anchor_q.0,
            &anchor_q.1,
            &anchor_q.2,
            &anchor_q.3,
            &anchor_q.4,
        );
        *mtf = place;
        *mglobal = GlobalTransform::from(place);
    }
}

/// Registers the marker driver, after the name driver and the V-plate drive, and the placer.
pub(crate) struct RaidMarksPlugin;

impl Plugin for RaidMarksPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RaidMarks>()
            .add_systems(
                PostUpdate,
                // The render's overhead marks (`0x4f8ea0`), off the plates' verdicts.
                drive_raid_marks
                    .in_set(crate::game_loop::RenderStep::UiRender)
                    .after(crate::units::nameplates::drive_nameplates)
                    .after(crate::units::vplates::VPlateSet)
                    // The world frame's strata render ahead of the panels' model frames.
                    .before(crate::ui_host::portrait::ModelFrames),
            )
            .add_systems(
                PostUpdate,
                // The overhead marks, off the seated names, ahead of the world render (`0x4f8ea0` at
                // `0x4fb03d`).
                place_raid_marks
                    .in_set(crate::game_loop::RenderStep::World)
                    .after(crate::units::nameplates::NameSeat)
                    .before(benilla_world::schedule::WorldStage::Present)
                    .before(benilla_world::schedule::WorldWork::Render)
                    .after(bevy::transform::TransformSystems::Propagate)
                    .before(benilla_world::scene_draw::ViewFill),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mark spawns out of the shadow maps, as the names do.
    #[test]
    fn a_mark_casts_no_shadow() {
        let mut world = World::new();
        let mark = world.spawn(RaidMarkBillboard).id();
        assert!(world.get::<bevy::light::NotShadowCaster>(mark).is_some());
    }

    /// Skull is Lua index 8, wire icon 7.
    #[test]
    fn mark_mesh_matches_the_lut_and_atlas_laws() {
        let mesh = mark_mesh(0);
        let pos = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .and_then(|a| a.as_float3())
            .unwrap()
            .to_vec();
        assert_eq!(
            pos,
            vec![
                [-0.5, 1.0, 0.0],
                [0.5, 1.0, 0.0],
                [0.5, 0.0, 0.0],
                [-0.5, 0.0, 0.0]
            ],
            "the unit-quad LUT"
        );
        let cell = |icon: u32| {
            let mesh = mark_mesh(icon);
            let uvs = match mesh.attribute(Mesh::ATTRIBUTE_UV_0).unwrap() {
                bevy::mesh::VertexAttributeValues::Float32x2(v) => v.clone(),
                other => panic!("uv attribute shape: {other:?}"),
            };
            uvs[0] // the TL corner names the cell
        };
        assert_eq!(cell(0), [0.0, 0.0], "star: col 0, row 0");
        assert_eq!(cell(3), [0.75, 0.0], "triangle: col 3, row 0");
        assert_eq!(cell(4), [0.0, 0.25], "moon: col 0, row 1");
        assert_eq!(cell(7), [0.75, 0.25], "skull: col 3, row 1");
    }

    /// One marked unit with `fields` (none: no store), after a frame: whether its marker stands.
    fn marked_with(fields: Option<&[(u16, u32)]>) -> bool {
        const MARKED: u64 = 7;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .init_resource::<VPlates>()
            .init_resource::<Nameplates>()
            .init_resource::<crate::ui_host::script::WorldUiShown>()
            .add_systems(Update, drive_raid_marks);
        app.world_mut().spawn((Transform::default(), WorldCamera));
        let unit = app.world_mut().spawn(Transform::default()).id();
        if let Some(pairs) = fields {
            app.world_mut()
                .entity_mut(unit)
                .insert(benilla_session::net::ObjectStore(
                    benilla_protocol::ObjectFields::from_pairs(pairs),
                ));
        }
        app.insert_resource(GuidIndex([(MARKED, unit)].into()));
        let mut group = GroupState::default();
        group.raid_targets[7] = MARKED;
        app.insert_resource(group);
        app.insert_resource(RaidMarks {
            material: Some(Handle::default()),
            ..default()
        });
        app.update();
        app.world().resource::<RaidMarks>().live[7].is_some()
    }

    /// The gate's dead test (`0x7e536c`, vtable `+0x128`): signed health at or below 0
    /// (`0x716490`), or a player's ghost flag (`0x6dac10`), with no max-health leg and no feign
    /// death; asked of a unit only (`0x7e5359`).
    #[test]
    fn a_dead_unit_or_a_ghost_wears_no_mark() {
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_PLAYER_FLAGS, FIELD_UNIT_DYNAMIC_FLAGS, FIELD_UNIT_HEALTH,
            FIELD_UNIT_MAXHEALTH,
        };
        // OBJECT_FIELD_TYPE: a creature `0x9`, a player `0x19`.
        const CREATURE: (u16, u32) = (FIELD_OBJECT_TYPE, 0x9);
        const PLAYER: (u16, u32) = (FIELD_OBJECT_TYPE, 0x19);
        assert!(
            marked_with(Some(&[CREATURE, (FIELD_UNIT_HEALTH, 1)])),
            "alive"
        );
        assert!(
            !marked_with(Some(&[
                CREATURE,
                (FIELD_UNIT_HEALTH, 0),
                (FIELD_UNIT_MAXHEALTH, 100)
            ])),
            "dead"
        );
        assert!(
            !marked_with(Some(&[CREATURE, (FIELD_UNIT_MAXHEALTH, 100)])),
            "a dead unit's create sends no health, which reads 0"
        );
        assert!(
            !marked_with(Some(&[CREATURE, (FIELD_UNIT_HEALTH, 0)])),
            "no max-health leg"
        );
        assert!(
            !marked_with(Some(&[CREATURE, (FIELD_UNIT_HEALTH, 0x8000_0000)])),
            "the health is signed"
        );
        assert!(
            !marked_with(Some(&[
                PLAYER,
                (FIELD_UNIT_HEALTH, 1),
                (FIELD_PLAYER_FLAGS, 0x10)
            ])),
            "a ghost, at health 1"
        );
        assert!(
            marked_with(Some(&[
                PLAYER,
                (FIELD_UNIT_HEALTH, 1),
                (FIELD_PLAYER_FLAGS, 0x1)
            ])),
            "another player flag"
        );
        assert!(
            marked_with(Some(&[
                CREATURE,
                (FIELD_UNIT_HEALTH, 1),
                (
                    FIELD_UNIT_DYNAMIC_FLAGS,
                    benilla_protocol::field::UNIT_DYNFLAG_DEAD
                )
            ])),
            "feign death keeps the mark"
        );
        assert!(marked_with(None), "a unit whose fields have not streamed");
        assert!(
            marked_with(Some(&[(FIELD_OBJECT_TYPE, 0x21)])),
            "a game object is not asked if it is dead (`0x7e5359`)"
        );
        assert!(
            marked_with(Some(&[(FIELD_OBJECT_TYPE, 0x81)])),
            "nor is a corpse"
        );
    }

    /// A mark goes with the hidden UI (`0x7e537d`).
    #[test]
    fn a_hidden_ui_takes_the_marks_down() {
        const MARKED: u64 = 7;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .init_resource::<VPlates>()
            .init_resource::<Nameplates>()
            .init_resource::<crate::ui_host::script::WorldUiShown>()
            .add_systems(Update, drive_raid_marks);
        app.world_mut().spawn((Transform::default(), WorldCamera));
        let unit = app.world_mut().spawn(Transform::default()).id();
        let marker = app.world_mut().spawn(RaidMarkBillboard).id();
        app.insert_resource(GuidIndex([(MARKED, unit)].into()));
        let mut group = GroupState::default();
        group.raid_targets[0] = MARKED;
        app.insert_resource(group);
        let mut marks = RaidMarks {
            material: Some(Handle::default()),
            ..default()
        };
        marks.live[0] = Some(LiveMark { marker, unit });
        app.insert_resource(marks);

        app.update();
        assert!(app.world().get_entity(marker).is_ok(), "the UI shows");
        app.world_mut()
            .resource_mut::<crate::ui_host::script::WorldUiShown>()
            .0 = false;
        app.update();
        assert!(app.world().get_entity(marker).is_err(), "the UI is hidden");
        assert!(app.world().resource::<RaidMarks>().live[0].is_none());
    }
}
