//! Footsteps: the `$FSD` tag through the terrain chain, `surface under the unit → TerrainType ×
//! the unit's footstep class → FootstepTerrainLookup → SoundEntries`.
//!
//! The surface is [`benilla_world::surface`]'s: the floor of a building, a dock or a ship supplies
//! its material, and the ADT ground-effect layer decides only where the ground is nearer. `None` is
//! the reference's -1 and is silent.
//!
//! Only `$FSD` sounds; the per-foot side tags (`$FL`, `$FR`, `$SL`, …) go to the visual footfall
//! ([`crate::units::footprints`]) and play nothing
//! ([`crate::units::creature_anim::is_footstep_sound`]).
//!
//! `$FSD` plays an armor foley and then the terrain step. The foley is the reference's first act
//! after the state gates (`0x74729e`), ahead of the class gate, so a class-0 creature still
//! rustles; the foley is uncapped on bus 0, the step has a bus of its own ([`Bus::step`]). It is
//! the root unit's, the rider's on a mount, and its material:
//! - a unit (`0x7464d0`): `CreatureModelData.FoleyMaterialID` off its display.
//! - a player (`0x7633f0`): the visible chest item's `Material`, anyone's.
//!
//! `Sound_EnableArmorFoleySoundForSelf` gates our own, `Sound_EnableArmorFoleySoundForOthers` every
//! other unit's.
//!
//! `Material.dbc` names a kit only for chain, plate and leather: cloth is silent.
//!
//! The footstep class is `CreatureSoundData.FootstepID` through the display→sound chain with the
//! model fallback (`benilla_formats::creature_sound`). Class 0 or no row is silent: the handler
//! bails on a zero class before any lookup.
//!
//! Before the class, the reference gates on the root unit (the rider of a mount, `0x747240`): hover
//! (move flag `0x4000_0000`), stealth (`BYTES_1` byte 3 bit `0x2`), a vehicle's seat (`0x747273`)
//! and player ghost (`PLAYER_FLAGS & 0x10`).
//!
//! Wading ([`wades`]) takes the lookup's splash kit, falling back to dry when the class has none.
//! Every other step takes the dry one: in magma, on the bed of a lake over the unit's head, and for
//! a unit that swims.

use bevy::prelude::*;

use benilla_formats::FootstepCatalog;

use crate::items::Items;
use crate::net::{CreatureSwimming, RemoteMotion, Spline, UnitMoveModes};
use crate::units::creature_anim::select::unify;
use crate::units::creature_anim::{is_footstep_sound, move_flags, AnimSoundEvent, MovementState};
use crate::units::entities::Creatures;
use crate::units::unit_liquid::{UnitLiquid, UnitLiquids, SURFACE_EPS};
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_protocol::EntityKind;
use benilla_session::net::{NetCommands, NetEntity, ObjectStore, SelfPlayer};
use benilla_world::schedule::WorldStage;
use benilla_world::world_point::{Subject, WorldPoint};

use super::creature::Voices;
use super::kit::{play_kit_ext, Bus, KitRef, PlayExtras, Priority, SoundCategory, SoundKits};
use super::{AudioListener, SoundConfig, SoundOutput};

/// The terrain-chain catalog; [`crate::units::footprints`] reads its `TerrainType.Flags` gate too.
#[derive(Resource)]
pub(crate) struct Footsteps(pub(crate) FootstepCatalog);

/// The foley's height above the unit's origin (`fadd`), a fixed lift, not model-derived; WoW's Z is
/// Bevy's Y.
const FOLEY_HEIGHT: f32 = 2.0;

fn load_footsteps(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_footstep_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!("sound: {} footstep lookup rows", cat.len());
            commands.insert_resource(Footsteps(cat));
        }
        Err(e) => warn!("sound: footstep catalog failed to load: {e:#}"),
    }
}

/// Whether a step at height `foot` in `liquid` wades (`0x71a030`): the liquid splashes, its surface is
/// over the step's point and the unit does not swim, however deep it stands.
fn wades(liquid: Option<UnitLiquid>, foot: f32, swims: bool) -> bool {
    !swims && liquid.is_some_and(|l| l.splashes && l.surface + SURFACE_EPS > foot)
}

/// The step's kit for a unit of footstep class `class` placed by `at`: the surface under it, then the
/// class's splash column for one that `wades` and its dry one otherwise. `None` is silent.
fn step_kit(
    world: &WorldPoint,
    steps: &FootstepCatalog,
    class: u32,
    who: Subject,
    at: &GlobalTransform,
    wades: bool,
) -> Option<u32> {
    // `None` is the reference's -1: silent, never the ground beneath a floor.
    let terrain = world.terrain_type(steps, who, at)?;
    // No row for this class and terrain is silent (ethereal classes).
    let (dry, splash) = steps.resolve_terrain(class, terrain)?;
    let kit = if wades && splash != 0 { splash } else { dry };
    debug!("footstep: terrain {terrain} class {class} kit {kit}");
    (kit != 0).then_some(kit)
}

/// The root unit's reads: its descriptor, what [`unify`] makes its movement flags of, and whether it is
/// your own character.
type RootState = (
    (&'static NetEntity, &'static GlobalTransform),
    Option<&'static crate::units::vehicle::Passenger>,
    Option<&'static ObjectStore>,
    Option<&'static MovementState>,
    Option<&'static RemoteMotion>,
    Option<&'static Spline>,
    Has<CreatureSwimming>,
    Option<&'static UnitMoveModes>,
    Has<SelfPlayer>,
);

/// The foley's material table, creature catalog and item rows, one parameter for the system's
/// ceiling of 16.
type FoleyTables<'w> = (
    Option<Res<'w, super::Materials>>,
    Option<Res<'w, Creatures>>,
    Option<Res<'w, crate::units::entities::ItemDisplays>>,
);

fn footstep_sounds(
    mut events: MessageReader<AnimSoundEvent>,
    // GlobalTransform: a mount's steps fire on the mount child, whose local Transform is
    // seat-relative.
    units: Query<&GlobalTransform, With<NetEntity>>,
    // The state gates read the root unit: the reference's `this` is the unit the mount model's
    // events are registered against, the rider.
    parents: Query<&ChildOf>,
    root_state: Query<RootState>,
    footsteps: Option<Res<Footsteps>>,
    foley: FoleyTables,
    items: Option<Res<Items>>,
    net_commands: Res<NetCommands>,
    voices: Voices,
    // One tuple for the same ceiling.
    places: (WorldPoint, UnitLiquids),
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    if events.is_empty() {
        return;
    }
    let (materials, creatures, displays) = foley;
    let (world, liquids) = places;
    let (Some(footsteps), Some(mut kits), Some(assets)) = (footsteps, kits, assets) else {
        return;
    };
    let listener = listener.pos;
    for ev in events.read() {
        if !is_footstep_sound(&ev.ident) {
            continue;
        }
        let Ok(transform) = units.get(ev.entity) else {
            continue;
        };
        // The state gates on the root unit: hover, stealth, a vehicle's seat, player ghost.
        let mut root = ev.entity;
        while let Ok(child_of) = parents.get(root) {
            root = child_of.parent();
        }
        let Ok((body, passenger, store, movement, remote, spline, swimming, modes, own)) =
            root_state.get(root)
        else {
            continue;
        };
        if passenger.is_some_and(|p| p.state != 0) {
            continue;
        }
        if movement.is_some_and(|m| m.flags.intersects(move_flags::HOVER)) {
            continue;
        }
        if store.is_some_and(|s| s.0.unit_is_stealthed() || s.0.player_is_ghost()) {
            continue;
        }
        // The armor foley, ahead of the gates below, on the root unit: a mounted player's own chest
        // rustles, not the mount's body.
        let audible = if own {
            config.foley_self
        } else {
            config.foley_others
        };
        if let (true, Some(materials), Some(it)) = (audible, materials.as_deref(), items.as_deref())
        {
            let (body, place) = body;
            let material = match body.kind {
                EntityKind::Player => {
                    super::visible_chest_material(store, it, displays.as_deref(), &net_commands)
                }
                _ => body
                    .display_id
                    .and_then(|d| creatures.as_deref()?.foley_material(d)),
            };
            if let Some(kit) = material.and_then(|m| materials.0.foley_kit(m)) {
                // The unit's origin, raised, not the fired key's point.
                let mut at = place.translation();
                at.y += FOLEY_HEIGHT;
                if let Err(e) = play_kit_ext(
                    &mut kits,
                    &assets,
                    &mut out,
                    &config,
                    listener,
                    KitRef::Id(kit),
                    Some(at),
                    SoundCategory::Sfx,
                    PlayExtras {
                        own,
                        priority: Priority::of_own(own), // `0x4cfce1`
                        ..default()                      // bus 0, uncapped, as in the reference
                    },
                ) {
                    warn!("foley (kit {kit}): {e:#}");
                }
            }
        }
        // The unit's vocal row's class (`0x7472ab`), a mount's keys being its rider's; zero or no row is silent.
        let class = match voices.of(voices.unit(ev.entity)) {
            Some(v) if v.footstep_class != 0 => v.footstep_class,
            _ => continue,
        };
        let who = Subject::Unit(ev.entity);
        let pos = ev.pos.unwrap_or_else(|| transform.translation());
        let flags = unify(movement, remote, spline, None, swimming, modes).flags;
        let swims = flags.intersects(move_flags::SWIMMING);
        let wades = wades(liquids.of(&world, root), pos.y, swims);
        let Some(kit) = step_kit(&world, &footsteps.0, class, who, transform, wades) else {
            continue;
        };
        if let Err(e) = play_kit_ext(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
            KitRef::Id(kit),
            // The step plays at the event's point: the handler hands `pos` to the positioned kit
            // play as both the audibility reference and the play position.
            Some(pos),
            SoundCategory::Sfx,
            PlayExtras {
                bus: Bus::step(own),
                own,
                priority: if own {
                    Priority::OWN_STEP
                } else {
                    Priority::default()
                },
                ..default()
            },
        ) {
            warn!("footstep (kit {kit}): {e:#}");
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_systems(Startup, load_footsteps.after(AssetSet::Open))
        .add_systems(
            PostUpdate,
            footstep_sounds
                .in_set(super::SoundPlays)
                .in_set(WorldStage::Present),
        );
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sound::creature::CreatureVoices;
    use benilla_assets::WmoModel;
    use benilla_movement::math::{Bounds, Matrix, Vec3 as MVec3};
    use benilla_movement::{doodad, wmo};
    use benilla_world::terrain_stream::{FacetMap, FacetModels, FacetWmoObject};
    use std::sync::Arc;

    /// The ship's one model.
    pub(crate) struct Hull(WmoModel);
    impl FacetModels for Hull {
        fn m2(&self, _: &str) -> Option<Arc<doodad::Model>> {
            None
        }
        fn wmo(&self, _: &str) -> Option<&WmoModel> {
            Some(&self.0)
        }
    }

    /// A model that is one level floor at its origin, 18 yards wide, whose faces are of `terrain`
    /// type.
    pub(crate) fn hull(terrain: u32) -> Hull {
        hull_at(terrain, 0.0)
    }

    /// [`hull`] with the floor `z` up, in the same box, 9 yards high.
    pub(crate) fn hull_at(terrain: u32, z: f32) -> Hull {
        let corner = |x: f32, y: f32| MVec3::new(x, y, z);
        let bounds = Bounds::new(MVec3::new(-9.0, -9.0, 0.0), MVec3::new(9.0, 9.0, 9.0));
        let group = wmo::Group {
            vertices: vec![
                corner(-9.0, -9.0),
                corner(9.0, -9.0),
                corner(9.0, 9.0),
                corner(-9.0, 9.0),
            ],
            indices: vec![0, 1, 2, 0, 2, 3],
            face_flags: vec![0x20; 2],
            face_materials: vec![0; 2],
            nodes: vec![wmo::BspNode {
                flags: 4,
                neg: 0xffff,
                pos: 0xffff,
                count: 2,
                ..Default::default()
            }],
            refs: vec![0, 1],
            ..Default::default()
        };
        Hull(WmoModel {
            movement: Some(Arc::new(wmo::Model {
                bounds,
                group_bounds: vec![bounds],
                group_flags: vec![0x8],
                ground_types: vec![terrain],
                blended: Vec::new(),
                portals: Default::default(),
                loaded: true,
                groups: vec![Some(Arc::new(group))],
            })),
            ..Default::default()
        })
    }

    /// A world without ground, where a unit stands on the floor of a GameObject whose faces are of
    /// `terrain` type; the unit, and what hides the object or shows it. `id` is its def's: a
    /// transport's guid, or 0 for an object that stays where it is.
    pub(crate) fn on_deck(terrain: u32, id: u64) -> (World, Entity, impl Fn(&mut World, bool)) {
        let hull = hull(terrain);
        let show = move |world: &mut World, shown: bool| {
            let mut matrix = Matrix::default();
            for i in 0..4 {
                matrix.rows[i][i] = 1.0;
            }
            let object = FacetWmoObject {
                guid: 1,
                part: 0,
                model: "deck.wmo".into(),
                matrix,
                id,
                hidden: !shown,
                solid: true,
                moved: id != 0,
            };
            let mut map = world.resource_mut::<FacetMap>();
            map.set_wmo_objects(&[object], &hull);
        };
        let mut world = World::new();
        benilla_world::world_point::init_world_point_resources(&mut world);
        show(&mut world, true);
        let unit = world.spawn(GlobalTransform::default()).id();
        (world, unit, show)
    }

    /// The floors of a building's defs, by the terrain type their models are named after.
    struct Floors(std::collections::HashMap<String, Hull>);
    impl FacetModels for Floors {
        fn m2(&self, _: &str) -> Option<Arc<doodad::Model>> {
            None
        }
        fn wmo(&self, name: &str) -> Option<&WmoModel> {
            self.0.get(name)?.wmo(name)
        }
    }

    /// A part of a building: the terrain type of its floor, whether it is shown and whether solid.
    pub(crate) type Part = (u32, bool, bool);

    /// A world without ground, where a unit stands on a building of `parts` (a destructible one's
    /// state and the intact model of its rise), and the unit. Each part is a level floor a little
    /// over the one before, all under the start of the floor ray, which meets the last part first.
    pub(crate) fn on_parts(parts: &[Part]) -> (World, Entity) {
        let mut matrix = Matrix::default();
        for i in 0..4 {
            matrix.rows[i][i] = 1.0;
        }
        let mut floors = Floors(Default::default());
        let mut defs = Vec::new();
        for (part, &(terrain, shown, solid)) in (0u8..).zip(parts) {
            let model = format!("{terrain}.wmo");
            let z = f32::from(part) * 0.05;
            floors.0.insert(model.clone(), hull_at(terrain, z));
            defs.push(FacetWmoObject {
                guid: 1,
                part,
                model,
                matrix,
                id: 1,
                hidden: !shown,
                solid,
                moved: false,
            });
        }
        let mut world = World::new();
        benilla_world::world_point::init_world_point_resources(&mut world);
        world
            .resource_mut::<FacetMap>()
            .set_wmo_objects(&defs, &floors);
        let unit = world.spawn(GlobalTransform::default()).id();
        (world, unit)
    }

    /// The parts of a building a floor is asked of, for a floor of `floor`'s terrain type and
    /// another of `other`'s, and whether `floor` answers: a shown part's, solid or not, and never a
    /// hidden one's, though it is solid as the intact model of a rise is (`0x70e5af`).
    pub(crate) fn building_floors(floor: u32, other: u32) -> [(Vec<Part>, bool); 5] {
        [
            (vec![(floor, true, true)], true),
            (vec![(floor, true, false)], true),
            (vec![(floor, true, true), (other, false, true)], true),
            (vec![(floor, false, true)], false),
            (vec![(floor, false, false)], false),
        ]
    }

    /// A step on a destructible building sounds of the state shown.
    #[test]
    fn a_step_on_a_building_sounds_of_the_state_shown() {
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footstep catalog");
        let steps = Arc::new(steps);
        // Wood under snow.
        let wood = steps.resolve_terrain(7, 4).map(|(dry, _)| dry);
        assert!(wood.is_some());
        for (parts, answers) in building_floors(4, 3) {
            let (mut world, unit) = on_parts(&parts);
            let steps = steps.clone();
            let step = move |point: WorldPoint| {
                let who = Subject::Unit(unit);
                step_kit(&point, &steps, 7, who, &GlobalTransform::default(), false)
            };
            let kit = world.run_system_once(step).unwrap();
            assert_eq!(kit, wood.filter(|_| answers), "{parts:?}");
        }
    }

    /// A step wades in a liquid that splashes, at whatever depth, up to its surface; a swimmer's
    /// never does.
    #[test]
    fn a_step_wades_under_a_splashing_surface_unless_it_swims() {
        let liquid = |splashes| {
            Some(UnitLiquid {
                surface: 10.0,
                splashes,
                foams: false,
            })
        };
        assert!(wades(liquid(true), 9.5, false));
        assert!(wades(liquid(true), 10.0, false), "at the very surface");
        assert!(!wades(liquid(true), 10.1, false), "a foot over it");
        assert!(wades(liquid(true), -90.0, false), "no depth is too much");
        assert!(!wades(liquid(true), 9.5, true), "a swimmer");
        assert!(!wades(liquid(false), 9.5, false), "without the flag");
        assert!(!wades(None, 9.5, false));
    }

    /// A wading step takes its class's splash kit, and the dry one where the class has none.
    #[test]
    fn a_wading_step_takes_the_splash_kit() {
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footstep catalog");
        let (dry, splash) = steps.resolve_terrain(7, 4).expect("a character on wood");
        assert!(splash != 0 && splash != dry);
        let steps = Arc::new(steps);
        for (wades, want) in [(false, dry), (true, splash)] {
            let (mut world, unit, _) = on_deck(4, 1);
            let steps = steps.clone();
            let step = move |point: WorldPoint| {
                let who = Subject::Unit(unit);
                step_kit(&point, &steps, 7, who, &GlobalTransform::default(), wades)
            };
            assert_eq!(world.run_system_once(step).unwrap(), Some(want));
        }
    }

    /// The step of a mount on wood under water, through the system: the splash kit in water and
    /// slime, the dry one in magma, and for a rider that swims or was made without the liquid's
    /// flags.
    #[test]
    fn a_step_sounds_of_the_liquid_the_rider_stands_in() {
        use benilla_formats::LiquidKind::*;
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!();
        for (kind, swims, marked, wet) in [
            (Still, false, false, true),
            (Slime, false, false, true),
            (Magma, false, false, false),
            (Still, true, false, false),
            (Still, false, true, false),
        ] {
            let mut chain = benilla_formats::open_chain(&data).expect("open chain");
            let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footsteps");
            let voices = benilla_formats::load_creature_voice_catalog(&mut chain).expect("voices");
            let (dry, splash) = steps.resolve_terrain(7, 4).expect("a character on wood");
            let (mut world, mount, _) = on_deck(4, 1);
            benilla_world::world_point::lay_liquid_for_tests(&mut world, kind, 1.0);
            crate::sound::deviceless_rig(&mut world, chain);
            world.insert_resource(Footsteps(steps));
            world.insert_resource(CreatureVoices(voices));
            world.insert_resource(NetCommands(crossbeam_channel::unbounded().0));
            world.init_resource::<benilla_session::net::GuidIndex>();
            world.init_resource::<Messages<AnimSoundEvent>>();
            // A display whose voice has a character's footstep class.
            let net = NetEntity {
                kind: EntityKind::Unit,
                display_id: Some(49),
                scale: 1.0,
            };
            let rider = world.spawn((net, GlobalTransform::default())).id();
            world.entity_mut(mount).insert((net, ChildOf(rider)));
            if swims {
                world.entity_mut(rider).insert(CreatureSwimming);
            }
            if marked {
                world
                    .entity_mut(rider)
                    .insert(crate::units::entities::NoLiquidFlags);
            }
            world.write_message(AnimSoundEvent {
                entity: mount,
                ident: *b"$FSD",
                data: 0,
                anim_id: 4,
                pos: None,
                effect: None,
            });
            world.run_system_once(footstep_sounds).unwrap();
            let kits = world.resource::<SoundKits>();
            assert_eq!(
                (kits.opened(splash), kits.opened(dry)),
                (wet, !wet),
                "{kind:?}, swims {swims}, marked {marked}"
            );
        }
    }

    /// The deck gives the step its material's sound, and a hidden ship none.
    #[test]
    fn a_step_on_a_deck_sounds_of_the_deck() {
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footstep catalog");
        let steps = Arc::new(steps);
        let mut kits = Vec::new();
        // Wood, then snow.
        for terrain in [4, 3] {
            let (mut world, unit, show) = on_deck(terrain, 1);
            let kit = |world: &mut World| {
                let steps = steps.clone();
                let step = move |point: WorldPoint| {
                    step_kit(
                        &point,
                        &steps,
                        7,
                        Subject::Unit(unit),
                        &GlobalTransform::default(),
                        false,
                    )
                };
                world.run_system_once(step).unwrap()
            };
            let on = kit(&mut world);
            assert_eq!(on, steps.resolve_terrain(7, terrain).map(|(dry, _)| dry));
            assert!(on.is_some());
            show(&mut world, false);
            assert_eq!(kit(&mut world), None, "hidden");
            kits.push(on);
        }
        assert_ne!(kits[0], kits[1]);
    }

    /// Our character's step and its armour have no position (`0x4cf200`, `0x4cfc89`). Neither asks for
    /// the active mover, so a creature we move steps like any other.
    #[test]
    fn our_own_step_and_foley_have_no_position() {
        use bevy::ecs::system::RunSystemOnce;
        /// A display of footstep class 7.
        const GNOLL: u32 = 123;
        const CHEST: u32 = 77;
        /// `Material.dbc`'s plate.
        const PLATE: u32 = 6;
        let data = benilla_formats::wow_data_or_skip!();
        for (kind, case, ..) in super::super::OWN_CASES {
            let [you, _, at_character] = case;
            let mut chain = benilla_formats::open_chain(&data).expect("open chain");
            let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("steps");
            let voices = benilla_formats::load_creature_voice_catalog(&mut chain).expect("voices");
            let materials = benilla_formats::load_material_catalog(&mut chain).expect("materials");
            let (step, _) = steps.resolve_terrain(7, 4).expect("a step on wood");
            let foley = materials.foley_kit(PLATE).expect("plate rustles");
            let (mut world, unit, _) = on_deck(4, 0);
            super::super::deviceless_rig(&mut world, chain);
            world.insert_resource(Footsteps(steps));
            world.insert_resource(CreatureVoices(voices));
            world.insert_resource(super::super::Materials(materials));
            world.init_resource::<benilla_session::net::GuidIndex>();
            let (tx, _rx) = crossbeam_channel::unbounded();
            world.insert_resource(NetCommands(tx));
            let mut items = Items::default();
            let mut plate = crate::items::test_template("plate");
            plate.material = PLATE;
            items.insert_template(CHEST, Some(plate));
            world.insert_resource(items);
            // The chest is equipment slot 4.
            let worn = benilla_protocol::field::player_visible_item_entry_field(4);
            let store = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(worn, CHEST)]));
            let net = NetEntity {
                kind,
                display_id: Some(GNOLL),
                scale: 1.0,
            };
            world.entity_mut(unit).insert((net, store));
            super::super::stand_off(&mut world, unit, case);
            world.init_resource::<Messages<AnimSoundEvent>>();
            world.write_message(AnimSoundEvent {
                entity: unit,
                ident: *b"$FSD",
                data: 0,
                anim_id: 0,
                pos: None,
                effect: None,
            });
            world.run_system_once(footstep_sounds).unwrap();
            let kits = world.resource::<SoundKits>();
            let got = [step, foley].map(|kit| kits.opened(kit));
            assert_eq!(got, [you && at_character; 2], "{kind:?} {case:?}");
        }
    }

    /// `0x7633f0`: a player's foley is its visible chest's, ours and another's each under its own
    /// CVar (`0x763457`, `0x76347b`), from the template or before it answers from `Item.dbc`; a
    /// mounted player's is still its own; one in a vehicle's seat makes none (`0x747273`).
    #[test]
    fn every_players_visible_chest_rustles_under_its_cvar() {
        use bevy::ecs::system::RunSystemOnce;
        const CHEST: u32 = 77;
        const PLATE: u32 = 6;
        let data = benilla_formats::wow_data_or_skip!();
        // Ours, the two CVars, the template known, mounted, seated; whether it rustles.
        for (case, rustles) in [
            ((true, [true, true], true, false, false), true),
            ((true, [false, true], true, false, false), false),
            ((true, [true, false], true, false, false), true),
            ((false, [true, true], true, false, false), true),
            ((false, [false, true], false, false, false), true),
            ((false, [true, false], true, false, false), false),
            ((false, [true, true], true, true, false), true),
            ((false, [true, true], true, false, true), false),
        ] {
            let (own, [foley_self, foley_others], answered, mounted, seated) = case;
            let mut chain = benilla_formats::open_chain(&data).expect("open chain");
            let materials = benilla_formats::load_material_catalog(&mut chain).expect("materials");
            let foley = materials.foley_kit(PLATE).expect("plate rustles");
            let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("steps");
            let voices = benilla_formats::load_creature_voice_catalog(&mut chain).expect("voices");
            let (mut world, unit, _) = on_deck(4, 0);
            super::super::deviceless_rig(&mut world, chain);
            world.insert_resource(Footsteps(steps));
            world.insert_resource(CreatureVoices(voices));
            world.insert_resource(super::super::Materials(materials));
            let (tx, _rx) = crossbeam_channel::unbounded();
            world.insert_resource(NetCommands(tx));
            let mut items = Items::default();
            if answered {
                let mut plate = crate::items::test_template("plate");
                plate.material = PLATE;
                items.insert_template(CHEST, Some(plate));
            }
            world.insert_resource(items);
            let mut displays = crate::units::entities::ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(Default::default()),
            );
            let row = benilla_formats::ItemDbcRow {
                material: PLATE as u8,
                ..Default::default()
            };
            displays.item_dbc.insert(CHEST, row);
            world.insert_resource(displays);
            {
                let mut config = world.resource_mut::<SoundConfig>();
                config.foley_self = foley_self;
                config.foley_others = foley_others;
            }
            let worn = benilla_protocol::field::player_visible_item_entry_field(4);
            let net = |kind| NetEntity {
                kind,
                display_id: None,
                scale: 1.0,
            };
            world.entity_mut(unit).insert((
                net(EntityKind::Player),
                ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(worn, CHEST)])),
            ));
            if own {
                world.entity_mut(unit).insert(SelfPlayer);
            }
            if seated {
                world
                    .entity_mut(unit)
                    .insert(crate::units::vehicle::Passenger {
                        vehicle: 1,
                        seat: 0,
                        state: crate::units::vehicle::SEATED,
                    });
            }
            let steps_as = if mounted {
                let mount = (net(EntityKind::Unit), GlobalTransform::default());
                world.spawn((mount, ChildOf(unit))).id()
            } else {
                unit
            };
            world.init_resource::<Messages<AnimSoundEvent>>();
            world.write_message(AnimSoundEvent {
                entity: steps_as,
                ident: *b"$FSD",
                data: 0,
                anim_id: 0,
                pos: None,
                effect: None,
            });
            world.run_system_once(footstep_sounds).unwrap();
            let played = world.resource::<SoundKits>().opened(foley);
            assert_eq!(played, rustles, "{case:?}");
        }
    }
}
