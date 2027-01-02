//! The death thud: the body-fall sound as a corpse lands, on the `$DTH` event; its camera shake is
//! [`crate::player::camera_shake`]'s. Every model that keys `$DTH` thuds, players included
//! (`[unit+0xb34]` holds a player's display too); only the sample scales with the body.
//!
//! ```text
//! $DTH → sizeClass = CreatureDisplayInfo.SizeClass ?? CreatureModelData.SizeClass
//!        terrain   = the surface under the unit → TerrainType → TerrainType.SoundID
//!        DeathThudLookups[sizeClass][terrainSound] → SoundEntries (land | water)
//! ```
//!
//! The terrain is the footstep's ([`super::footsteps`]): one terrain dword per unit
//! (unit `+0xa40`), read by `$DTH` (`0x74666f`) and by `$FSD`. `None` (the reference's -1) is silence.
//!
//! A WMO material with no terrain of its own names `TerrainType 10 "None"` (91.4 % of shipped WMO
//! materials), `SoundID` 0, which `DeathThudLookups` has no row for: such a floor plays the size's
//! dirt thud.
//!
//! The handler's gates, in order; there is no hover, stealth, ghost, CVar or distance gate:
//!
//! 1. In a liquid of any kind more than 2.0 yd over the feet: silent, not the land kit.
//! 2. Size class outside `0..=4` (unsigned, so a -1 lands here): silent.
//! 3. No terrain, a terrain without a `TerrainType` row or a `SoundID` past the table: silent.
//!
//! Past the gates, a missing lookup row or a kit of 0 plays the size's dirt thud (`0x7466c3`).
//!
//! The water column is for a body in any liquid that counts for its unit (`0x7466b0`,
//! [`crate::units::unit_liquid`]), magma and slime too, with no depth of its own: in a room a pool
//! close under the floor is enough.
//!
//! The play: bus 0, uncapped, at the unit's feet with no lift, not the capped footstep bus. Its
//! `1.0` multiplies the kit's `SoundEntries.Volume`, and its `-1` is a file-variation index. Every
//! `DeathThud*` row sets flag `0x400`, the ±15 % pitch draw ([`super::math`]).

use bevy::prelude::*;

use benilla_formats::{DeathThudCatalog, FootstepCatalog};

use crate::units::creature_anim::AnimSoundEvent;
use crate::units::entities::Creatures;
use crate::units::unit_liquid::UnitLiquids;
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_session::net::NetEntity;
use benilla_world::schedule::WorldStage;
use benilla_world::world_point::{Subject, WorldPoint};

use super::footsteps::Footsteps;
use super::kit::{play_kit_ext, KitRef, PlayExtras, SoundCategory, SoundKits};
use super::{AudioListener, SoundConfig, SoundOutput};

/// The liquid depth over the feet that silences the thud, measured `surfaceZ − feetZ` as the swim
/// decision does.
const DROWNED_DEPTH: f32 = 2.0;

/// The drowned gate, the `TerrainType.SoundID` hop and the lookup; `depth` is `surfaceZ − feetZ`,
/// `None` out of liquid.
fn pick_kit(
    thuds: &DeathThudCatalog,
    steps: &FootstepCatalog,
    size_class: u32,
    terrain: u32,
    depth: Option<f32>,
) -> Option<u32> {
    if depth.is_some_and(|d| d > DROWNED_DEPTH) {
        return None; // gate 1: the body sank
    }
    let terrain_sound = steps.sound_class_of(terrain)?; // gate 3a: no TerrainType row
    thuds.kit(size_class, terrain_sound, depth.is_some()) // gate 3b: past the table
}

/// The thud's kit for a body placed by `at`: [`pick_kit`] by the surface under it. `None` is silent.
fn thud_kit(
    world: &WorldPoint,
    thuds: &DeathThudCatalog,
    steps: &FootstepCatalog,
    size_class: u32,
    who: Subject,
    at: &GlobalTransform,
    depth: Option<f32>,
) -> Option<u32> {
    // Gate 3's input; `None` is the reference's -1: silent, never the ground beneath a floor.
    let terrain = world.terrain_type(steps, who, at)?;
    let kit = pick_kit(thuds, steps, size_class, terrain, depth)?;
    debug!("death thud: terrain {terrain} size {size_class} kit {kit}");
    Some(kit)
}

/// `DeathThudLookups.dbc` + the `TerrainTypeSounds.dbc` domain, loaded once (`0x747760`).
#[derive(Resource)]
pub(crate) struct DeathThuds(pub(crate) DeathThudCatalog);

fn load_death_thuds(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_death_thud_catalog(&mut chain)
    };
    match loaded {
        Ok(cat) => {
            info!("sound: {} death-thud lookup rows", cat.len());
            commands.insert_resource(DeathThuds(cat));
        }
        Err(e) => warn!("sound: death thud catalog failed to load: {e:#}"),
    }
}

fn death_thud_sounds(
    mut events: MessageReader<AnimSoundEvent>,
    // GlobalTransform: the tag can arrive on a parented child.
    units: Query<(&NetEntity, &GlobalTransform)>,
    thuds: Option<Res<DeathThuds>>,
    // The terrain catalog; `sound_class_of` is the `TerrainType.SoundID` step.
    footsteps: Option<Res<Footsteps>>,
    creatures: Option<Res<Creatures>>,
    liquids: UnitLiquids,
    world: WorldPoint,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    if events.is_empty() {
        return;
    }
    let (Some(thuds), Some(footsteps), Some(creatures), Some(mut kits), Some(assets)) =
        (thuds, footsteps, creatures, kits, assets)
    else {
        return;
    };
    let listener = listener.pos;
    for ev in events.read() {
        if &ev.ident != b"$DTH" {
            continue;
        }
        let Ok((net, transform)) = units.get(ev.entity) else {
            continue;
        };
        // Gate 2: the display's size class overrides the model's; -1 in both, or past Colossal,
        // is silent.
        let Some(size_class) = net.display_id.and_then(|d| creatures.size_class(d)) else {
            continue;
        };
        // Gate 1's input, on the unit's own room claim, so a corpse on an indoor floor under an
        // ADT lake is not in water.
        let who = Subject::Unit(ev.entity);
        let depth = liquids.depth(&world, ev.entity);
        let (thuds, steps) = (&thuds.0, &footsteps.0);
        let Some(kit) = thud_kit(&world, thuds, steps, size_class, who, transform, depth) else {
            continue;
        };
        if let Err(e) = play_kit_ext(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
            KitRef::Id(kit),
            Some(transform.translation()),
            SoundCategory::Sfx,
            PlayExtras::default(), // bus 0, uncapped, volume 1.0, as in the reference
        ) {
            warn!("death thud (kit {kit}): {e:#}");
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_systems(Startup, load_death_thuds.after(AssetSet::Open))
        .add_systems(
            PostUpdate,
            death_thud_sounds
                .in_set(super::SoundPlays)
                .in_set(WorldStage::Present),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The three gates on the shipped tables (`benilla-extract thudcensus`): `TerrainType` 5 is
    /// Grass (`SoundID` 6), 4 Wood, 1 Metallic (`SoundID` 2, water column 0), 10 `"None"`
    /// (`SoundID` 0).
    #[test]
    fn the_three_gates_on_real_tables() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let thuds = benilla_formats::load_death_thud_catalog(&mut chain).expect("thud catalog");
        let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footstep catalog");
        let pick = |size, terrain, depth| pick_kit(&thuds, &steps, size, terrain, depth);

        // Dry land: a Colossal body on grass → `DeathThudColossalGrass`; a Small one → the Small
        // kit.
        assert_eq!(pick(4, 5, None), Some(928));
        assert_eq!(pick(0, 5, None), Some(907 + 1));

        // Wading, up to and including 2.0 yd over the feet, takes the water column.
        assert_eq!(pick(4, 5, Some(0.1)), Some(1269), "a splash, not a thud");
        assert_eq!(pick(4, 5, Some(-0.5)), Some(1269), "a pool under the floor");
        assert_eq!(
            pick(4, 5, Some(DROWNED_DEPTH)),
            Some(1269),
            "exactly 2.0 still sounds"
        );
        // Deeper, the body sank: silent, not the land kit.
        assert_eq!(pick(4, 5, Some(2.01)), None);
        assert_eq!(pick(4, 5, Some(20.0)), None);

        // A water column of 0 plays the dirt thud in water, never the land kit.
        assert_eq!(
            pick(0, 1, None),
            Some(910),
            "Metallic borrows the Stone kit"
        );
        assert_eq!(pick(0, 1, Some(0.5)), Some(907), "and dirt in the water");

        // `TerrainType "None"` resolves to sound class 0, which has no lookup row: dirt.
        assert_eq!(pick(4, 10, None), Some(927));
        assert_eq!(pick(4, 10, Some(0.5)), Some(927));
        assert_eq!(pick(4, 10, Some(2.01)), None);
        // A terrain id off the table entirely, and a size class past Colossal.
        assert_eq!(pick(4, 99, None), None);
        assert_eq!(pick(5, 5, None), None);
    }

    /// A body on a ship's deck thuds on the deck, and on a hidden ship's not at all.
    #[test]
    fn a_body_on_a_deck_thuds_on_the_deck() {
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let thuds = benilla_formats::load_death_thud_catalog(&mut chain).expect("thud catalog");
        let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footstep catalog");
        let tables = std::sync::Arc::new((thuds, steps));
        // Wood under a Giant, then a floor without a material.
        for (terrain, kit) in [(4, Some(926)), (10, Some(922))] {
            let (mut world, unit, show) = super::super::footsteps::tests::on_deck(terrain, 1);
            for (shown, kit) in [(true, kit), (false, None)] {
                show(&mut world, shown);
                let tables = tables.clone();
                let thud = move |point: WorldPoint| {
                    let (thuds, steps) = &*tables;
                    let who = Subject::Unit(unit);
                    thud_kit(
                        &point,
                        thuds,
                        steps,
                        3,
                        who,
                        &GlobalTransform::default(),
                        None,
                    )
                };
                assert_eq!(
                    world.run_system_once(thud).unwrap(),
                    kit,
                    "{terrain} {shown}"
                );
            }
        }
    }

    /// A body on a destructible building thuds on the state shown.
    #[test]
    fn a_body_on_a_building_thuds_on_the_state_shown() {
        use super::super::footsteps::tests::{building_floors, on_parts};
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let thuds = benilla_formats::load_death_thud_catalog(&mut chain).expect("thud catalog");
        let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footstep catalog");
        let tables = std::sync::Arc::new((thuds, steps));
        // Wood under a floor without a material, both under a Giant.
        for (parts, answers) in building_floors(4, 10) {
            let (mut world, unit) = on_parts(&parts);
            let tables = tables.clone();
            let thud = move |point: WorldPoint| {
                let (thuds, steps) = &*tables;
                let (who, at) = (Subject::Unit(unit), GlobalTransform::default());
                thud_kit(&point, thuds, steps, 3, who, &at, None)
            };
            let kit = world.run_system_once(thud).unwrap();
            assert_eq!(kit, answers.then_some(926), "{parts:?}");
        }
    }

    /// A body's fall on wood, through the system: the water kit in every kind of liquid, the land
    /// one over it, and nothing where it sank.
    #[test]
    fn a_body_falls_with_the_sound_of_the_liquid_it_lies_in() {
        use benilla_formats::LiquidKind::*;
        use bevy::ecs::system::RunSystemOnce;
        let data = benilla_formats::wow_data_or_skip!();
        // Medium on wood: its land and water kits.
        const LAND: u32 = 916;
        const WATER: u32 = 1267;
        for kind in [Still, Slime, Magma] {
            for (surface, want) in [
                (1.0, [false, true]),
                (-1.0, [true, false]),
                (3.0, [false; 2]),
            ] {
                let mut chain = benilla_formats::open_chain(&data).expect("open chain");
                let thuds = benilla_formats::load_death_thud_catalog(&mut chain).expect("thuds");
                let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footsteps");
                let creatures =
                    benilla_formats::load_creature_catalog(&mut chain).expect("creatures");
                let (mut world, unit, _) = super::super::footsteps::tests::on_deck(4, 1);
                benilla_world::world_point::lay_liquid_for_tests(&mut world, kind, surface);
                super::super::deviceless_rig(&mut world, chain);
                world.insert_resource(DeathThuds(thuds));
                world.insert_resource(Footsteps(steps));
                world.insert_resource(Creatures::from_catalog(creatures));
                world.init_resource::<Messages<AnimSoundEvent>>();
                world.entity_mut(unit).insert(NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: Some(49),
                    scale: 1.0,
                });
                world.write_message(AnimSoundEvent {
                    entity: unit,
                    ident: *b"$DTH",
                    data: 0,
                    anim_id: 1,
                    pos: None,
                    effect: None,
                });
                world.run_system_once(death_thud_sounds).unwrap();
                let kits = world.resource::<SoundKits>();
                assert_eq!(
                    [LAND, WATER].map(|kit| kits.opened(kit)),
                    want,
                    "{kind:?} at {surface}"
                );
            }
        }
    }

    /// A floor with no material (`TerrainType 10`) takes a footstep, and every size of body the
    /// dirt thud (`0x7466c3`); a real material thuds as its own.
    #[test]
    fn an_unmaterialed_floor_thuds_as_dirt() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let thuds = benilla_formats::load_death_thud_catalog(&mut chain).expect("thud catalog");
        let steps = benilla_formats::load_footstep_catalog(&mut chain).expect("footstep catalog");

        // The unmaterialed floor takes a footstep.
        assert_eq!(
            steps.resolve_terrain(7, 10).map(|(dry, _)| dry),
            Some(560),
            r#"a character still steps on TerrainType "None""#
        );
        for (size, dirt) in (0..).zip([907, 912, 917, 922, 927]) {
            assert_eq!(
                pick_kit(&thuds, &steps, size, 10, None),
                Some(dirt),
                "{size}"
            );
        }
        // The control: a real material thuds at both ends of the size axis.
        assert_eq!(
            pick_kit(&thuds, &steps, 3, 4, None),
            Some(926),
            "Giant on wood"
        );
        assert_eq!(
            pick_kit(&thuds, &steps, 0, 2, None),
            Some(910),
            "Small on stone"
        );
    }
}
