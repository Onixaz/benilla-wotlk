//! The units of a model frame's scene. 12340 gives each model frame a scene of its own
//! (`[frame+0x29c]`, made by `0x81c080` at `0x95f650`) and builds the frame's model in it with the
//! code that builds a world model: a live unit's world model is cloned into it (`0x81f970` at
//! `0x5975b0`), a creature display is dressed by the creature-display code the world calls
//! (`0x4f20c0`). The world advances and walks its own scene (`0x81c9c0` at `0x79ac08`, `0x821a20` at
//! `0x79ac13`), a frame its own (`0x960313`, `0x95ff39`), so nothing of the world's scene touches a
//! frame's model.
//!
//! Benilla's equivalent is a [`FrameBody`] root, dressed by [`super::attach`] as a world unit is.
//! It holds what a world unit's [`NetEntity`] holds, in a component of its own, so it is no world
//! object: every system that reads `NetEntity` (the net, movement, targeting, nameplates, sound,
//! chat and the rest) cannot match it, with no filter of its own. The dressing path reads either
//! through [`Body`]. What the dressing path stamps only for the world's scene (its bounds and
//! culls, picking, ground shade, interior light, the appear ramp, collision) it leaves off a
//! frame's unit, and every entity it spawns for one takes the frame's [`RenderLayers`], so the
//! world's views never draw it.

use bevy::camera::visibility::RenderLayers;
use bevy::ecs::schedule::ScheduleConfigs;
use bevy::ecs::system::ScheduleSystem;
use bevy::prelude::*;

use benilla_world::rig_anim::{AnimClock, AnimPlayer, ArmParams};
use benilla_world::scene_list::FrameSceneMember;

use benilla_session::net::NetEntity;

/// A unit of a model frame's scene: its kind, display and scale, as a world unit's [`NetEntity`]
/// gives them, and the frame's layer. Its rig is a stage's
/// ([`crate::ui_host::portrait::StageRig`]): the world-view parker judges world rigs against the
/// world's camera alone.
#[derive(Component, Clone)]
#[require(
    crate::ui_host::portrait::StageRig = crate::ui_host::portrait::StageRig,
    FrameSceneMember
)]
pub(crate) struct FrameBody {
    pub(crate) net: NetEntity,
    /// The frame's layer, which every entity of the unit's model takes.
    pub(crate) layer: RenderLayers,
    /// The world unit this one is a copy of, whose object the build reads the look from: the copy
    /// holds its source (`[copy+0x30]`, `0x834810`) until its load takes the source's geoset
    /// show state and texture slots (`0x832ea0`: `0x833150`, `0x8331e0`-`0x83324c`) and lets it go
    /// (`0x8341a4`). `None` for a frame unit built from a display alone.
    pub(crate) source: Option<Entity>,
}

/// How a frame unit's sequence runs. The round portrait is a still: its scene is made for one
/// render, walked at zero and freed, with no clock (`0x6196bb`-`0x619d42`). A model pane's scene
/// advances on the frame's own update, by the elapsed time in milliseconds (`0x960280`: `0x81c9c0`
/// at `0x960313`).
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FrameClock {
    Still,
    Live,
}

/// How a frame unit built from a creature display alone is dressed. `PlayerModel:SetCreature`
/// (`0x597960`) builds the record's display (`0x597700`) with the creature-display code the world
/// calls (`0x4f20c0`): the model's folder and each non-empty texture variation as replaceable
/// texture 11 + i (`0x825260` at `0x4f21a5`), then the display's particle colour (`0x4ea9e0` at
/// `0x4f21c5`), and nothing else. Its `SetModel` is the base's (`0x9600e0`), which dresses
/// nothing: no `CreatureDisplayInfoExtra` row reaches the stable's pane, a `<PlayerModel>`. A
/// `DressUpModel`'s `SetModel` (`0x5989e0`) dresses a creature by its extra row too, but only when
/// the row names a baked texture (`0x598c77`-`0x598db2`): the dressing rooms and the companion
/// page's pane, a `<DressUpModel>` (`PetPaperDollFrame.xml:679`).
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CreatureDress {
    /// The display's skins and particle colour alone: `PlayerModel`'s.
    Skins,
    /// The skins, then the extra row's look, baked texture and eleven item displays when the row
    /// has a bake name: `DressUpModel`'s.
    Extra,
}

impl CreatureDress {
    /// The dress a pane of `kind` gives a creature: `0x597700` hands the model to the frame's own
    /// `SetModel` (vtable `+0xe4` at `0x597794`), `0x5989e0` in `DressUpModel` (`0xa147a4`), the
    /// base `0x9600e0` in `PlayerModel` and `TabardModel`.
    pub(crate) fn of_pane(kind: Option<benilla_ui::widget::FrameKind>) -> Self {
        match kind {
            Some(benilla_ui::widget::FrameKind::DressUpModel) => Self::Extra,
            _ => Self::Skins,
        }
    }
}

/// A frame unit built from a creature display ([`spawn_creature_unit`]).
pub(crate) struct FrameCreature {
    pub(crate) display_id: u32,
    pub(crate) layer: RenderLayers,
    pub(crate) clock: FrameClock,
    pub(crate) dress: CreatureDress,
}

/// Stands a creature display's model in a frame's scene, under `parent`, as `SetCreature` builds
/// one (`0x597700`): a fresh model of the display on every call (`0x81f8f0` at `0x597772`, no
/// reuse by display), dressed by the world's creature path ([`super::attach`]) as
/// [`CreatureDress`] says, its emitters and ribbons with it, armed by the frame
/// ([`arm_frame_units`]: `0x832ab0(-1, 0, -1, 0, 1.0, 1, 1)` at `0x5977aa`). At scale 1: the build
/// reads no scale off the display (`+0x10`). Despawn the returned root to clear it.
pub(crate) fn spawn_creature_unit(
    commands: &mut Commands,
    unit: FrameCreature,
    parent: Entity,
) -> Entity {
    commands
        .spawn((
            FrameBody {
                net: NetEntity {
                    kind: benilla_protocol::EntityKind::Unit,
                    display_id: Some(unit.display_id),
                    scale: 1.0,
                },
                layer: unit.layer,
                source: None,
            },
            unit.clock,
            unit.dress,
            Transform::IDENTITY,
            Visibility::default(),
            ChildOf(parent),
        ))
        .id()
}

/// A character look a frame unit is dressed in, given by its frame rather than copied from a
/// world unit: the dressing room's (`DressUpModel`, `0x5989e0`: its component `0x4f0980`, look
/// `0x4dfda0`/`0x4f24d0`, items through the try-on worker `0x5980d0`), whose calls are the world's
/// character calls (`0x4f0980`, `0x4f24d0`, `0x4f2830`, `0x4eacd0`). Its
/// [`super::Equipment`] and held models come from the world resolve's own per-slot fill
/// (`super::equipment::dress_frame_looks`). Replacing it re-dresses the same unit in place, as a
/// try-on edits the pane's component (`[+0x380]`) and makes no new model, so the unit's sequence
/// runs on; a new model is a new unit.
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct FrameLook {
    /// The body's display.
    pub(crate) display_id: u32,
    pub(crate) race: u8,
    pub(crate) sex: u8,
    pub(crate) class: u8,
    pub(crate) skin: u8,
    pub(crate) face: u8,
    pub(crate) hair_style: u8,
    pub(crate) hair_color: u8,
    pub(crate) facial_hair: u8,
    /// Worn `ItemDisplayInfo` ids by equipment slot, in the `SMSG_CHAR_ENUM` shape (helm 0,
    /// shoulders 2, cloak 14, tabard 18). The held slots 15 to 17 are not read: [`Self::held`]
    /// places them.
    pub(crate) equipment: [benilla_protocol::CharEnumItem; 19],
    /// Main hand, off hand, ranged: each item with the attachment its caller's hold rule hangs it
    /// at. Its `enchant_visual` is the `ItemVisuals` id passed to the hand attach (`0x4eacd0`),
    /// which takes the display's own when 0.
    pub(crate) held: [Option<(benilla_protocol::CharEnumItem, u16)>; 3],
    /// A quiver's display, hung at the quiver point.
    pub(crate) bags_quiver: Option<u32>,
    pub(crate) emblem: Option<benilla_formats::GuildEmblem>,
}

impl FrameLook {
    /// The held slots of `equipment` hung in hand, melee and ranged drawn alike: the dressing
    /// room's try-on worker hangs every held item in a hand (`0x5984df`-`0x598763`, the hand
    /// attach `0x4eacd0` at `0x59874d`), a main-hand item right, an off-hand one left or, a
    /// shield, on the forearm, a bow left and the other ranged weapons right ([`placement`]'s
    /// drawn arms, sheathe type 0).
    ///
    /// [`placement`]: super::equipment::placement
    pub(crate) fn drawn_held(
        equipment: &[benilla_protocol::CharEnumItem; 19],
    ) -> [Option<(benilla_protocol::CharEnumItem, u16)>; 3] {
        std::array::from_fn(|slot| {
            let item = equipment[15 + slot];
            if item.display_id == 0 {
                return None;
            }
            let state = if slot == 2 { 2 } else { 1 };
            super::equipment::placement(slot, u32::from(item.inventory_type), 0, state)
                .map(|attach| (item, attach))
        })
    }
}

/// Stands a [`FrameLook`] body in a frame's scene, under `parent`: a fresh model of its display,
/// dressed by the world's character path, armed by the frame ([`arm_frame_units`]). Despawn the
/// returned root to clear it; insert a new [`FrameLook`] to re-dress it in place.
pub(crate) fn spawn_look_unit(
    commands: &mut Commands,
    look: FrameLook,
    layer: RenderLayers,
    clock: FrameClock,
    parent: Entity,
) -> Entity {
    commands
        .spawn((
            FrameBody {
                net: NetEntity {
                    kind: benilla_protocol::EntityKind::Player,
                    display_id: Some(look.display_id),
                    scale: 1.0,
                },
                layer,
                source: None,
            },
            clock,
            look,
            Transform::IDENTITY,
            Visibility::default(),
            ChildOf(parent),
        ))
        .id()
}

/// The frame arms this unit's Stand on its first variation, rolling none: the create screen's
/// character (`0x832ab0(-1, 0, 0, 0, 1.0, 1, 1)` at `0x4e1460`, variation 0), where every other
/// live frame passes -1 and rolls (`0x59768f`, the select build's `0x4e3ee3`, its pet's
/// `0x4e4329`). The flag that rolls again at each loop's end is set only for -1
/// (`0x832bc5`-`0x832bcb`), so the first variation loops.
#[derive(Component)]
pub(crate) struct FrameFirstVariation;

/// The frame unit's own arm has run ([`arm_frame_units`]).
#[derive(Component)]
pub(crate) struct FrameArmed;

/// The frame set this unit while its model data was still loading, so its arm waits in the
/// copy's queue and is replayed at the load's end with blend off ([`arm_frame_units`]).
#[derive(Component)]
pub(crate) struct FrameArmQueued {
    /// The scene clock, in ms, of the pass that found the model loading: the frame the frame set the
    /// unit, or the next one when it was set after that frame's pass. The queued entry keeps the
    /// scene clock it was queued at (`0x832b15`-`0x832b21`), which the replay puts back before it
    /// arms (`0x834333`-`0x834339`), so the replayed arm's sequence runs from the set, not from
    /// the load's end.
    pub(crate) set_at: i64,
}

/// Whether a frame's copy of a unit takes off what hangs at this attachment id. The copy's strip
/// (`0x4eaf70`), run on the copy by the pane (`0x59763d`) and the portrait (`0x619810`), detaches
/// and frees the models at ids 15, 16, 17, 18, 29, 19, 20, 38, 21, 22, 23, 24, 25, 34, 35 and 12,
/// in that order (`0x827560` each, `0x4eaf7a`-`0x4eb005`): `0xf`–`0x19`, `0x1d`, the directed
/// spell hand `0x26`, `0x22`, the nocked arrow `0x23` and the back `0xc`. It keeps the hands, the
/// sheath family and the other worn points. The character select screen strips its one model too
/// (`0x4e3983`), before it dresses it as the next character: Benilla's select scene needs no
/// call, since it builds each character's model anew, despawning every model the last one hung.
pub(crate) fn stripped_from_copy(attach: u16) -> bool {
    matches!(attach, 0xc | 0xf..=0x19 | 0x1d | 0x22 | 0x23 | 0x26)
}

/// The world units a model frame copies.
#[allow(clippy::type_complexity)] // one query's full input set
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct FrameSources<'w, 's> {
    units: Query<
        'w,
        's,
        (
            &'static NetEntity,
            Option<&'static super::Equipment>,
            Option<&'static super::equipment::HeldItems>,
            Option<&'static super::spell_fx::FxAttached>,
        ),
    >,
    /// The attachment id each of the source's effect models hangs from.
    hung: Query<'w, 's, Option<&'static benilla_world::scene_list::AttachedSlot>>,
}

/// The effect models a frame unit has still to hang ([`hang_frame_kit_models`]): each a model by
/// path, the attachment id it hangs from on the unit, `None` on the model's root, and its scale. A
/// copy's are the source's models, hung where they hung on the source (`0x831630` with the source
/// child's `+0x50`, `0x834879`-`0x834884`), at scale 1: `0x834810` copies no scale. The glue
/// screens' ghost kit hangs its models at the kit's points, each at its `SpellVisualEffectName`
/// scale (`0x4e2c30`: `0x4e2c97`, attached at `0x4e2cc7`).
#[derive(Component, Debug, Default, PartialEq)]
pub(crate) struct FrameKitModels(pub(crate) Vec<(String, Option<u16>, f32)>);

impl FrameSources<'_, '_> {
    /// Whether `entity` is a world unit a frame can copy.
    pub(crate) fn is_unit(&self, entity: Entity) -> bool {
        self.units.contains(entity)
    }

    /// A copy of `source` for the scene on `layer`, under `parent`, as `PlayerModel:SetUnit` makes
    /// one (`0x5975e0`, `0x81f970` at `0x5975b0`) and the round portrait too (`0x6196d8`): the
    /// unit's model, its worn look, what it holds and the effect models hung on it
    /// ([`FrameKitModels`]), less the strip ([`stripped_from_copy`]); hands closed by what the
    /// copy still holds at points 1 and 2 (`0x5976a0`-`0x5976e4`), which the portrait never closes
    /// (`0x6196ae` arms no hand). It carries none of the unit's animation state: the frame arms
    /// its Stand ([`arm_frame_units`]), a pane's rolled by frequency and rolled again at each loop's
    /// end, so the variation it plays may be any of Stand's. Nor the
    /// unit's placement: the true scale is the unit's world matrix (`0x71c0e0`), not its model's,
    /// so the copy stands at scale 1 and the frame poses it. `None` for an entity that is no
    /// world unit.
    pub(crate) fn spawn_copy(
        &self,
        commands: &mut Commands,
        source: Entity,
        layer: RenderLayers,
        clock: FrameClock,
        parent: Entity,
    ) -> Option<Entity> {
        let (net, equipment, held, fx) = self.units.get(source).ok()?;
        let mut copy = commands.spawn((
            FrameBody {
                net: NetEntity { scale: 1.0, ..*net },
                layer,
                source: Some(source),
            },
            clock,
            Transform::IDENTITY,
            Visibility::default(),
            ChildOf(parent),
        ));
        if let Some(e) = equipment {
            copy.insert(*e);
        }
        if let Some(held) = held.map(|h| h.copied(stripped_from_copy)) {
            if clock == FrameClock::Live {
                copy.insert(held.grip());
            }
            copy.insert(held);
        }
        // The source's other attached models: its effect models, copied with it and stripped
        // with it.
        let kits: Vec<(String, Option<u16>, f32)> = fx
            .into_iter()
            .flat_map(|fx| fx.hung_models())
            .filter_map(|(path, root)| {
                let slot = self.hung.get(root).ok().flatten().map(|s| s.0);
                (!slot.is_some_and(stripped_from_copy)).then(|| (path.to_string(), slot, 1.0))
            })
            .collect();
        if !kits.is_empty() {
            copy.insert(FrameKitModels(kits));
        }
        Some(copy.id())
    }
}

/// Hangs each effect model a frame's copy carries ([`FrameKitModels`]) once the copy is built: a
/// fresh model of the same file, as `0x81f970` makes each child's copy, at the attachment it hung
/// from on the source and at the copy's own scale, with none of the source instance's state
/// (`0x834810` copies the file, the source and the children, no scale, offset or sequence), so it
/// opens on its model's own Stand. In the frame's scene ([`SceneOf`]): a still's holds its first
/// frame, as its body does ([`arm_frame_units`]), and steps no particle.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn hang_frame_kit_models(
    mut commands: Commands,
    mut copies: Query<
        (
            Entity,
            &FrameBody,
            Option<&FrameClock>,
            &mut FrameKitModels,
            Option<&super::BoneAttach>,
            Option<&mut benilla_world::rig_anim::RigPose>,
        ),
        With<super::VisualAttached>,
    >,
    fx: Option<Res<super::spell_fx::SpellFx>>,
    (mut store, mut tint, mut uv, mut table): (
        ResMut<Assets<benilla_assets::materials::WowModelMaterial>>,
        ResMut<super::spell_fx::FxTintAnims>,
        ResMut<benilla_world::doodad_anim::UvAnimMaterials>,
        ResMut<benilla_world::mat_anim_table::MatAnimTable>,
    ),
    ibps: Res<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    mut palettes: ResMut<benilla_world::rig_palette::RigPalettes>,
    time: Res<Time>,
) {
    use benilla_world::vis_chain::VisChainOnly;
    let now = time.elapsed_secs();
    for (copy, body, clock, mut kits, bones, mut pose) in &mut copies {
        let scene = SceneOf::of(Some(body), clock);
        let still = clock == Some(&FrameClock::Still);
        kits.0.retain(|(path, slot, scale)| {
            // A model the cache no longer holds (a map change) has nothing to copy.
            let Some(dm) = fx.as_deref().and_then(|fx| fx.models.get(path)) else {
                return false;
            };
            if dm.parts.is_none() {
                return true;
            }
            let point =
                slot.and_then(|s| bones?.points.get(&s).copied())
                    .and_then(|(bone, offset)| {
                        let joint = pose.as_mut()?.anchor_for(&mut commands, copy, bone)?;
                        Some((joint, offset))
                    });
            let (parent, offset) = point.unwrap_or((copy, Vec3::ZERO));
            let root = commands
                .spawn((
                    Transform::from_translation(offset).with_scale(Vec3::splat(*scale)),
                    Visibility::default(),
                ))
                .vis_chain_only()
                .id();
            commands.entity(parent).add_child(root);
            super::spell_fx::attach_effect_visuals_in(
                scene,
                &mut commands,
                root,
                dm,
                now,
                false,
                super::spell_fx::EffectHost {
                    parent: Some(copy),
                    slot: point.and(*slot),
                    // A frame's scene casts no shadow.
                    shadowless: true,
                    ..Default::default()
                },
                None,
                &mut super::spell_fx::FxMaterials {
                    store: &mut store,
                    tint: &mut tint,
                    uv: &mut uv,
                    table: &mut table,
                },
                &ibps,
                &mut palettes,
                None,
            );
            if still {
                hold_still(&mut commands, root);
            }
            false
        });
        if kits.0.is_empty() {
            commands.entity(copy).remove::<FrameKitModels>();
        }
    }
}

/// Holds a model hung on a still's copy, an item, its glow or an effect, at its first frame. The
/// round portrait walks its scene at the time the copy was made and never advances it (no
/// `0x81c9c0` in `0x619690`-`0x619d50`), and it arms the body alone (`0x61982c`), so the model stands
/// at time zero of the Stand its own load arm took, rolled where the model has several (variation
/// −1, `0x8342e9` → `0x832cdf`), its global sequences at zero too.
pub(crate) fn hold_still(commands: &mut Commands, root: Entity) {
    use benilla_world::rig_anim::{GlobalSeqDrive, RigPose};
    commands.entity(root).queue(|mut e: EntityWorldMut| {
        let roll = e.take::<crate::units::entities::ItemIdleRoll>();
        e.remove::<GlobalSeqDrive>();
        let id = e.id();
        e.world_scope(|world| {
            let mut models = world.query::<(
                &benilla_assets::ModelAnimations,
                Option<&mut AnimPlayer>,
                Option<&mut RigPose>,
            )>();
            // The load arm's roll, which no later pass takes once the roll component is gone.
            if let Some(mut roll) = roll {
                world.try_resource_scope(|world, mut rng: Mut<benilla_assets::AnimRng>| {
                    if let Ok((anims, Some(mut player), _)) = models.get_mut(world, id) {
                        roll.arm_due(&mut rng, anims, &mut player);
                    }
                });
            }
            let Ok((anims, player, pose)) = models.get_mut(world, id) else {
                return;
            };
            if let Some(mut player) = player {
                if let Some(clip) = player.root_clip() {
                    if let Some(sequence) = anims.clips.get(usize::from(clip)) {
                        player.arm_held(0, clip, sequence, 0, &AnimClock::default());
                    }
                }
            }
            if let Some(mut pose) = pose {
                freeze_global_bones(&mut pose, anims);
            }
        });
    });
}

/// The dressing pass, then the frame's arm, so a frame unit is armed on the frame its model is
/// built: the frame's set-unit call sets the copy's model (`[vtable+0xe4]` at `0x597650`) and arms
/// it (`0x59768f`) in one call, with no frame between.
pub(super) fn build_then_arm() -> ScheduleConfigs<ScheduleSystem> {
    (super::attach::attach_entity_visuals, arm_pass()).chain()
}

/// [`arm_frame_units`], run only while a frame unit exists: with none it has nothing to arm, and
/// a unit set while it was skipped is still one it has not seen, so nothing is missed.
pub(crate) fn arm_pass() -> ScheduleConfigs<ScheduleSystem> {
    arm_frame_units.run_if(bevy::ecs::schedule::common_conditions::any_with_component::<FrameBody>)
}

/// Arms each built frame unit's first sequence, as the frame arms its copy: Stand on the whole
/// model from its start, resolved through the model's own fallback. The pane arms it at rate 1
/// with blend flag 1 and variation -1 (`0x832ab0(-1, 0, -1, 0, 1.0, 1, 1)` at `0x59768f`), which
/// rolls Stand's variation by frequency (`0x826e60` at `0x832cdf`, the flag kept at `0x832d9a`)
/// and rolls again at each end of its loop (`0x831fc0`: `0x8320a2`-`0x8320f6`): the model rule a
/// posed item's idle follows, so the pane takes [`crate::units::entities::ItemIdleRoll`], its arm's
/// roll taken here and its loop-end rolls `roll_item_idle`'s. The portrait arms it at rate 0 with
/// blend flag 0 and variation 0 (`0x832ab0(-1, 0, 0, 0, 0.0, 0, 1)` at `0x61982c`), which rolls
/// nothing: its still holds Stand's first variation at its first frame, its global-sequence bones
/// at zero too. Ahead of either, the copy's load arms a rolled Stand of its own (`0x832ab0(-1, 0,
/// -1, 0, 1.0, 0, 1)` at `0x8342f0`, reached through `0x8359c0` at `0x8348c0` when the copy is made
/// over loaded model data, else at the deferred load's end): the pane's arm fades out of it over
/// the armed variation's blend time, the portrait's drops it. Each rolled arm draws twice from the
/// stream, its variation (`0x826e72`) and its replay count (`0x826b21`); the portrait's own, of a
/// named variation (`0x832ccf`), draws the second alone. A copy whose
/// model data was still loading when the frame set it has the frame's arm queued (`0x832ae2`) and
/// replayed by that load end with blend forced off (`0x800` set at `0x834279`, `0x832b55`-
/// `0x832b5c`): such a pane snaps to its roll, its sequence started on the clock the entry kept
/// from the set (`0x832b15`-`0x832b21`, put back at `0x834333`-`0x834339`; the start written at
/// `0x826bab`-`0x826bf4`). Its loop ends lie on that sequence's own grid, set + k · length, and
/// the scene's time advance fires only the ends inside the time since its last frame
/// (`0x832288`-`0x832299`, `0x832364`-`0x83239e`): ends that passed while the model loaded fire
/// nothing, so the variation plays on, wrapped, and rolls again at its grid's next end. A frame
/// unit has no unit driver: nothing of the world's unit state reaches its copy.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(crate) fn arm_frame_units(
    mut commands: Commands,
    mut units: Query<
        (
            Entity,
            &benilla_assets::ModelAnimations,
            &mut AnimPlayer,
            &FrameClock,
            Option<&mut benilla_world::rig_anim::RigPose>,
            Has<FrameFirstVariation>,
        ),
        (With<FrameBody>, Without<FrameArmed>),
    >,
    // Units the frame set since this system last ran that the dressing pass has not built.
    unbuilt: Query<
        (Entity, &FrameBody),
        (Added<FrameBody>, Without<benilla_assets::ModelAnimations>),
    >,
    creatures: Option<Res<super::Creatures>>,
    gameobjects: Option<Res<super::GameObjects>>,
    queued: Query<&FrameArmQueued>,
    anim_data: Option<Res<crate::units::creature_anim::AnimData>>,
    time: Res<Time>,
    // The client's single `_rand` stream, which the pane's variation roll draws from.
    mut rng: ResMut<benilla_assets::AnimRng>,
) {
    let now = AnimClock::from_time(&time).now_ms;
    // The copy tests its model data as the frame makes it (`0x8359d1`-`0x8359d7`): still loading,
    // the frame's arm is queued. A wait on anything else (the skin composite, settled equipment)
    // is the reference's render gate, after an arm that ran at once.
    for (entity, frame) in &unbuilt {
        let models = match frame.net.kind {
            benilla_protocol::EntityKind::Unit | benilla_protocol::EntityKind::Player => {
                creatures.as_deref().map(|c| &c.models)
            }
            benilla_protocol::EntityKind::GameObject => gameobjects.as_deref().map(|g| &g.models),
            _ => None,
        };
        let loading = frame
            .net
            .display_id
            .and_then(|d| models?.get(&d))
            .is_some_and(|m| m.parts.is_none());
        // Queued once: the set's clock is the first pass's.
        if loading && !queued.contains(entity) {
            commands
                .entity(entity)
                .insert(FrameArmQueued { set_at: now });
        }
    }
    for (entity, anims, mut player, clock, pose, first) in &mut units {
        // A replayed arm's clock: the set's, put back by the replay (`0x834333`-`0x834339`).
        let set_at = queued.get(entity).ok().map(|q| q.set_at);
        let stand = anim_data.as_deref().map_or(
            benilla_assets::ResolvedAnim {
                id: 0,
                dir_flags: 0,
            },
            |a| anims.resolve(0, &a.0),
        );
        // The copy's own arm at its load's end, ahead of the frame's: Stand with variation -1
        // and blend off (`0x832ab0(-1, 0, -1, 0, 1.0, 0, 1)` at `0x8342f0`, through `0x8359c0` at
        // `0x8348c0`). A rolled Stand, which the pane's blended arm fades out of; a still's arm,
        // blend off, drops it.
        let entry_clock = AnimClock::at(now);
        if let Some(entry) = anims
            .find(stand.id)
            .and_then(|_| anims.pick_variation_index(stand.id, rng.draw()))
        {
            let sequence = &anims.clips[usize::from(entry)];
            let replay = rng.replay_count(sequence.replay);
            player.arm_bone(
                0,
                entry,
                sequence,
                ArmParams {
                    requested_id: Some(0),
                    dir_flags: stand.dir_flags,
                    replay,
                    ..ArmParams::default()
                },
                &entry_clock,
            );
        }
        match clock {
            // The roll draws whatever the variation count (`0x88b867` at `0x826e72`). The pane's
            // arm blends (flag 1) out of the entry's Stand. Replayed from the load's queue, it is
            // forced to blend off (`0x832b5c`) and drops the entry, armed on the set's clock
            // (`0x834333`-`0x834339`, its start at `0x826bab`-`0x826bf4`), in its direction mode.
            // Variation 0 (the create screen's, `FrameFirstVariation`) draws no roll and holds
            // the first variation (`0x832bce`-`0x832bd4`), unmarked, so no loop end rolls it
            // (`0x832bc5`).
            FrameClock::Live => {
                let clip = if first {
                    anims.find_index(stand.id)
                } else {
                    anims.pick_variation_index(stand.id, rng.draw())
                };
                if let Some(clip) = clip {
                    let sequence = &anims.clips[usize::from(clip)];
                    let replay = rng.replay_count(sequence.replay);
                    player.arm_bone(
                        0,
                        clip,
                        sequence,
                        ArmParams {
                            requested_id: Some(0),
                            dir_flags: stand.dir_flags,
                            blend: set_at.is_none(),
                            auto_vary: !first,
                            replay,
                            ..ArmParams::default()
                        },
                        &AnimClock::at(set_at.unwrap_or(now)),
                    );
                }
                // A Stand of several variations rolls again at each loop's end; one of a single
                // variation does not (`0x8320a2`-`0x8320b9`). The ends a load outlasted are behind
                // the time advance's window (`0x832288`-`0x832299`) and fire nothing: no roll, no
                // draw; the variation runs on, wrapped, to its own grid's next end.
                if !first && variations(anims, stand.id) > 1 {
                    commands
                        .entity(entity)
                        .insert(crate::units::entities::ItemIdleRoll::armed(stand.id));
                }
            }
            FrameClock::Still => {
                if let Some(clip) = anims.find_index(stand.id) {
                    let sequence = &anims.clips[usize::from(clip)];
                    // Drawn for every arm (`0x826b21`), though a still never ends a pass.
                    rng.replay_count(sequence.replay);
                    // Modes 1 and 3 start at the clip's end (`0x826b7a`), the others at its start.
                    let held_ms = if stand.starts_at_end() {
                        sequence.duration_ms() as i32
                    } else {
                        0
                    };
                    player.arm_held(0, clip, sequence, held_ms, &entry_clock);
                }
                commands
                    .entity(entity)
                    .remove::<benilla_world::rig_anim::GlobalSeqDrive>();
                if let Some(mut pose) = pose {
                    freeze_global_bones(&mut pose, anims);
                }
            }
        }
        commands
            .entity(entity)
            .insert(FrameArmed)
            .remove::<FrameArmQueued>();
    }
}

/// How many sequences of `id` the model has.
fn variations(anims: &benilla_assets::ModelAnimations, id: u16) -> usize {
    anims.clips.iter().filter(|c| c.anim_id == id).count()
}

/// A still's global-sequence bones at t = 0, written into the bind-pose `locals`, so untouched
/// properties keep the rest transform.
pub(crate) fn freeze_global_bones(
    pose: &mut benilla_world::rig_anim::RigPose,
    anims: &benilla_assets::ModelAnimations,
) {
    for gb in &anims.global_bones {
        let Some(tf) = pose.locals.get_mut(gb.bone as usize) else {
            continue;
        };
        if let Some(c) = &gb.translation {
            tf.translation = c.sample(0.0);
        }
        if let Some(c) = &gb.rotation {
            tf.rotation = c.sample(0.0);
        }
        if let Some(c) = &gb.scale {
            tf.scale = c.sample(0.0);
        }
    }
}

/// What the dressing path reads a unit's kind, display and scale from: a world unit's
/// [`NetEntity`] or a frame unit's [`FrameBody`]. Read it with [`body`].
pub(crate) type Body = AnyOf<(&'static NetEntity, &'static FrameBody)>;

/// The unit's [`NetEntity`] data, and its frame's body when it is a frame's unit.
pub(crate) fn body<'a>(
    (net, frame): (Option<&'a NetEntity>, Option<&'a FrameBody>),
) -> (&'a NetEntity, Option<&'a FrameBody>) {
    match (net, frame) {
        (_, Some(f)) => {
            debug_assert!(net.is_none(), "a frame's unit is no world object");
            (&f.net, Some(f))
        }
        (Some(n), None) => (n, None),
        // `AnyOf` matches only an entity with one of the two.
        (None, None) => unreachable!("AnyOf matched neither"),
    }
}

/// The scene a unit's model is built in: the world's, or a model frame's on its layer, with
/// whether its clock runs (a pane's) or not (a still's, [`FrameClock::Still`]).
#[derive(Clone, Copy)]
pub(crate) enum SceneOf<'a> {
    World,
    Frame(&'a RenderLayers, bool),
}

impl<'a> SceneOf<'a> {
    /// The scene of a unit built with `frame`'s body, on `clock` (a pane's clock without one).
    pub(crate) fn of(frame: Option<&'a FrameBody>, clock: Option<&FrameClock>) -> Self {
        frame.map_or(Self::World, |f| {
            Self::Frame(&f.layer, clock != Some(&FrameClock::Still))
        })
    }

    /// Whether the model's particles and ribbons have a clock to run on. A still's do not: each
    /// model's particle step takes the scene's time since the model's last step (`0x828ccc`-
    /// `0x828cfe`, `× 0.001` ms at `0x828cea`), which the model takes from the scene when it is
    /// made (`0x834822`-`0x834828`), and the round portrait walks its scene twice at the time it
    /// was made, never advancing it (`0x61991e`, `0x619d2e`; no `0x81c9c0`). Its emitters
    /// (`0x828eca` → `0x8309c0`) and ribbons (`0x828e8a`) step by zero: no particle is born and
    /// no trail is laid, so the still spawns none of them.
    pub(crate) fn ticks_effects(self) -> bool {
        !matches!(self, Self::Frame(_, false))
    }

    /// Whether the model is built in the world's scene, which alone gets the world scene's marks.
    pub(crate) fn is_world(self) -> bool {
        matches!(self, Self::World)
    }

    /// Puts the frame's layer and scene mark on `entity`; a world model's entities keep neither.
    pub(crate) fn place(self, commands: &mut Commands, entity: Entity) {
        if let Self::Frame(l, _) = self {
            commands
                .entity(entity)
                .insert((l.clone(), FrameSceneMember));
        }
    }

    /// Keeps a frame batch's moving texture and tint for its frame's relight, which joins its
    /// relit material to the lane ([`crate::ui_host::portrait::FrameLoops`]); a world batch's lane
    /// is its material's own.
    pub(crate) fn keep_loops(
        self,
        child: &mut bevy::ecs::system::EntityCommands<'_>,
        loops: impl FnOnce() -> crate::ui_host::portrait::PreviewLoops,
    ) {
        if self.is_world() {
            return;
        }
        let loops = loops();
        if loops.uv.is_some() || loops.rgb.is_some() {
            child.insert(crate::ui_host::portrait::FrameLoops(loops));
        }
    }

    /// Spawns a model batch of this scene in one command: `common`, plus the world scene's marks
    /// (`world`, built only for the world) or the frame's layer, scene mark and batch marks
    /// ([`crate::ui_host::portrait::batch_marks`]). A world entity gets the same single spawn it
    /// had before frames shared the path.
    pub(crate) fn spawn<'c, B: Bundle, W: Bundle>(
        self,
        commands: &'c mut Commands,
        common: B,
        world: impl FnOnce() -> W,
    ) -> bevy::ecs::system::EntityCommands<'c> {
        match self {
            Self::World => commands.spawn((common, world())),
            Self::Frame(l, _) => match crate::ui_host::portrait::batch_marks(l) {
                Some(marks) => commands.spawn((common, l.clone(), FrameSceneMember, marks)),
                None => commands.spawn((common, l.clone(), FrameSceneMember)),
            },
        }
    }

    /// Spawns an entity of this scene that draws nothing (a billboard card's anchor) in one
    /// command: as [`Self::spawn`], without the batch marks, which only a drawn batch takes.
    pub(crate) fn spawn_holder<'c, B: Bundle, W: Bundle>(
        self,
        commands: &'c mut Commands,
        common: B,
        world: impl FnOnce() -> W,
    ) -> bevy::ecs::system::EntityCommands<'c> {
        match self {
            Self::World => commands.spawn((common, world())),
            Self::Frame(l, _) => commands.spawn((common, l.clone(), FrameSceneMember)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::EntityKind;

    /// The `SetModel` slot (`+0xe4`) a creature's build calls (`0x597794`): `0x5989e0` in
    /// `DressUpModel` (`0xa147a4`) dresses by the extra row; `PlayerModel` and `TabardModel` keep the
    /// base `0x9600e0`, skins alone, as does a pane that isn't there.
    #[test]
    fn a_panes_kind_picks_how_it_dresses_a_creature() {
        use benilla_ui::widget::FrameKind;
        assert_eq!(
            [
                FrameKind::DressUpModel,
                FrameKind::PlayerModel,
                FrameKind::TabardModel,
            ]
            .map(|k| CreatureDress::of_pane(Some(k))),
            [
                CreatureDress::Extra,
                CreatureDress::Skins,
                CreatureDress::Skins
            ]
        );
        assert_eq!(CreatureDress::of_pane(None), CreatureDress::Skins);
    }

    /// A model with Stand (clip 0) alone.
    fn standing() -> benilla_assets::ModelAnimations {
        benilla_assets::ModelAnimations {
            clips: vec![benilla_assets::AnimClip {
                anim_id: 0,
                seq_index: 0,
                looping: true,
                duration: 1.0,
                move_speed: 0.0,
                blend_time: 0.15,
                bounds_center: Vec3::ZERO,
                bounds_radius: 0.0,
                bounds_min: Vec3::ZERO,
                bounds_max: Vec3::ZERO,
                events: Vec::new().into(),
                frequency: 0,
                replay: (0, 0),
                poses_bones: true,
                outgoing_clamps: false,
            }],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    #[derive(Resource)]
    struct Copies(Entity, Option<Entity>, Option<Entity>);

    /// `PlayerModel:SetUnit` copies the unit's model into the frame's scene (`0x5975e0`): the copy
    /// holds what the unit holds less the strip (`0x4eaf70`: the directed spell hand, 38, goes;
    /// a sheathed weapon at 26 stays), and the pane closes a hand by what the copy holds at 1 or 2
    /// (`0x5976a0`-`0x5976e4`), where the portrait closes none. The copy is no world object, reads
    /// its look from its source, and stands at scale 1, the unit's true scale being its world
    /// placement (`0x71c0e0`).
    #[test]
    fn a_frames_copy_holds_what_its_unit_holds_less_the_strip_and_closes_its_hands_by_it() {
        use super::super::attach_id::{HAND_LEFT, HAND_RIGHT};
        use super::super::equipment::HeldItems;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        let unit = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Player,
                    display_id: Some(49),
                    scale: 2.0,
                },
                HeldItems::holding(&[(0, HAND_RIGHT, 1), (1, 0x26, 2), (2, 0x1a, 3)]),
            ))
            .id();
        let stage = app.world_mut().spawn_empty().id();
        app.insert_resource(Copies(unit, None, None));
        app.add_systems(
            Update,
            move |mut commands: Commands, sources: FrameSources, mut out: ResMut<Copies>| {
                let layer = RenderLayers::layer(9);
                let live = FrameClock::Live;
                out.1 = sources.spawn_copy(&mut commands, out.0, layer.clone(), live, stage);
                let still = FrameClock::Still;
                out.2 = sources.spawn_copy(&mut commands, out.0, layer, still, stage);
            },
        );
        app.update();
        let Copies(_, Some(live), Some(still)) = *app.world().resource::<Copies>() else {
            panic!("a world unit is copied");
        };
        let kept = HeldItems::holding(&[(0, HAND_RIGHT, 1), (2, 0x1a, 3)]);
        for copy in [live, still] {
            let e = app.world().entity(copy);
            assert!(!e.contains::<NetEntity>(), "a copy is no world object");
            let body = e.get::<FrameBody>().expect("a frame's unit");
            assert_eq!(body.source, Some(unit));
            assert_eq!(body.net.display_id, Some(49));
            assert_eq!(body.net.scale, 1.0, "the frame poses the copy");
            assert_eq!(e.get::<ChildOf>().map(ChildOf::parent), Some(stage));
            assert!(
                e.get::<HeldItems>().is_some_and(|h| *h == kept),
                "the spell hand's model is stripped, the sheath and the hand keep theirs"
            );
        }
        let grip = app
            .world()
            .get::<crate::units::creature_anim::HandGrip>(live)
            .copied()
            .expect("the pane closes its hands");
        assert!(grip.right && !grip.left, "the sword closes the right hand");
        assert!(
            !app.world()
                .entity(still)
                .contains::<crate::units::creature_anim::HandGrip>(),
            "the portrait closes no hand"
        );
        // A left-hand item closes the left.
        assert!(HeldItems::holding(&[(1, HAND_LEFT, 4)]).grip().left);
    }

    /// The copy carries the unit's other attached models too (`0x834810` copies every child of
    /// the source, `0x834860`-`0x8348b8`, each at its attachment id, `0x834884`): an effect model
    /// on the head is hung on the copy's head, one at a point the strip takes (`0xf`) is not, and
    /// a world plant, which hangs on nothing, stays in the world. The hung copy is in the frame's
    /// scene: a pane's runs its cloud, a still's holds its first frame and spawns none.
    #[test]
    fn a_frames_copy_hangs_its_units_effect_models_less_the_strip() {
        use benilla_world::scene_list::AttachedSlot;
        const HEAD: &str = "Spells\\Head.mdx";
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.init_resource::<Assets<benilla_assets::materials::WowModelMaterial>>()
            .init_resource::<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>()
            .init_resource::<super::super::spell_fx::FxTintAnims>()
            .init_resource::<benilla_world::doodad_anim::UvAnimMaterials>()
            .init_resource::<benilla_world::mat_anim_table::MatAnimTable>()
            .init_resource::<benilla_world::rig_palette::RigPalettes>();
        let world = app.world_mut();
        let head = world.spawn(AttachedSlot(0xb)).id();
        let sheath = world.spawn(AttachedSlot(0xf)).id();
        let planted = world.spawn_empty().id();
        let unit = world
            .spawn((
                NetEntity {
                    kind: EntityKind::Player,
                    display_id: Some(49),
                    scale: 1.0,
                },
                super::super::spell_fx::FxAttached::hung_for_tests(&[
                    (HEAD, 0xb, head),
                    ("Spells\\Back.mdx", 0xf, sheath),
                    (
                        "Spells\\Ground.mdx",
                        benilla_formats::WORLD_EFFECT_TAG,
                        planted,
                    ),
                ]),
            ))
            .id();
        let stage = world.spawn_empty().id();
        app.insert_resource(Copies(unit, None, None));
        app.add_systems(
            Update,
            move |mut commands: Commands, sources: FrameSources, mut out: ResMut<Copies>| {
                if out.1.is_some() {
                    return;
                }
                let layer = RenderLayers::layer(9);
                let live = FrameClock::Live;
                out.1 = sources.spawn_copy(&mut commands, out.0, layer.clone(), live, stage);
                let still = FrameClock::Still;
                out.2 = sources.spawn_copy(&mut commands, out.0, layer, still, stage);
            },
        );
        app.update();
        let Copies(_, Some(live), Some(still)) = *app.world().resource::<Copies>() else {
            panic!("a world unit is copied");
        };
        for copy in [live, still] {
            assert_eq!(
                app.world().get::<FrameKitModels>(copy),
                Some(&FrameKitModels(vec![(HEAD.to_string(), Some(0xb), 1.0)])),
                "the head's model alone"
            );
        }

        // Built, with a head point on bone 1: each copy hangs a fresh model of the file there.
        let (emitter, ribbon) = super::super::spell_fx::plain_effects();
        let mut fx = super::super::spell_fx::SpellFx::default();
        fx.models.insert(
            HEAD.to_string(),
            super::super::DisplayModel {
                parts: Some(vec![super::super::display_mirror_tests::part(None)]),
                emitters: vec![emitter],
                ribbons: vec![ribbon],
                ..super::super::display::empty_shell()
            },
        );
        app.insert_resource(fx);
        for copy in [live, still] {
            let pose = benilla_world::testing::test_rig_pose(copy, &[Vec3::ZERO; 2]);
            app.world_mut().entity_mut(copy).insert((
                super::super::VisualAttached,
                super::super::BoneAttach {
                    points: std::collections::HashMap::from([(0xb, (1u16, Vec3::Y))]),
                    markers: std::collections::HashMap::new(),
                },
                pose,
            ));
        }
        app.add_systems(Update, hang_frame_kit_models);
        app.update();
        let world = app.world_mut();
        for copy in [live, still] {
            assert!(world.get::<FrameKitModels>(copy).is_none(), "all hung");
        }
        let hung: Vec<(Entity, Entity)> = world
            .query::<(Entity, &benilla_world::model_fade::ParentModel)>()
            .iter(world)
            .map(|(e, p)| (e, p.0))
            .collect();
        assert_eq!(hung.len(), 2, "one model on each copy");
        for &(root, copy) in &hung {
            let e = world.entity(root);
            assert_eq!(e.get::<AttachedSlot>(), Some(&AttachedSlot(0xb)));
            assert_eq!(e.get::<Transform>().map(|t| t.translation), Some(Vec3::Y));
            assert!(e.contains::<FrameSceneMember>(), "in the frame's scene");
            let joint = e.get::<ChildOf>().map(ChildOf::parent).expect("hung");
            assert_ne!(joint, copy, "on the head's joint, not the root");
        }
        let parts: Vec<_> = world
            .query_filtered::<(&RenderLayers, Has<benilla_world::interact::PickMesh>), With<benilla_world::model_render::ModelPart>>()
            .iter(world)
            .map(|(l, picked)| (l.clone(), picked))
            .collect();
        assert_eq!(parts, vec![(RenderLayers::layer(9), false); 2]);
        let clouds: Vec<_> = world
            .query_filtered::<&RenderLayers, With<benilla_world::particles::ParticleEmitter>>()
            .iter(world)
            .cloned()
            .collect();
        assert_eq!(clouds, [RenderLayers::layer(9)], "the pane's cloud alone");
        let trails = world
            .query_filtered::<(), With<benilla_world::ribbons::RibbonTrail>>()
            .iter(world)
            .count();
        assert_eq!(trails, 1, "the pane's trail alone");
    }

    /// The frame arms its copy's first sequence, Stand from its start: a pane at rate 1 and looped
    /// (`0x59768f`), the portrait at rate 0, held on its first frame (`0x61982c`). A world unit of
    /// the same model is not the frame's to arm.
    #[test]
    fn a_frame_unit_stands_on_its_frames_arm_held_for_a_still_and_looped_for_a_pane() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<benilla_assets::AnimRng>();
        app.add_systems(Update, arm_frame_units);
        let frame = |clock| {
            (
                FrameBody {
                    net: NetEntity {
                        kind: EntityKind::Player,
                        display_id: Some(49),
                        scale: 1.0,
                    },
                    layer: RenderLayers::layer(9),
                    source: None,
                },
                clock,
                standing(),
                AnimPlayer::default(),
            )
        };
        let still = app.world_mut().spawn(frame(FrameClock::Still)).id();
        let live = app.world_mut().spawn(frame(FrameClock::Live)).id();
        let world = app
            .world_mut()
            .spawn((standing(), AnimPlayer::default(), FrameClock::Live))
            .id();
        app.update();

        let player = |e| app.world().get::<AnimPlayer>(e).unwrap();
        let held = player(still).root().expect("the still stands").current;
        assert_eq!((held.clip, held.rate), (Some(0), 0.0), "a still is held");
        assert_eq!(held.sample_time_ms(400), 0, "…on its first frame");
        let looped = player(live).root().expect("the pane stands").current;
        assert_eq!((looped.clip, looped.rate), (Some(0), 1.0));
        assert!(looped.looping && !looped.ended);
        assert!(app.world().entity(still).contains::<FrameArmed>());
        assert!(
            player(world).is_empty(),
            "a world unit's sequence is its driver's"
        );
    }

    /// The portrait's still runs no clock (`0x61982c` arms at rate 0; `0x6196bb`-`0x619d42` steps
    /// nothing), so its global-sequence bones stand at their first key, and its global-sequence
    /// drive goes. A pane's scene clock runs (`0x960313`): it keeps its drive, which samples the
    /// bones, and the arm leaves their rest pose alone.
    #[test]
    fn a_stills_global_bones_stand_at_their_first_key_and_a_pane_keeps_its_drive() {
        use benilla_assets::{GlobalBone, GlobalSeqChannel, ModelJoint, ModelSkeleton};
        use benilla_world::rig_anim::{GlobalSeqDrive, RigPose};

        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<benilla_assets::AnimRng>();
        app.add_systems(Update, arm_frame_units);
        let rest = Vec3::new(0.0, 0.0, 2.0);
        let first_key = Vec3::new(0.0, 0.0, 0.5);
        let mut anims = standing();
        anims.global_bones = vec![GlobalBone {
            bone: 1,
            translation: Some(GlobalSeqChannel {
                period: 1.0,
                keys: vec![(0.0, first_key), (0.5, Vec3::Z)],
            }),
            rotation: None,
            scale: None,
        }];
        let joint = |parent, local_translation| ModelJoint {
            parent,
            local_translation,
            billboard: None,
            parent_arm: None,
        };
        let skeleton = ModelSkeleton {
            joints: vec![joint(-1, Vec3::ZERO), joint(0, rest)],
            ..Default::default()
        };
        let mut frame = |clock| {
            let e = app.world_mut().spawn_empty().id();
            app.world_mut().entity_mut(e).insert((
                FrameBody {
                    net: NetEntity {
                        kind: EntityKind::Player,
                        display_id: Some(49),
                        scale: 1.0,
                    },
                    layer: RenderLayers::layer(9),
                    source: None,
                },
                clock,
                anims.clone(),
                AnimPlayer::default(),
                RigPose::new(e, &skeleton),
                GlobalSeqDrive::new_rig(&anims.global_bones, 2).expect("bone 1 is driven"),
            ));
            e
        };
        let still = frame(FrameClock::Still);
        let live = frame(FrameClock::Live);
        app.update();

        let world = app.world();
        let bone = |e| world.get::<RigPose>(e).unwrap().locals[1].translation;
        assert_eq!(
            bone(still),
            first_key,
            "a still's bone stands at its t = 0 key"
        );
        assert!(
            !world.entity(still).contains::<GlobalSeqDrive>(),
            "a still's global sequences run no clock"
        );
        assert_eq!(
            bone(live),
            rest,
            "the arm leaves a pane's bones to its drive"
        );
        assert!(world.entity(live).contains::<GlobalSeqDrive>());
    }

    /// A frame unit is armed on the frame its model is built, through the build's own schedule: the
    /// frame's set-unit call sets the copy's model and arms it in one call (`0x597650`, `0x59768f`);
    /// on a copy not loaded yet the arm is queued (`0x832ae0`-`0x832b55`) and replayed by the load
    /// right after its own default arm (`0x8342f0`, the queue at `0x83431a`-`0x834487`), in the
    /// same call. A still stands held, a pane looped, both before any frame of theirs is drawn.
    #[test]
    fn a_frame_unit_is_armed_on_the_frame_its_model_is_built() {
        const DISPLAY: u32 = 7;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<benilla_assets::materials::WowModelMaterial>();
        super::super::attach::tests::init_build(app.world_mut());
        app.init_resource::<benilla_assets::AnimRng>();
        app.world_mut().insert_resource(super::super::Creatures {
            catalog: Default::default(),
            // A display that names its M2: one naming none builds the cube, which has no
            // sequence for the frame to arm.
            models: std::collections::HashMap::from([(
                DISPLAY,
                super::super::display::DisplayModel {
                    handle: super::super::display::ModelHandle::M2(Handle::default()),
                    ..super::super::display_mirror_tests::model_whose_idle(true)
                },
            )]),
        });
        app.add_systems(Update, build_then_arm());
        let mut frame = |clock| {
            app.world_mut()
                .spawn((
                    FrameBody {
                        net: NetEntity {
                            kind: EntityKind::Unit,
                            display_id: Some(DISPLAY),
                            scale: 1.0,
                        },
                        layer: RenderLayers::layer(9),
                        source: None,
                    },
                    clock,
                    Transform::default(),
                    Visibility::default(),
                ))
                .id()
        };
        let still = frame(FrameClock::Still);
        let live = frame(FrameClock::Live);
        app.update();

        let world = app.world();
        for (e, clock) in [(still, "still"), (live, "pane")] {
            assert!(
                world.entity(e).contains::<super::super::VisualAttached>(),
                "the {clock}'s model is built"
            );
            assert!(
                world.entity(e).contains::<FrameArmed>(),
                "the {clock} is armed on the same frame"
            );
        }
        let player = |e| world.get::<AnimPlayer>(e).unwrap();
        let held = player(still).root().expect("the still stands").current;
        assert_eq!((held.clip, held.rate), (Some(0), 0.0));
        let looped = player(live).root().expect("the pane stands").current;
        assert_eq!((looped.clip, looped.rate), (Some(0), 1.0));
        assert!(looped.looping && !looped.ended);
    }

    /// The clips `unit` is posed from at `now_ms`, each with its time in seconds: the armed one, and
    /// the one it still fades out of.
    fn playing(world: &World, unit: Entity, now_ms: i64) -> Vec<(u16, f32)> {
        let mut bones = Vec::new();
        let player = world.get::<AnimPlayer>(unit).unwrap();
        player.evaluate_bones(&[-1], now_ms, &mut bones);
        let root = bones[0];
        let secs = |ms| ms as f32 / 1000.0;
        let armed = root.current_clip.expect("the unit plays its Stand");
        let mut clips = vec![(armed, secs(root.current_time_ms))];
        clips.extend(
            root.outgoing_clip
                .filter(|_| root.blend_weight > 0.0)
                .map(|out| (out, secs(root.outgoing_time_ms))),
        );
        clips
    }

    /// When `unit`'s armed clip started, in seconds on the scene clock.
    fn started(world: &World, unit: Entity) -> f32 {
        let root = world.get::<AnimPlayer>(unit).unwrap().root().unwrap();
        root.current.start_ms as f32 / 1000.0
    }

    /// [`standing`] with a second Stand variation: two of equal frequency, 1 s and 0.5 s long on
    /// clips 0 and 1, looping, with no blend time, so each roll plays its variation alone.
    fn two_stands() -> benilla_assets::ModelAnimations {
        let mut anims = standing();
        let mut first = anims.clips[0].clone();
        first.frequency = 0x4000;
        first.blend_time = 0.0;
        let second = benilla_assets::AnimClip {
            seq_index: 1,
            duration: 0.5,
            ..first.clone()
        };
        anims.clips = vec![first, second];
        anims
    }

    /// One rolled arm's draws: its variation (`0x826e72`), then its replay count (`0x826b21`).
    fn rolled(rng: &mut benilla_assets::AnimRng, anims: &benilla_assets::ModelAnimations) -> u16 {
        let clip = anims.pick_variation_index(0, rng.draw()).unwrap();
        rng.replay_count(anims.clips[usize::from(clip)].replay);
        clip
    }

    /// The stream past its first arm, from where each of [`two_stands`]' next four rolls differs
    /// from the one before.
    fn alternating() -> benilla_assets::AnimRng {
        let mut rng = benilla_assets::AnimRng::default();
        rolled(&mut rng, &two_stands());
        rng
    }

    /// A pane's arm passes variation -1 (`0x59768f`), which rolls Stand's variation by frequency
    /// (`0x826e60` at `0x832cdf`) and rolls again at each end of its loop (`0x831fc0`:
    /// `0x8320a2`-`0x8320f6`), the new one starting at that end; the rolls are the client's stream's
    /// draws, in order, after the copy's load-end roll (`0x8342f0`), a replay count drawn after
    /// each (`0x826b21`). The portrait's variation 0 (`0x61982c`) rolls no variation: it holds the
    /// first, and the stream has given the entry's two draws and its own replay count's.
    #[test]
    fn a_panes_stand_rolls_at_its_arm_and_each_loops_end_and_a_still_holds_the_first() {
        use bevy::ecs::system::RunSystemOnce;
        use std::time::Duration;
        let body = || FrameBody {
            net: NetEntity {
                kind: EntityKind::Player,
                display_id: Some(49),
                scale: 1.0,
            },
            layer: RenderLayers::layer(9),
            source: None,
        };
        let world_with = |clock| {
            let mut world = World::new();
            world.init_resource::<Time>();
            world.init_resource::<benilla_assets::AnimRng>();
            let e = world
                .spawn((body(), clock, two_stands(), AnimPlayer::default()))
                .id();
            world.run_system_once(arm_frame_units).unwrap();
            (world, e)
        };
        let alone = |world: &World, e: Entity| {
            let now_ms = world.resource::<Time>().elapsed().as_millis() as i64;
            let clips = playing(world, e, now_ms);
            assert_eq!(clips.len(), 1, "one variation at a time");
            clips[0].0
        };

        let (mut still_world, still) = world_with(FrameClock::Still);
        assert_eq!(alone(&still_world, still), 0);
        let held = still_world
            .get::<AnimPlayer>(still)
            .unwrap()
            .root()
            .unwrap();
        assert_eq!(held.current.rate, 0.0);
        let anims = two_stands();
        let mut expect = benilla_assets::AnimRng::default();
        rolled(&mut expect, &anims);
        expect.replay_count(anims.clips[0].replay);
        assert_eq!(
            still_world.resource_mut::<benilla_assets::AnimRng>().draw(),
            expect.draw(),
            "a still's arm rolls no variation: past its copy's entry it draws its replay count"
        );

        let mut expect = benilla_assets::AnimRng::default();
        // The scene entry's roll, which the pane's arm replaces (no blend time here).
        rolled(&mut expect, &anims);
        let (mut world, pane) = world_with(FrameClock::Live);
        let mut seen = Vec::new();
        let mut end = 0.0;
        for pass in 0..8 {
            let want = rolled(&mut expect, &anims);
            assert_eq!(alone(&world, pane), want, "pass {pass}");
            seen.push(want);
            end += anims.clips[usize::from(want)].duration;
            world
                .resource_mut::<Time>()
                .advance_to(Duration::from_secs_f32(end + 0.01));
            world
                .run_system_once(crate::units::entities::roll_item_idle)
                .unwrap();
        }
        assert!(
            seen.contains(&0) && seen.contains(&1),
            "the stream rolls both variations in eight passes: {seen:?}"
        );
    }

    /// The create screen arms its character's Stand with variation 0 (`0x832ab0(-1, 0, 0, 0, 1.0,
    /// 1, 1)` at `0x4e1460`): no roll (the roll is the -1 arm's, `0x832bc5`-`0x832bd4`), the first
    /// variation looping, and none at its loop's end; the select build's -1 (`0x4e3ee3`) rolls as
    /// a pane's. Panes and stills arm as before: the marker is the create character's alone.
    #[test]
    fn the_create_character_holds_stand_variation_zero_and_the_select_one_rolls() {
        use bevy::ecs::system::RunSystemOnce;
        let body = || FrameBody {
            net: NetEntity {
                kind: EntityKind::Player,
                display_id: Some(49),
                scale: 1.0,
            },
            layer: RenderLayers::layer(9),
            source: None,
        };
        let arm = |first: bool| {
            let mut world = World::new();
            world.init_resource::<Time>();
            world.init_resource::<benilla_assets::AnimRng>();
            let mut e = world.spawn((
                body(),
                FrameClock::Live,
                two_stands(),
                AnimPlayer::default(),
            ));
            if first {
                e.insert(FrameFirstVariation);
            }
            let e = e.id();
            world.run_system_once(arm_frame_units).unwrap();
            (world, e)
        };
        let (mut world, create) = arm(true);
        let slot = world
            .get::<AnimPlayer>(create)
            .unwrap()
            .bone(0)
            .unwrap()
            .current;
        assert_eq!(slot.clip, Some(0), "Stand's first variation");
        assert!(slot.looping, "it loops");
        assert!(!slot.auto_vary, "unmarked for the loop-end roll");
        assert!(
            world
                .get::<crate::units::entities::ItemIdleRoll>(create)
                .is_none(),
            "no roll at its loop's end"
        );
        let mut expect = benilla_assets::AnimRng::default();
        rolled(&mut expect, &two_stands());
        expect.replay_count(two_stands().clips[0].replay);
        assert_eq!(
            world.resource_mut::<benilla_assets::AnimRng>().draw(),
            expect.draw(),
            "the create arm rolls no variation: the scene entry's two draws, then its replay count"
        );

        let (world, select) = arm(false);
        assert!(
            world
                .get::<crate::units::entities::ItemIdleRoll>(select)
                .is_some(),
            "the select character rolls at each loop's end"
        );
        let slot = world
            .get::<AnimPlayer>(select)
            .unwrap()
            .bone(0)
            .unwrap()
            .current;
        assert!(slot.auto_vary, "marked for the loop-end roll");
    }

    /// The copy's load arms a rolled Stand of its own, blend off (`0x8342f0`, through `0x8359c0`
    /// at `0x8348c0`), and the pane's arm blends out of it (blend flag 1 at `0x59768f`, `0x826c40`):
    /// over the armed variation's blend time both play, the entry's fading, then the armed one
    /// alone. A pane whose Stand has one variation draws as much, for the entry and for its arm
    /// (`0x826e60` draws before it walks, `0x826e72`), and plays that one clip.
    #[test]
    fn a_pane_fades_from_its_copys_scene_entry_stand_and_one_variation_draws_as_much() {
        use bevy::ecs::system::RunSystemOnce;
        use std::time::Duration;
        let spawn = |anims: benilla_assets::ModelAnimations| {
            let mut world = World::new();
            world.init_resource::<Time>();
            world.insert_resource(alternating());
            let e = world
                .spawn((
                    FrameBody {
                        net: NetEntity {
                            kind: EntityKind::Player,
                            display_id: Some(49),
                            scale: 1.0,
                        },
                        layer: RenderLayers::layer(9),
                        source: None,
                    },
                    FrameClock::Live,
                    anims,
                    AnimPlayer::default(),
                ))
                .id();
            world.run_system_once(arm_frame_units).unwrap();
            (world, e)
        };
        let clips = |world: &World, e: Entity, now_ms| -> Vec<u16> {
            let mut c: Vec<_> = playing(world, e, now_ms).iter().map(|p| p.0).collect();
            c.sort();
            c
        };

        let mut anims = two_stands();
        for c in &mut anims.clips {
            c.blend_time = 0.2;
        }
        let mut expect = alternating();
        let entry = rolled(&mut expect, &anims);
        let armed = rolled(&mut expect, &anims);
        assert_ne!(entry, armed, "the stream's first two rolls differ here");
        let (mut world, pane) = spawn(anims);
        let mut both = vec![entry, armed];
        both.sort();
        assert_eq!(
            clips(&world, pane, 0),
            both,
            "the arm fades out of the entry's Stand"
        );
        world
            .resource_mut::<Time>()
            .advance_to(Duration::from_secs_f32(0.25));
        world
            .run_system_once(crate::units::entities::roll_item_idle)
            .unwrap();
        assert_eq!(clips(&world, pane, 250), vec![armed], "the fade is over");

        let (mut world, pane) = spawn(standing());
        assert_eq!(clips(&world, pane, 0), vec![0]);
        let mut expect = alternating();
        rolled(&mut expect, &standing());
        rolled(&mut expect, &standing());
        assert_eq!(
            world.resource_mut::<benilla_assets::AnimRng>().draw(),
            expect.draw(),
            "one variation: the entry's draws and the arm's"
        );
    }

    /// A copy the frame set while its model data was still loading has the pane's arm queued
    /// (`0x832ae2`) and replayed by the load's end, after the load's own arm, with blend forced
    /// off (`0x800` set at `0x834279`, `0x832b55`-`0x832b5c`): the pane snaps to its roll, the
    /// stream drawn for two arms as before. A copy set over loaded model data whose build waits on
    /// something else, its skin composite say, was armed at once: it fades.
    #[test]
    fn a_pane_set_while_its_model_loads_snaps_to_its_roll() {
        const LOADING: u32 = 7;
        const LOADED: u32 = 8;
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(alternating());
        app.world_mut().insert_resource(super::super::Creatures {
            catalog: Default::default(),
            models: std::collections::HashMap::from([
                (LOADING, super::super::display::empty_shell()),
                (
                    LOADED,
                    super::super::display_mirror_tests::model_whose_idle(true),
                ),
            ]),
        });
        app.add_systems(Update, arm_frame_units);
        let mut pane = |display| {
            app.world_mut()
                .spawn((
                    FrameBody {
                        net: NetEntity {
                            kind: EntityKind::Player,
                            display_id: Some(display),
                            scale: 1.0,
                        },
                        layer: RenderLayers::layer(9),
                        source: None,
                    },
                    FrameClock::Live,
                ))
                .id()
        };
        let loading = pane(LOADING);
        let waiting = pane(LOADED);
        app.update();
        assert!(app.world().entity(loading).contains::<FrameArmQueued>());
        assert!(!app.world().entity(waiting).contains::<FrameArmQueued>());

        // Each built on a later pass of its own, the loading one first, once its data landed.
        let mut anims = two_stands();
        for c in &mut anims.clips {
            c.blend_time = 0.2;
        }
        let mut expect = alternating();
        let rolls: Vec<_> = (0..4).map(|_| rolled(&mut expect, &anims)).collect();
        assert_ne!(
            rolls[0], rolls[1],
            "the stream's first two rolls differ here"
        );
        assert_ne!(rolls[2], rolls[3], "and its next two");
        for e in [loading, waiting] {
            app.world_mut()
                .entity_mut(e)
                .insert((anims.clone(), AnimPlayer::default()));
            app.update();
        }
        let world = app.world();
        let now_ms = world.resource::<Time>().elapsed().as_millis() as i64;
        let clips = |e: Entity| {
            let mut c: Vec<_> = playing(world, e, now_ms).iter().map(|p| p.0).collect();
            c.sort();
            c
        };
        assert_eq!(
            clips(loading),
            vec![rolls[1]],
            "replayed blend off: it snaps"
        );
        assert!(!world.entity(loading).contains::<FrameArmQueued>());
        let mut both = vec![rolls[2], rolls[3]];
        both.sort();
        assert_eq!(clips(waiting), both, "armed at once, it fades");
    }

    /// The queued entry keeps the scene clock it was queued at (`0x832b15`-`0x832b21`), which the
    /// load's replay puts back before it arms (`0x834333`-`0x834339`): the replayed arm's sequence
    /// starts on the set's clock (`0x826bab`-`0x826bf4`), so its loop ends lie on set + k · length
    /// and the first comes earlier by the load's time. The time advance fires only the ends since
    /// the last frame (`0x832288`-`0x832299`, `0x832364`-`0x83239e`): a load that outlasted a loop
    /// rolls nothing for the ends it passed, and the variation plays on, wrapped, to its grid's
    /// next end. A one-variation pane's clip runs from the set too, in its direction mode.
    #[test]
    fn a_pane_replayed_from_its_load_runs_from_the_frames_set() {
        use bevy::ecs::system::RunSystemOnce;
        use std::time::Duration;
        const LOADING: u32 = 7;
        // `skip`: draws the stream gave before the set.
        let set = |anims: benilla_assets::ModelAnimations,
                   loaded_at: f32,
                   skip: usize,
                   catalog: Option<benilla_formats::AnimDataCatalog>| {
            let mut world = World::new();
            world.init_resource::<Time>();
            if let Some(catalog) = catalog {
                world.insert_resource(crate::units::creature_anim::AnimData(catalog));
            }
            world.init_resource::<benilla_assets::AnimRng>();
            for _ in 0..skip {
                world.resource_mut::<benilla_assets::AnimRng>().draw();
            }
            world.insert_resource(super::super::Creatures {
                catalog: Default::default(),
                models: std::collections::HashMap::from([(
                    LOADING,
                    super::super::display::empty_shell(),
                )]),
            });
            let e = world
                .spawn((
                    FrameBody {
                        net: NetEntity {
                            kind: EntityKind::Player,
                            display_id: Some(LOADING),
                            scale: 1.0,
                        },
                        layer: RenderLayers::layer(9),
                        source: None,
                    },
                    FrameClock::Live,
                ))
                .id();
            world.run_system_once(arm_frame_units).unwrap();
            assert_eq!(
                world.get::<FrameArmQueued>(e).map(|q| q.set_at),
                Some(0),
                "set at 0 while its model loads"
            );
            world
                .resource_mut::<Time>()
                .advance_to(Duration::from_secs_f32(loaded_at / 2.0));
            world.run_system_once(arm_frame_units).unwrap();
            assert_eq!(
                world.get::<FrameArmQueued>(e).map(|q| q.set_at),
                Some(0),
                "queued once: the set's clock stays"
            );
            world
                .resource_mut::<Time>()
                .advance_to(Duration::from_secs_f32(loaded_at));
            world.entity_mut(e).insert((anims, AnimPlayer::default()));
            world.run_system_once(arm_frame_units).unwrap();
            assert!(world.get::<FrameArmQueued>(e).is_none());
            (world, e)
        };
        let playing = |world: &World, e: Entity| {
            let now_ms = world.resource::<Time>().elapsed().as_millis() as i64;
            let mut c = playing(world, e, now_ms);
            c.sort_by_key(|(c, _)| *c);
            c
        };
        // The sequence clock counts whole milliseconds, and an arm starts on the next (`0x826bde`).
        let close = |a: f32, b: f32| (a - b).abs() < 2.5e-3;
        let mut anims = two_stands();
        for c in &mut anims.clips {
            c.blend_time = 0.2;
        }
        let duration = |clip: u16| anims.clips[usize::from(clip)].duration;

        // A load shorter than the arm's variation (0.5 s at least): one roll, 0.3 s in, and the
        // loop's end at the set's clock plus its length, not the load's.
        let mut expect = benilla_assets::AnimRng::default();
        rolled(&mut expect, &anims);
        let first = rolled(&mut expect, &anims);
        let (mut world, pane) = set(anims.clone(), 0.3, 0, None);
        let now = playing(&world, pane);
        assert_eq!(now.len(), 1, "replayed blend off: it snaps");
        assert_eq!(now[0].0, first);
        assert!(close(now[0].1, 0.3), "it runs from the set: {now:?}");
        assert!(close(started(&world, pane), 0.0));
        world
            .resource_mut::<Time>()
            .advance_to(Duration::from_secs_f32(duration(first) + 0.01));
        world
            .run_system_once(crate::units::entities::roll_item_idle)
            .unwrap();
        assert!(
            close(started(&world, pane), duration(first)),
            "rolled again at the set's clock plus its length"
        );

        // A load that outlasts every variation (1 s and 0.5 s), by several loops: no roll and no
        // draw for the ends it passed. The arm's variation plays alone, wrapped, 2 s into either's
        // grid and 0.3 s into its loop, and rolls again only at its grid's next end, blended
        // (`0x832154`). The stream is taken where that roll changes variation, so the fade shows.
        let rolls = |skip: usize| {
            let mut expect = benilla_assets::AnimRng::default();
            for _ in 0..skip {
                expect.draw();
            }
            rolled(&mut expect, &anims);
            let first = rolled(&mut expect, &anims);
            let next = rolled(&mut expect.clone(), &anims);
            (expect, first, next)
        };
        let skip = (0..64)
            .find(|&k| {
                let (_, first, next) = rolls(k);
                first != next
            })
            .expect("the stream changes variation within 64 draws");
        let (mut expect, first, next) = rolls(skip);
        let (mut world, pane) = set(anims.clone(), 2.3, skip, None);
        let now = playing(&world, pane);
        assert_eq!(
            now.len(),
            1,
            "no roll for the ends the load passed: {now:?}"
        );
        assert_eq!(now[0].0, first, "the arm's variation plays on");
        assert!(close(now[0].1, 0.3), "wrapped into its loop: {now:?}");
        assert_eq!(
            *world.resource::<benilla_assets::AnimRng>(),
            expect,
            "the entry's draws and the arm's, nothing for the ends passed"
        );
        assert!(
            close(started(&world, pane), 0.0),
            "its grid is still the set's"
        );
        let next_end = 2.0 + duration(first);
        world
            .resource_mut::<Time>()
            .advance_to(Duration::from_secs_f32(next_end - 0.01));
        world
            .run_system_once(crate::units::entities::roll_item_idle)
            .unwrap();
        assert!(close(started(&world, pane), 0.0), "no roll before its end");
        assert_eq!(*world.resource::<benilla_assets::AnimRng>(), expect);
        world
            .resource_mut::<Time>()
            .advance_to(Duration::from_secs_f32(next_end + 0.01));
        world
            .run_system_once(crate::units::entities::roll_item_idle)
            .unwrap();
        assert!(
            close(started(&world, pane), next_end),
            "rolled at its grid's next end"
        );
        let clip = world.get::<AnimPlayer>(pane).unwrap().root_clip();
        assert_eq!(clip, Some(next));
        rolled(&mut expect, &anims);
        assert_eq!(*world.resource::<benilla_assets::AnimRng>(), expect);
        let mut both = vec![first, next];
        both.sort();
        assert_eq!(
            playing(&world, pane)
                .iter()
                .map(|(n, _)| *n)
                .collect::<Vec<_>>(),
            both,
            "the re-roll at its end fades out of the arm's variation"
        );

        // A Stand whose variations don't loop: no loop grid moves its start, so the start is the
        // set's own clock alone, and within its length it runs from the set.
        let mut once = anims.clone();
        for c in &mut once.clips {
            c.looping = false;
        }
        let mut expect = benilla_assets::AnimRng::default();
        rolled(&mut expect, &once);
        let first = rolled(&mut expect, &once);
        let (world, pane) = set(once, 0.3, 0, None);
        let now = playing(&world, pane);
        assert_eq!(now.len(), 1, "{now:?}");
        assert_eq!(now[0].0, first);
        assert!(close(now[0].1, 0.3), "it runs from the set: {now:?}");
        assert!(close(started(&world, pane), 0.0));

        // One variation: its one clip, run from the set.
        let (world, pane) = set(standing(), 1.3, 0, None);
        let now = playing(&world, pane);
        assert_eq!(now.len(), 1);
        assert!(
            close(now[0].1, 0.3),
            "1.3 s from the set, a 1 s loop: {now:?}"
        );

        // A Stand reached through a fallback that reverses it (Stand to 4, flagged `0x10`): it
        // starts at its end and runs backwards (`0x826b00`), from the set too, here within its
        // first loop.
        let mut reversed = standing();
        reversed.clips[0].anim_id = 4;
        let catalog = benilla_formats::AnimDataCatalog::from_rows([(
            0,
            benilla_formats::AnimEntry {
                weapon_flags: 0,
                fallback: 4,
                flags: 0x10,
                behavior: 0,
                tier: 0,
            },
        )]);
        let (world, pane) = set(reversed, 0.3, 0, Some(catalog));
        let now = playing(&world, pane);
        assert_eq!(now.len(), 1);
        let rate = world
            .get::<AnimPlayer>(pane)
            .unwrap()
            .root()
            .unwrap()
            .current
            .rate;
        assert!(
            close(now[0].1, 0.7) && rate < 0.0,
            "0.3 s back from the end of a 1 s loop: {now:?}"
        );
    }
}
