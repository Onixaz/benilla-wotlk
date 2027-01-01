//! The object a ground-targeted spell would place, drawn at the cursor. The arm scans the spell's
//! effects and asks for the GameObject's template (`0x80d840`-`0x80d8db`); the template's display
//! model is a map entity linked at the list's head, into every room its box reaches
//! (`0x7fe9e0`, create flags `0xa` at `0x7fea14`). Each terrain track places it on the ground point
//! and hides it where the point is out of range (`0x4f66c0`, `0x4f693a`); a pass with no track
//! leaves it where it stood.

use bevy::prelude::*;

use benilla_world::rig_anim::{AnimPlayer, SceneMover};
use benilla_world::scene_list::ModelReach;
use benilla_world::world_unit::ObjectHidden;

use super::spell_fx::{attach_effect_visuals, release_root, update_clock, EffectHost, FxMaterials};
use super::{GameObjects, MapLinks};
use crate::game_world::go_templates::GameObjectTemplates;
use crate::player::Player;
use crate::spell::{GroundTrack, SpellTargeting};
use benilla_session::net::{GuidIndex, NetCommands};

/// The effects whose misc value is the GameObject to place (`0x80d847`-`0x80d868`).
const PLACING_EFFECTS: [u32; 7] = [0x32, 0x4c, 0x51, 0x68, 0x69, 0x6a, 0x6b];
/// The one effect whose object the player turns by hand, not by the caster's facing (`0x80d874`,
/// `0x7fff60`). The turn itself (`0x7fd800`) is not built: no spell a player has uses it.
const HAND_TURNED_EFFECT: u32 = 0x51;
/// The high word of the guid the reference asks under, the spell id below it (`0x80d88e`).
const ASK_GUID_HIGH: u64 = 0x1FE0_0000 << 32;

/// The preview of the standing location cast.
#[derive(Resource, Default)]
pub(crate) struct PlacementPreview(Option<Standing>);

impl PlacementPreview {
    /// Whether the preview's model is made (`0x7fd790`), which the reticle's draw asks.
    pub(crate) fn made(&self) -> bool {
        self.0.as_ref().is_some_and(|s| s.model.is_some())
    }
}

struct Standing {
    /// The targeting arm it belongs to: a late answer finds no other.
    arm: u32,
    /// The GameObject still to be asked about, until its model is made.
    ask: Option<Ask>,
    model: Option<Entity>,
}

#[derive(Clone, Copy)]
struct Ask {
    entry: u32,
    spell_id: u32,
}

/// The preview's model root.
#[derive(Component)]
pub(super) struct PreviewModel {
    display_id: u32,
    size: f32,
    /// It turns with this caster; `None` for the hand-turned effect.
    faces: bool,
    spawned: bool,
    looping: bool,
}

/// Drops the preview and its model with the world (`0x8074ef`-`0x80751c`).
pub(crate) fn leave_world(world: &mut World) {
    if world.contains_resource::<PlacementPreview>() {
        crate::ui_host::script_calls::step_ran(world.run_system_cached(clear_placement_preview));
    }
}

fn clear_placement_preview(
    mut commands: Commands,
    mut preview: ResMut<PlacementPreview>,
    mut emitters: Query<&mut benilla_world::particles::ParticleEmitter>,
) {
    if let Some(model) = preview.0.take().and_then(|s| s.model) {
        release_root(&mut commands, &mut emitters, model);
    }
}

/// Arms and ends the preview with the location cast, makes its model once the template answers and
/// places it off the pass's terrain track.
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
pub(super) fn drive_placement_preview(
    mut commands: Commands,
    targeting: Option<Res<SpellTargeting>>,
    spells: Option<Res<crate::windows::action::Spells>>,
    templates: Option<Res<GameObjectTemplates>>,
    net: Option<Res<NetCommands>>,
    gameobjects: Option<ResMut<GameObjects>>,
    track: Option<Res<GroundTrack>>,
    player: Option<Res<Player>>,
    index: Option<Res<GuidIndex>>,
    poses: Query<&GlobalTransform>,
    mut links: ResMut<MapLinks>,
    mut preview: ResMut<PlacementPreview>,
    mut models: Query<(&mut Transform, &PreviewModel, Has<ObjectHidden>)>,
    mut emitters: Query<&mut benilla_world::particles::ParticleEmitter>,
) {
    let want = targeting.as_deref().and_then(SpellTargeting::location_arm);
    // The cast sent, cancelled or replaced: the model goes (`0x80acbc`, `0x7fcc30`).
    if preview.0.as_ref().map(|s| s.arm) != want.map(|w| w.0) {
        if let Some(model) = preview.0.take().and_then(|s| s.model) {
            release_root(&mut commands, &mut emitters, model);
        }
    }
    let Some((arm, spell_id, pet)) = want else {
        return;
    };
    let def = spells.as_deref().and_then(|s| s.catalog.get(spell_id));
    // The first matching effect wins.
    let effect = def.and_then(|d| {
        let i = d.effects.iter().position(|e| PLACING_EFFECTS.contains(e))?;
        Some((d.effects[i], d.effect_misc_value[i] as u32))
    });
    let standing = preview.0.get_or_insert_with(|| Standing {
        arm,
        ask: effect.map(|(_, entry)| Ask { entry, spell_id }),
        model: None,
    });
    let faces = effect.is_some_and(|(e, _)| e != HAND_TURNED_EFFECT);
    // The caster's facing, the pet's for a pet's cast (`0x7fff69`-`0x7fff95`).
    let facing = || match pet {
        Some(guid) => index
            .as_deref()
            .and_then(|i| i.0.get(&guid))
            .and_then(|&e| poses.get(e).ok())
            .map_or(0.0, |p| p.rotation().to_euler(EulerRot::YXZ).0),
        None => player.as_deref().map_or(0.0, Player::facing),
    };
    let track = track.and_then(|t| t.0);
    let place = |at: Vec3, size: f32, faces: bool| {
        Transform::from_translation(at)
            .with_rotation(Quat::from_rotation_y(if faces { facing() } else { 0.0 }))
            .with_scale(Vec3::splat(size))
    };

    let Some(mut gameobjects) = gameobjects else {
        return;
    };
    if let (Some(ask), Some(templates), Some(net)) = (standing.ask, templates, net) {
        let guid = ASK_GUID_HIGH | u64::from(ask.spell_id);
        if let Some(t) = templates.by_entry(ask.entry, guid, &net) {
            standing.ask = None;
            // No display row, or a WMO, which the model loader does not take: no model.
            let m2 = gameobjects
                .model_path(t.display_id)
                .is_some_and(|p| !p.to_ascii_lowercase().ends_with(".wmo"));
            if m2 {
                gameobjects.wanted = Some(t.display_id);
                let at = track.map(|(point, _)| place(point, t.size, faces));
                let hidden = !track.is_some_and(|(_, in_range)| in_range);
                let at = at.unwrap_or_else(|| Transform::from_scale(Vec3::splat(t.size)));
                let mut model = commands.spawn((
                    PreviewModel {
                        display_id: t.display_id,
                        size: t.size,
                        faces,
                        spawned: false,
                        looping: false,
                    },
                    at,
                    GlobalTransform::from(at),
                    Visibility::default(),
                    SceneMover,
                    links.head(),
                ));
                if hidden {
                    model.insert((Visibility::Hidden, ObjectHidden));
                }
                standing.model = Some(model.id());
            }
        }
        return;
    }
    let (Some(model), Some((point, in_range))) = (standing.model, track) else {
        return;
    };
    let Ok((mut transform, made, hidden)) = models.get_mut(model) else {
        return;
    };
    transform.set_if_neq(place(point, made.size, made.faces));
    if in_range && hidden {
        commands
            .entity(model)
            .insert(Visibility::Inherited)
            .remove::<ObjectHidden>();
    } else if !in_range && !hidden {
        commands
            .entity(model)
            .insert((Visibility::Hidden, ObjectHidden));
    }
}

/// Attaches the preview's model once its display builds, playing its `Stand` over.
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
pub(super) fn attach_placement_preview(
    mut commands: Commands,
    mut roots: Query<(Entity, &mut PreviewModel, Option<&mut AnimPlayer>)>,
    gameobjects: Option<Res<GameObjects>>,
    time: Res<Time>,
    mut wow_materials: ResMut<Assets<benilla_assets::materials::WowModelMaterial>>,
    mut tint_reg: ResMut<super::spell_fx::FxTintAnims>,
    mut uv_reg: ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
    mut anim_table: ResMut<benilla_world::mat_anim_table::MatAnimTable>,
    ibps: Res<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>,
) {
    for (entity, mut model, mut player) in &mut roots {
        if model.spawned {
            if !model.looping {
                if let Some(state) = player.as_deref_mut().and_then(|p| p.bone_mut(0)) {
                    state.current.looping = true;
                    model.looping = true;
                }
            }
            continue;
        }
        let Some(dm) = gameobjects
            .as_deref()
            .and_then(|g| g.models.get(&model.display_id))
        else {
            continue;
        };
        if !attach_effect_visuals(
            &mut commands,
            entity,
            dm,
            time.elapsed_secs(),
            false,
            EffectHost {
                room_lit: true,
                arm_clock: Some(update_clock(&time, None)),
                ..default()
            },
            None,
            &mut FxMaterials {
                store: &mut wow_materials,
                tint: &mut tint_reg,
                uv: &mut uv_reg,
                table: &mut anim_table,
            },
            &ibps,
            &mut palettes,
            None,
        ) {
            continue; // the display is still building
        }
        model.spawned = true;
        commands.entity(entity).insert((
            super::map_model(dm, ModelReach::Near, dm.link_center_local, true),
            // Its light node, attached by containment as any GameObject's.
            benilla_world::entity_shade::GroundShade::default(),
            benilla_world::interior::BodyBakeCenter(dm.bake_center_local),
            benilla_world::interior::ContainmentAttach,
        ));
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;
    use crate::spell::CastCommit;
    use benilla_session::net::ClientCommand;
    use benilla_world::scene_list::MapLinkOrder;

    /// Toy Train Set (spell 61031, effect `0x32`), its GameObject and that one's display.
    const SPELL: u32 = 61031;
    const ENTRY: u32 = 193_963;
    const DISPLAY: u32 = 8529;
    const DEST: u32 = 0x0040;

    struct Rig {
        world: World,
        asks: crossbeam_channel::Receiver<ClientCommand>,
    }

    impl Rig {
        fn new() -> Self {
            let mut world = World::new();
            let (tx, asks) = crossbeam_channel::unbounded();
            let mut spells = crate::windows::action::Spells::empty_for_tests();
            let def = benilla_formats::SpellDisplay {
                effects: [0x32, 0, 0],
                effect_misc_value: [ENTRY as i32, 0, 0],
                ..Default::default()
            };
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [(SPELL, def), (10, Default::default())].into(),
            );
            world.insert_resource(spells);
            world.insert_resource(NetCommands(tx));
            world.insert_resource(GameObjects::of(
                benilla_formats::GameObjectCatalog::from_models(
                    [(DISPLAY, "World\\train.m2".to_string())].into(),
                ),
            ));
            world.init_resource::<GameObjectTemplates>();
            world.init_resource::<SpellTargeting>();
            world.init_resource::<GroundTrack>();
            world.init_resource::<MapLinks>();
            world.init_resource::<PlacementPreview>();
            Self { world, asks }
        }

        fn arm(&mut self, spell: u32) {
            self.world
                .resource_mut::<SpellTargeting>()
                .enter(spell, CastCommit::Spell, DEST);
        }

        fn answer(&mut self) {
            self.world.resource_mut::<GameObjectTemplates>().insert(
                ENTRY,
                6,
                DISPLAY,
                "Toy Train Set".into(),
                &[0; 24],
            );
        }

        fn track(&mut self, track: Option<(Vec3, bool)>) {
            self.world.resource_mut::<GroundTrack>().0 = track;
        }

        fn step(&mut self) {
            self.world.run_system_once(drive_placement_preview).unwrap();
        }

        fn models(&mut self) -> Vec<(Transform, bool, MapLinkOrder)> {
            self.world
                .query_filtered::<(&Transform, Has<ObjectHidden>, &MapLinkOrder), With<PreviewModel>>()
                .iter(&self.world)
                .map(|(t, h, l)| (*t, h, *l))
                .collect()
        }
    }

    /// A cached template makes the model on the arm, placed off the track, asking nothing.
    #[test]
    fn a_cached_template_makes_the_model_at_the_cursor() {
        let mut rig = Rig::new();
        rig.answer();
        rig.arm(SPELL);
        rig.track(Some((Vec3::new(1.0, 2.0, 3.0), true)));
        rig.step();
        let [(at, hidden, _)] = rig.models()[..] else {
            panic!("one model: {:?}", rig.models());
        };
        assert_eq!(at.translation, Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(at.scale, Vec3::ONE);
        assert!(!hidden);
        assert!(rig.asks.try_recv().is_err());
        assert!(rig.world.resource::<PlacementPreview>().made());
    }

    /// Out of range hides it (`0x4f693a`), a pass with no track leaves it where it stood.
    #[test]
    fn out_of_range_hides_it_and_no_track_leaves_it() {
        let mut rig = Rig::new();
        rig.answer();
        rig.arm(SPELL);
        rig.step();
        assert!(rig.models()[0].1, "no ground yet");
        let there = Vec3::new(4.0, 0.0, 0.0);
        rig.track(Some((there, true)));
        rig.step();
        assert!(!rig.models()[0].1);
        rig.track(None);
        rig.step();
        assert_eq!(
            (rig.models()[0].0.translation, rig.models()[0].1),
            (there, false)
        );
        rig.track(Some((Vec3::new(90.0, 0.0, 0.0), false)));
        rig.step();
        assert!(rig.models()[0].1, "out of range");
    }

    /// The query goes out once under the spell's guid (`0x80d88e`), and its answer makes the model
    /// (`0x7ffe90`), linked at the map entity list's head.
    #[test]
    fn a_late_answer_makes_the_model_at_the_lists_head() {
        let mut rig = Rig::new();
        let before = rig.world.resource_mut::<MapLinks>().head();
        rig.arm(SPELL);
        rig.step();
        rig.step();
        assert!(matches!(
            rig.asks.try_recv(),
            Ok(ClientCommand::GameObjectQuery { entry: ENTRY, guid })
                if guid == 0x1FE0_0000_0000_0000 | u64::from(SPELL)
        ));
        assert!(rig.asks.try_recv().is_err(), "asked once");
        assert!(rig.models().is_empty());
        assert!(!rig.world.resource::<PlacementPreview>().made());
        rig.answer();
        rig.step();
        let [(_, _, link)] = rig.models()[..] else {
            panic!("one model");
        };
        assert!(link < before, "{link:?} heads {before:?}");
    }

    #[test]
    fn a_late_answer_after_the_targeting_ended_makes_nothing() {
        for replaced in [false, true] {
            let mut rig = Rig::new();
            rig.arm(SPELL);
            rig.step();
            rig.world.resource_mut::<SpellTargeting>().clear();
            if replaced {
                rig.arm(10);
            }
            rig.step();
            rig.answer();
            rig.step();
            assert!(rig.models().is_empty(), "replaced: {replaced}");
            // The answer did land: the next arm of the spell finds it.
            rig.arm(SPELL);
            rig.step();
            assert_eq!(rig.models().len(), 1, "replaced: {replaced}");
        }
    }

    /// The commit's clear, the targeting stop, another spell's arm and the world's end.
    #[test]
    fn every_end_of_the_targeting_removes_the_model() {
        type End = fn(&mut Rig);
        let ends: [(&str, End); 4] = [
            ("cast sent", |r| {
                r.world.resource_mut::<SpellTargeting>().clear();
                r.step();
            }),
            ("cancel", |r| {
                r.world.resource_mut::<SpellTargeting>().stop();
                r.step();
            }),
            ("spell change", |r| {
                r.arm(10);
                r.step();
            }),
            ("world leave", |r| {
                leave_world(&mut r.world);
            }),
        ];
        for (name, end) in ends {
            let mut rig = Rig::new();
            rig.answer();
            rig.arm(SPELL);
            rig.step();
            assert_eq!(rig.models().len(), 1, "{name}");
            end(&mut rig);
            assert!(rig.models().is_empty(), "{name}");
            assert!(!rig.world.resource::<PlacementPreview>().made(), "{name}");
        }
    }
}
