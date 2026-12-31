//! The ground-targeting AoE reticle: the terrain-projected decal under a location cast's cursor.
//! Only a targeting word passing the reference's wants-location test (`& 0x60`) draws one; a bag
//! click or a world GameObject click arms the same cursor and draws none.
//!
//! The reference projects a decal for an area spell: the picked ground point ± r horizontally and ±
//! 2.0 vertically, axis-aligned, through the selection ring's ground-decal projector
//! ([`benilla_world::decal`]). The texture carries the colour, `Spell-Shadow-Acceptable.blp` in
//! range and `Spell-Shadow-Unacceptable.blp` out of it, under a white vertex colour.
//!
//! The radius is `ground_cast_radius` (the current cast radius, clamped to 20.0), after spell-mod
//! op 6. Out of range forces it to 0.0, and 0.0 draws at the 1.3888889 default. With no world hit
//! nothing is drawn: the reference resets its draw state every hover pass ([`ReticleCell`]), and
//! a point past four times the max range leaves it reset. While a placement preview stands, the
//! in-range decal gives way to it (`0x4f8a72`-`0x4f8a82`). Over a unit the decal
//! lands on the ground behind it, since a dest-only word's pick skips the object trace.
//!
//! The reference's second pass also projects onto liquid (flags `0x0f0000`); the decal surfaces
//! have no liquid yet, so the reticle vanishes over water.

use bevy::prelude::*;

use crate::entities::PlacementPreview;
use crate::net::{ObjectStore, SelfPlayer};
use crate::spell::{ground_cast_radius, SpellTargeting, TargetingWants};
use crate::target::PickOcclusion;
use crate::ui_action::Spells;
use benilla_world::decal::{DecalFrame, ReceiverStamp, WorldDecal};
use benilla_world::particles::buffer::EffectVertex;
use benilla_world::view::WorldCamera;

/// The footprint for a zero radius, out of range or rowless.
const RETICLE_DEFAULT_RADIUS: f32 = 1.388_889;
/// The box's vertical half-height, fixed, not radius-scaled like the ring's.
const RETICLE_VERT: f32 = 2.0;

/// The two state textures; the draw waits until they are loaded.
#[derive(Resource)]
pub(super) struct ReticleAssets {
    acceptable: Handle<Image>,
    unacceptable: Handle<Image>,
}

/// The reticle: its projection, cached against a key and pushed onto the effect stream each frame.
#[derive(Resource, Default)]
pub(super) struct ReticleState {
    verts: Vec<EffectVertex>,
    key: ReticleKey,
    acceptable: bool,
    shown: bool,
}

/// The projection's rebuild inputs: a still cursor costs one compare.
#[derive(Default, PartialEq, Clone, Copy)]
struct ReticleKey {
    center: Vec3,
    radius: f32,
    /// A deck can pass under a resting pointer.
    receivers: ReceiverStamp,
}

/// The reticle's state cell (`[0xac79a4]`). The world frame's layer update stores "not drawn"
/// every pass (`0x4fa266`) and only its terrain track lowers it, from the range check's answer
/// (`0x803ee0`): in range (`0x4f67e7`), out of range (`0x4f67c9`), and "not drawn" again for a
/// point past four times the max range (`0x4f67bd`). The world frame's exit stores "not drawn" as
/// its last write (`0x4f5c67`), and the draw skips that state (`0x4f9122`).
#[derive(Resource, Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ReticleCell {
    /// State 0: the acceptable decal.
    InRange,
    /// State 1: the unacceptable decal.
    OutOfRange,
    /// State 3: nothing is drawn.
    #[default]
    NotDrawn,
}

impl ReticleCell {
    /// The draw's test (`0x4f9122`): a state of 2 or more draws nothing.
    fn draws(self) -> bool {
        self != Self::NotDrawn
    }
}

/// Stores `to` into the cell; a world without the target plugin holds none.
pub(crate) fn store_cell(world: &mut World, to: ReticleCell) {
    if let Some(mut cell) = world.get_resource_mut::<ReticleCell>() {
        if *cell != to {
            *cell = to;
        }
    }
}

pub(super) fn setup_reticle(mut commands: Commands, asset_server: Res<AssetServer>) {
    commands.insert_resource(ReticleAssets {
        acceptable: asset_server
            .load::<Image>("mpq://interface/spellshadow/spell-shadow-acceptable.blp"),
        unacceptable: asset_server
            .load::<Image>("mpq://interface/spellshadow/spell-shadow-unacceptable.blp"),
    });
    commands.init_resource::<ReticleState>();
}

/// Places, sizes and colours the reticle while a location cast awaits its click. Runs after the
/// targeting cursor drive, whose terrain leg lowered [`ReticleCell`] this pass: one range answer
/// for the cursor and the decal, as in the reference.
///
/// Both of the reference's guards, in order: the is-targeting test, then the wants-location test
/// (`0x4f66cc`, `0x4f66d9`). Either false returns before the cell is lowered, so a lock or enchant
/// word (`0x4000`, `0x0010`) draws no decal. The reference's pick is word-gated and ours is not,
/// so this consumer carries the guard, through [`SpellTargeting::spell_for`].
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
pub(super) fn update_reticle(
    targeting: Res<SpellTargeting>,
    cell: Res<ReticleCell>,
    occlusion: Res<PickOcclusion>,
    spells: Option<Res<Spells>>,
    spell_mods: Res<crate::spell::SpellModifiers>,
    self_store: Query<&ObjectStore, With<SelfPlayer>>,
    decals: WorldDecal,
    mut state: ResMut<ReticleState>,
) {
    let state = &mut *state;
    let (Some(spell_id), Some(point), true) = (
        targeting.spell_for(TargetingWants::Location),
        occlusion.ground_point(),
        cell.draws(),
    ) else {
        // Not targeting, a word that wants no location, no world hit, or a cell left at "not
        // drawn" (a frame holds the mouse focus, or the point is far): nothing is drawn.
        state.shown = false;
        return;
    };
    let acceptable = *cell == ReticleCell::InRange;
    // Out of range forces radius 0.0, which draws at the default.
    let radius = if acceptable {
        let level = self_store
            .single()
            .ok()
            .and_then(|s| s.0.unit_level())
            .unwrap_or(1);
        ground_cast_radius(spells.as_deref(), spell_id, level, &spell_mods)
    } else {
        0.0
    };
    let radius = if radius > 0.0 {
        radius
    } else {
        RETICLE_DEFAULT_RADIUS
    };
    let frame = reticle_frame(point, radius);
    let key = ReticleKey {
        center: point,
        radius,
        receivers: decals.receivers().stamp(&frame),
    };
    if !(state.shown && key == state.key && state.acceptable == acceptable) {
        state.verts.clear();
        state.key = key;
        state.acceptable = acceptable;
        // Box to [0,1]² UVs, the reference's 0.5 UV bias. The vertical fade is the ring's, so a
        // draped wall piece dims rather than smears.
        decals.project(
            &mut state.verts,
            &frame,
            |p| ((RETICLE_VERT - p.y.abs()) / RETICLE_VERT).clamp(0.0, 1.0),
            |x, z| frame.rect_uv(x, z),
        );
    }
    state.shown = !state.verts.is_empty();
}

/// Whether the draw runs: a projection from this frame's pass, a cell under 2 (`0x4f9122`), and no
/// placement preview standing in for the in-range decal (`0x4f8a72`-`0x4f8a82`).
fn drawn(state: &ReticleState, cell: ReticleCell, preview: bool) -> bool {
    let replaced = preview && cell == ReticleCell::InRange;
    cell.draws() && !replaced && state.shown && !state.verts.is_empty()
}

/// Whether the reticle would be drawn now, as [`push_reticle`] asks it.
#[cfg(test)]
pub(crate) fn drawn_in(world: &World) -> bool {
    drawn(
        world.resource::<ReticleState>(),
        *world.resource::<ReticleCell>(),
        world
            .get_resource::<PlacementPreview>()
            .is_some_and(PlacementPreview::made),
    )
}

/// Pushes the shown reticle onto the effect stream: vertex colour `0xffffffff`, alpha blend (the
/// reference's blend mode 2), no fog.
pub(super) fn push_reticle(
    assets: Option<Res<ReticleAssets>>,
    state: Option<Res<ReticleState>>,
    cell: Option<Res<ReticleCell>>,
    preview: Option<Res<PlacementPreview>>,
    cam: Query<Entity, With<WorldCamera>>,
    mut draw: benilla_world::particles::buffer::WorldEffectDraw,
) {
    let (Some(assets), Some(state)) = (assets, state) else {
        return;
    };
    let Ok(cam) = cam.single() else { return };
    // The cell is read at the draw (`0x4f9122`): the exit's store behind this frame's pass
    // (`0x4f5c67`) draws nothing.
    let preview = preview.is_some_and(|p| p.made());
    if !drawn(
        &state,
        cell.as_deref().copied().unwrap_or_default(),
        preview,
    ) {
        return;
    }
    let texture = if state.acceptable {
        assets.acceptable.id()
    } else {
        assets.unacceptable.id()
    };
    let mut batch = draw
        .batch(cam, texture)
        .anchored(state.key.center)
        // The pre-water decal band, the reference's pass (flags `0x200122`).
        .rung(
            benilla_world::sky_order::Rung::RETICLE,
            benilla_world::sky_order::Rung::DECAL_RASTER,
        );
    batch.extend(state.verts.iter().map(|v| EffectVertex {
        pos: v.pos,
        uv: v.uv,
        color: [1.0, 1.0, 1.0, v.color[3]],
    }));
    batch.tris();
}

/// The reticle's box about `point`, `radius` to each side and [`RETICLE_VERT`] up and down.
fn reticle_frame(point: Vec3, radius: f32) -> DecalFrame {
    DecalFrame {
        center: point,
        sin: 0.0,
        cos: 1.0,
        min_x: -radius,
        max_x: radius,
        min_z: -radius,
        max_z: radius,
        min_y: -RETICLE_VERT,
        max_y: RETICLE_VERT,
        // Mode 5 (`0x4f8cd3`).
        down_faces: true,
        // And bit 0: the lifts in a building take it too.
        lifts: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spell::CastCommit;
    use avian3d::prelude::Collider;
    use benilla_world::collision::GroundDecalSurface;
    use benilla_world::decal::PosedDecalSurface;
    use bevy::ecs::system::RunSystemOnce;

    /// The reticle's mode is 5 (`0x4f8cd3`), bit 0 with it: it lands on the lifts in a building
    /// (`0x7e35f6`) and on faces that point down.
    #[test]
    fn the_reticle_lands_on_lifts() {
        let frame = reticle_frame(Vec3::ZERO, 2.0);
        assert!(frame.lifts);
        assert!(frame.down_faces);
    }

    /// The reference's second guard, the wants-location test. The ground is a real trimesh, so a
    /// DEST word draws and "nothing drawn" is a verdict, not an empty scene.
    #[test]
    fn only_a_location_word_draws_a_decal() {
        let drawn_for = |word: u32| drawn(word, true);
        // Blizzard's bare DEST word.
        assert!(drawn_for(0x0040), "a DEST word draws its reticle");
        // SOURCE|DEST is still `& 0x60`.
        assert!(drawn_for(0x0060), "a SOURCE|DEST word draws its reticle");
        // Lock, Opening (lock and GameObject), item and GameObject words.
        for word in [0x4000, 0x4800, 0x0010, 0x0800] {
            assert!(
                !drawn_for(word),
                "word {word:#06x} wants no location — no decal"
            );
        }
    }

    /// The layer update stores 3 every pass (`0x4fa266`) and a frame holding the mouse focus never
    /// reaches the terrain track that lowers it (`0x4fa094` -> `0x4fa147`), so the draw is skipped
    /// (`0x4f9122`): a location cast shows no reticle with the focus off the world frame, and
    /// shows it again the pass the world frame holds it.
    #[test]
    fn a_location_cast_draws_no_reticle_with_the_focus_off_the_world_frame() {
        assert!(drawn(0x0040, true), "on the world the DEST word draws");
        assert!(!drawn(0x0040, false), "over a frame nothing is drawn");
        // One reticle across the crossing: shown, hidden over the frame, shown again.
        let mut world = scene(0x0040);
        assert_eq!(
            [true, false, true].map(|on_world| pass(&mut world, on_world)),
            [true, false, true]
        );
    }

    /// A made placement preview takes the in-range decal's place and leaves the out-of-range one
    /// (`0x4f8a72`-`0x4f8a82`).
    #[test]
    fn a_placement_preview_replaces_the_in_range_decal_alone() {
        let state = ReticleState {
            verts: vec![EffectVertex {
                pos: [0.0; 3],
                uv: [0.0; 2],
                color: [1.0; 4],
            }],
            shown: true,
            ..Default::default()
        };
        assert!(super::drawn(&state, ReticleCell::InRange, false));
        assert!(!super::drawn(&state, ReticleCell::InRange, true));
        assert!(super::drawn(&state, ReticleCell::OutOfRange, true));
    }

    /// The terrain track leaves the placement preview its point and range answer (`0x4f66c0`), and
    /// a pass that runs no track leaves none.
    #[test]
    fn the_terrain_track_publishes_its_point_and_verdict() {
        let mut world = scene(0x0040);
        world.init_resource::<crate::spell::GroundTrack>();
        let track = |world: &World| world.resource::<crate::spell::GroundTrack>().0;
        pass(&mut world, true);
        assert_eq!(track(&world), Some((Vec3::ZERO, true)));
        pass(&mut world, false);
        assert_eq!(track(&world), None, "the focus off the world frame");
    }

    /// The cell's three states at the draw (`0x4f9122`): 0 the acceptable decal (`0x4f67e7`), 1
    /// the unacceptable one (`0x4f67c9`), 3 nothing, which is the far answer's store (`0x4f67bd`).
    #[test]
    fn the_cell_picks_the_decal_and_a_far_point_draws_none() {
        let with = |cell: ReticleCell| {
            let mut world = scene(0x0040);
            *world.resource_mut::<ReticleCell>() = cell;
            world.run_system_once(update_reticle).unwrap();
            (
                drawn_in(&world),
                world.resource::<ReticleState>().acceptable,
            )
        };
        assert_eq!(with(ReticleCell::InRange), (true, true));
        assert_eq!(with(ReticleCell::OutOfRange), (true, false));
        assert!(!with(ReticleCell::NotDrawn).0, "far: no decal");
    }

    /// The reticle's texture lies mirrored from above: its `u` grows to the west and its `v` to the
    /// south (`0x7e2eb0`), with no turn of the caller's (`0x4f8cda`), in range and out of it.
    #[test]
    fn the_reticles_texture_lies_mirrored_from_above() {
        let mut world = scene(0x0040);
        for cell in [ReticleCell::InRange, ReticleCell::OutOfRange] {
            *world.resource_mut::<ReticleCell>() = cell;
            world.run_system_once(update_reticle).unwrap();
            let verts = &world.resource::<ReticleState>().verts;
            let r = RETICLE_DEFAULT_RADIUS;
            // North is -z and west is -x.
            for (x, z, want, corner) in [
                (-r, -r, [1.0, 0.0], "north-west"),
                (r, -r, [0.0, 0.0], "north-east"),
                (-r, r, [1.0, 1.0], "south-west"),
                (r, r, [0.0, 1.0], "south-east"),
            ] {
                let at = |v: &&EffectVertex| (v.pos[0] - x).hypot(v.pos[2] - z) < 1e-3;
                let uv = verts.iter().find(at).expect(corner).uv;
                assert_eq!(uv.map(f32::round), want, "{corner}, {cell:?}");
            }
        }
    }

    /// The world frame's exit stores 3 behind the pass that lowered the cell (`0x4f5c67`), and the
    /// draw that follows reads it (`0x4f9122`): nothing is drawn that frame.
    #[test]
    fn a_store_behind_the_pass_draws_nothing_that_frame() {
        let mut world = scene(0x0040);
        assert!(pass(&mut world, true), "the pass drew it");
        store_cell(&mut world, ReticleCell::NotDrawn);
        assert!(!drawn_in(&world));
    }

    /// The pass's store at its real site (`0x4fa266`): with a unit under the pointer the dispatch
    /// on the hit's kind (`0x4fa276`) takes the object track (`0x4fa293` -> `0x4f8190`), which
    /// never writes the cell, so only the store clears the last pass's 0. A word wanting a unit
    /// and a location draws no decal behind the unit (`0x4f9122`), and draws it again on the ground.
    #[test]
    fn a_unit_under_a_unit_and_location_word_draws_no_decal() {
        let mut world = scene(0x0042);
        world.init_resource::<crate::target::WorldFrameFocus>();
        world.init_resource::<crate::target::FocusFrameUnit>();
        let unit = world.spawn_empty().id();
        // The layer update as scheduled: its first step, the cursor drive, the reticle.
        let layer_update = |world: &mut World, hovered: Option<Entity>| {
            world.resource_mut::<crate::target::Hovered>().target = hovered;
            crate::target::hover::pick_focus_frame_unit(world);
            world
                .run_system_once(crate::spell::targeting::drive_targeting_cursor)
                .unwrap();
            world.run_system_once(update_reticle).unwrap();
            (*world.resource::<ReticleCell>(), drawn_in(world))
        };
        assert_eq!(
            layer_update(&mut world, None),
            (ReticleCell::InRange, true),
            "on the ground the terrain track lowers the cell"
        );
        assert_eq!(
            layer_update(&mut world, Some(unit)),
            (ReticleCell::NotDrawn, false),
            "on the unit the cell keeps the pass's 3"
        );
        assert_eq!(layer_update(&mut world, None), (ReticleCell::InRange, true));
    }

    /// A hit on a GameObject's world model goes to the terrain track (`0x4fa29d` -> `0x4fa27d`),
    /// under a location word whatever the object (`0x4fa2d2`), and the decal lands on that model
    /// (`0x7a6997`). It follows a deck that passes under a resting pointer, and a unit word, which
    /// traces no ground (`0x4f76ef`), draws none there.
    #[test]
    fn a_gameobjects_world_model_takes_the_reticle() {
        let mut world = scene(0x0040);
        // The deck, 40 square and 10 above the terrain; the pointer on it, 5 from its edge.
        let q = 20.0;
        let at = Vec3::new(15.0, 10.0, 0.0);
        let deck = world
            .spawn((
                PosedDecalSurface(Collider::trimesh(
                    vec![
                        Vec3::new(-q, 0.0, -q),
                        Vec3::new(q, 0.0, -q),
                        Vec3::new(q, 0.0, q),
                        Vec3::new(-q, 0.0, q),
                    ],
                    vec![[0, 2, 1], [0, 3, 2]],
                )),
                Transform::from_xyz(0.0, 10.0, 0.0),
            ))
            .id();
        world.resource_mut::<PickOcclusion>().object_ground = Some(crate::target::ObjectGround {
            point: at,
            deck: None,
        });
        let reticle = world.register_system(update_reticle);
        let layer_update = |world: &mut World| {
            store_cell(world, ReticleCell::NotDrawn);
            world
                .run_system_once(crate::spell::targeting::drive_targeting_cursor)
                .unwrap();
            world.run_system(reticle).unwrap();
            let verts = &world.resource::<ReticleState>().verts;
            assert!(verts.iter().all(|v| (v.pos[1] - 10.0).abs() < 1e-3));
            let right = verts.iter().map(|v| v.pos[0]).fold(f32::MIN, f32::max);
            let state = (*world.resource::<ReticleCell>(), drawn_in(world));
            (state, right)
        };
        let (state, right) = layer_update(&mut world);
        assert_eq!(state, (ReticleCell::InRange, true));
        assert!((right - (at.x + RETICLE_DEFAULT_RADIUS)).abs() < 1e-3);
        // Its edge now runs under the pointer.
        world.get_mut::<Transform>(deck).unwrap().translation.x = -5.0;
        let (state, right) = layer_update(&mut world);
        assert_eq!(state, (ReticleCell::InRange, true));
        assert!((right - at.x).abs() < 1e-3, "{right}");
        // A pose written again with the same value draws the same reticle, once.
        let verts = world.resource::<ReticleState>().verts.len();
        world.get_mut::<Transform>(deck).unwrap().set_changed();
        assert_eq!(layer_update(&mut world), (state, right));
        assert_eq!(world.resource::<ReticleState>().verts.len(), verts);
        // A ship that sails elsewhere leaves the projection as it is: a mark in the cached
        // triangles stays until a new one takes it away.
        let ship = PosedDecalSurface(world.get::<PosedDecalSurface>(deck).unwrap().0.clone());
        let ship = world
            .spawn((ship, Transform::from_xyz(300.0, 0.0, 0.0)))
            .id();
        world.resource_mut::<ReticleState>().verts[0].uv = [9.0; 2];
        let marked = |world: &mut World| {
            layer_update(world);
            world.resource::<ReticleState>().verts[0].uv == [9.0; 2]
        };
        for x in [280.0, 100.0] {
            world.get_mut::<Transform>(ship).unwrap().translation.x = x;
            assert!(marked(&mut world), "a ship {x} yards off");
        }
        *world.get_mut::<Transform>(ship).unwrap() = Transform::from_xyz(0.0, 10.0, 0.0);
        assert!(!marked(&mut world), "the ship under the pointer");
        world.despawn(ship);
        // The deck gone from under the pointer, then back, then hidden, shown and despawned.
        world.get_mut::<Transform>(deck).unwrap().translation.x = 200.0;
        assert!(!layer_update(&mut world).0 .1);
        world.get_mut::<Transform>(deck).unwrap().translation.x = 0.0;
        assert!(layer_update(&mut world).0 .1);
        world.entity_mut(deck).insert(Visibility::Hidden);
        assert!(!layer_update(&mut world).0 .1);
        world.entity_mut(deck).insert(Visibility::Inherited);
        assert!(layer_update(&mut world).0 .1);
        world.despawn(deck);
        assert!(!layer_update(&mut world).0 .1);

        world
            .resource_mut::<SpellTargeting>()
            .enter(2120, CastCommit::Spell, 0x0080);
        let (state, _) = layer_update(&mut world);
        assert_eq!(state, (ReticleCell::NotDrawn, false));
    }

    /// The reticle keeps the faces that point down (mode 5 at `0x4f8cd3`, bit `0x4` tested at
    /// `0x7e3388`): a ceiling within its two yards takes it beside the ground.
    #[test]
    fn the_reticle_lands_on_a_face_that_points_down() {
        let mut world = scene(0x0040);
        world.spawn((
            GroundDecalSurface,
            Collider::trimesh(
                vec![
                    Vec3::new(-9.0, 1.0, -9.0),
                    Vec3::new(9.0, 1.0, -9.0),
                    Vec3::new(0.0, 1.0, 9.0),
                ],
                vec![[0, 1, 2]],
            ),
        ));
        assert!(pass(&mut world, true));
        let verts = &world.resource::<ReticleState>().verts;
        for height in [0.0, 1.0] {
            let on = |v: &EffectVertex| (v.pos[1] - height).abs() < 1e-3;
            assert!(verts.iter().any(on), "at {height}");
        }
    }

    /// Whether one pass draws the reticle for the targeting `word`, the world frame holding the
    /// mouse focus or not.
    fn drawn(word: u32, on_world: bool) -> bool {
        pass(&mut scene(word), on_world)
    }

    /// One layer update's reticle steps: the pass's store (`0x4fa266`), the targeting cursor's
    /// terrain leg, the reticle; then the draw's test.
    fn pass(world: &mut World, on_world: bool) -> bool {
        world.insert_resource(crate::target::WorldFrameFocus(on_world));
        store_cell(world, ReticleCell::NotDrawn);
        world
            .run_system_once(crate::spell::targeting::drive_targeting_cursor)
            .unwrap();
        world.run_system_once(update_reticle).unwrap();
        drawn_in(world)
    }

    /// A world with a ground hit under the pointer and the targeting `word` armed.
    fn scene(word: u32) -> World {
        let mut world = World::new();
        world.init_resource::<ReticleState>();
        world.init_resource::<ReticleCell>();
        world.init_resource::<crate::target::WorldCursor>();
        world.init_resource::<SpellTargeting>();
        world.init_resource::<crate::spell::SpellModifiers>();
        world.init_resource::<crate::target::Hovered>();
        world.init_resource::<crate::target::HoveredObject>();
        world.init_resource::<crate::go_templates::GameObjectTemplates>();
        world.init_resource::<crate::items::Items>();
        world.init_resource::<crate::net::GuidIndex>();
        world.insert_resource(crate::net::Reputations(Vec::new(), Vec::new()));
        world.spawn((SelfPlayer, Transform::default()));
        world.insert_resource(PickOcclusion {
            distance: 10.0,
            point: Some(Vec3::ZERO),
            ..Default::default()
        });
        world
            .resource_mut::<SpellTargeting>()
            .enter(2120, CastCommit::Spell, word);
        // A flat 100×100 yd quad at y = 0 in world space (the marked colliders' identity-pose
        // contract), inside the ±2.0 slab and wider than any radius.
        let q = 50.0;
        world.spawn((
            GroundDecalSurface,
            Collider::trimesh(
                vec![
                    Vec3::new(-q, 0.0, -q),
                    Vec3::new(q, 0.0, -q),
                    Vec3::new(q, 0.0, q),
                    Vec3::new(-q, 0.0, q),
                ],
                vec![[0, 2, 1], [0, 3, 2]],
            ),
        ));
        world
    }
}
